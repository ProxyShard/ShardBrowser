// A fake TunnelMate for the tests: bound UDP (draft-ietf-masque-connect-udp-listen-16) per request,
// plain or behind TLS on the same port, told apart by the first byte as the real one does.
import { createServer } from "node:net";
import { Duplex } from "node:stream";
import { TLSSocket, createSecureContext } from "node:tls";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { capsule, datagramCapsule, putVarint, takeCapsules } from "../dist/connectUdp.js";

export const MAGIC = Buffer.from([0x21, 0x12, 0xa4, 0x42]);
export const PUBLIC = "203.0.113.9:40000";
export const FIX = fileURLToPath(new URL("./fixtures/proxy_tls/", import.meta.url));

/** A server context from a fixture bundle (leaf, intermediate, key). */
export function serverContext(bundle, { maxTls12 = false } = {}) {
  const pem = readFileSync(`${FIX}${bundle}.pem`, "utf8");
  return createSecureContext({ cert: pem, key: pem, ...(maxTls12 ? { maxVersion: "TLSv1.2" } : {}) });
}

/**
 * ACK for an IPv4 target, CLOSE for an IPv6 one when `v6` is off; STUN answered by the proxy itself
 * after an unknown capsule. A wrong login gets 407, `bind: false` the 400 of a proxy without bind.
 * `drop` loses that many datagrams first. `tls` (a secure context) wraps every connection, and with
 * `plainToo` only those whose first byte is a TLS handshake record.
 */
export async function fakeBindProxy({ login = "u:p", bind = true, v6 = true, drop = 0, tls = null, plainToo = false,
  bindHeader = true, host = "127.0.0.1" } = {}) {
  const auth = `Proxy-Authorization: Basic ${Buffer.from(login).toString("base64")}`;
  const state = { heads: [], assigns: [], datagrams: 0, tlsConnections: 0, sni: [] };
  const serve = (c) => {
    let head = Buffer.alloc(0);
    let inbox = null;
    const open = new Set();
    c.on("data", (chunk) => {
      if (inbox === null) {
        head = Buffer.concat([head, chunk]);
        const end = head.indexOf("\r\n\r\n");
        if (end < 0) return;
        const lines = head.subarray(0, end).toString().split("\r\n");
        state.heads.push(lines);
        if (!lines.includes(auth)) return c.end("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n");
        if (!bind || !lines.includes("Connect-UDP-Bind: ?1")) return c.end("HTTP/1.1 400 Bad Request\r\n\r\n");
        c.write("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\n"
          + (bindHeader ? "Connect-UDP-Bind: ?1\r\n" : "") + `Proxy-Public-Address: "${PUBLIC}"\r\n\r\n`);
        inbox = head.subarray(end + 4);
      } else {
        inbox = Buffer.concat([inbox, chunk]);
      }
      const { capsules, rest } = takeCapsules(inbox);
      inbox = rest;
      for (const k of capsules) {
        if (k.kind === 0x11) {
          const n = k.body[0] === 4 ? 4 : 16;
          const addr = k.body.subarray(1, 1 + n);
          const ip = n === 4 ? [...addr].join(".")
            : Array.from({ length: 8 }, (_, i) => addr.readUInt16BE(i * 2).toString(16)).join(":");
          state.assigns.push([k.ctx, ip, k.body.readUInt16BE(1 + n)]);
          if (n === 16 && !v6) c.write(capsule(0x13, putVarint(k.ctx)));
          else { open.add(k.ctx); c.write(capsule(0x12, putVarint(k.ctx))); }
        } else if (k.kind === 0 && open.has(k.ctx)) {
          state.datagrams++;
          if (drop > 0) { drop--; continue; }
          const reply = Buffer.concat([Buffer.from([0x01, 0x01, 0, 0]), MAGIC, k.body.subarray(8, 20)]);
          c.write(Buffer.concat([Buffer.from([0x2a, 1, 0x7a]), datagramCapsule(k.ctx, reply)]));
        }
      }
    });
    c.on("error", () => {});
  };
  const server = createServer((c) => {
    c.on("error", () => {});
    c.once("data", (first) => {
      if (!tls || (plainToo && first[0] !== 0x16)) {
        c.pause();
        c.unshift(first);
        serve(c);
        c.resume();
        return;
      }
      // TLS over a plain duplex that starts with the bytes already read.
      const inner = new Duplex({
        read() {},
        write(chunk, _enc, cb) { c.write(chunk, cb); },
        final(cb) { c.end(); cb(); },
      });
      inner.push(first);
      c.on("data", (d) => inner.push(d));
      c.on("end", () => inner.push(null));
      c.on("close", () => inner.destroy());
      const t = new TLSSocket(inner, {
        isServer: true, secureContext: tls, ALPNProtocols: ["h2", "http/1.1"],
        // Called only for a ClientHello that names a server.
        SNICallback: (name, cb) => { state.sni.push(name); cb(null, tls); },
      });
      t.on("error", () => c.destroy());
      t.on("secure", () => { state.tlsConnections++; });
      serve(t);
    });
  });
  await new Promise((r) => server.listen(0, host, r));
  const port = server.address().port;
  return {
    ...state,
    state,
    port,
    url: (password = "p", scheme = "http") => `${scheme}://u:${password}@127.0.0.1:${port}`,
    close: () => server.close(),
  };
}
