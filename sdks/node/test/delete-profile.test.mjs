// #176: deleteProfile after a session removes the profile, or throws; never a silent no-op.
import { test, afterEach } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { profileInUse, removeProfileDir } from "../dist/runtime.js";
import { BrowserSession } from "../dist/browser.js";

const POSIX = process.platform !== "win32";
// The façade loads patchright, which stops any Node before 20 at import.
const MODERN = Number(process.versions.node.split(".")[0]) >= 20;
const sdkIn = async (root) => {
  const { ShardX } = await import("../dist/index.js");
  return new ShardX({ cacheDir: join(root, "cache"), profilesDir: join(root, "profiles") });
};
const canDenyWrite = POSIX && process.getuid() !== 0;
const cleanup = [];

afterEach(() => {
  for (const f of cleanup.splice(0)) f();
});

function tmp() {
  const d = mkdtempSync(join(tmpdir(), "shardx-delete-"));
  cleanup.push(() => rmSync(d, { recursive: true, force: true }));
  return d;
}

function profile(root, id = "a".repeat(32)) {
  const d = join(root, id);
  mkdirSync(join(d, "Default", "Network"), { recursive: true });
  writeFileSync(join(d, "profile.json"), "{}");
  writeFileSync(join(d, "Default", "Network", "Cookies"), "x");
  return d;
}

function sleeper(secs) {
  const p = spawn(process.execPath, ["-e", `setTimeout(() => {}, ${secs * 1000})`], { stdio: "ignore" });
  cleanup.unshift(() => { try { p.kill("SIGKILL"); } catch { /* gone */ } });
  return p;
}

const gone = (p) => new Promise((r) => (p.exitCode !== null || p.signalCode !== null ? r() : p.once("exit", r)));

function heldFor(times, code = "EBUSY") {
  const calls = [];
  const rm = (d) => {
    calls.push(d);
    if (calls.length <= times) throw Object.assign(new Error(`${code}: held`), { code });
    rmSync(d, { recursive: true, force: true });
  };
  return { rm, calls };
}

test("files held for a moment are waited for, then the profile goes", () => {
  const d = profile(tmp());
  const { rm, calls } = heldFor(3);
  removeProfileDir(d, 5000, rm);
  assert.equal(existsSync(d), false);
  assert.equal(calls.length, 4);
});

test("a folder that stays held throws instead of passing for deleted", () => {
  const d = profile(tmp());
  const { rm } = heldFor(1e9);
  assert.throws(() => removeProfileDir(d, 300, rm), (e) => e.message.includes(d));
  assert.equal(existsSync(join(d, "profile.json")), true);
});

test("a failure that is not a hold throws at once", () => {
  const d = profile(tmp());
  const { rm, calls } = heldFor(1e9, "EIO");
  const t = Date.now();
  assert.throws(() => removeProfileDir(d, 5000, rm));
  assert.ok(Date.now() - t < 1000);
  assert.equal(calls.length, 1);
});

test("a missing folder is already gone", () => {
  removeProfileDir(join(tmp(), "nothing"), 100);
});

test("a real file that will not go throws", { skip: !canDenyWrite }, () => {
  const d = profile(tmp());
  chmodSync(join(d, "Default", "Network"), 0o500);
  cleanup.unshift(() => chmodSync(join(d, "Default", "Network"), 0o755));
  assert.throws(() => removeProfileDir(d, 300));
  assert.equal(existsSync(d), true);
});

test("a live lock on this computer holds the profile", { skip: !POSIX }, async () => {
  const d = profile(tmp());
  assert.equal(profileInUse(d), false);
  const p = sleeper(30);
  symlinkSync(`${hostname()}-${p.pid}`, join(d, "SingletonLock"));
  assert.equal(profileInUse(d), true);
  p.kill("SIGKILL");
  await gone(p);
  assert.equal(profileInUse(d), false);
});

test("a lock written on another computer is not read", { skip: !POSIX }, () => {
  const d = profile(tmp());
  symlinkSync(`not-${hostname()}-${process.pid}`, join(d, "SingletonLock"));
  assert.equal(profileInUse(d), false);
});

test("a running browser is not deleted under", { skip: !POSIX }, () => {
  const d = profile(tmp());
  symlinkSync(`${hostname()}-${sleeper(30).pid}`, join(d, "SingletonLock"));
  assert.throws(() => removeProfileDir(d, 300), /running browser/);
  assert.equal(existsSync(join(d, "Default", "Network", "Cookies")), true);
});

test("stop resolves once the browser holding the profile is gone", { skip: !POSIX }, async () => {
  // Our process exits at once; the browser it handed over to (Windows run elevated) holds the profile longer.
  const d = profile(tmp());
  const ours = sleeper(30);
  symlinkSync(`${hostname()}-${sleeper(0.8).pid}`, join(d, "SingletonLock"));
  const sess = new BrowserSession(ours.pid, d, null, ours);
  const t = Date.now();
  await sess.stop(5000);
  assert.equal(profileInUse(d), false);
  assert.ok(ours.exitCode !== null || ours.signalCode !== null);
  assert.ok(Date.now() - t > 400);
});

test("deleteProfile removes a saved profile and its browser data", { skip: !MODERN }, async () => {
  const sdk = await sdkIn(tmp());
  const d = profile(sdk.runtime.profilesRoot);
  assert.deepEqual(sdk.listSavedProfiles(), ["a".repeat(32)]);
  sdk.deleteProfile("a".repeat(32));
  assert.equal(existsSync(d), false);
  assert.deepEqual(sdk.listSavedProfiles(), []);
  sdk.deleteProfile("b".repeat(32)); // unknown: nothing to do
});

test("deleteProfile refuses an id that is not a folder name", { skip: !MODERN }, async () => {
  const sdk = await sdkIn(tmp());
  const d = profile(sdk.runtime.profilesRoot);
  for (const bad of ["", ".", "..", "../x", "a/b", "a\\b"]) assert.throws(() => sdk.deleteProfile(bad), /invalid profile id/);
  assert.equal(existsSync(d), true);
});

test("deleteProfile throws for a profile that cannot be deleted", { skip: !MODERN || !canDenyWrite }, async () => {
  const sdk = await sdkIn(tmp());
  const d = profile(sdk.runtime.profilesRoot);
  chmodSync(join(d, "Default", "Network"), 0o500);
  cleanup.unshift(() => chmodSync(join(d, "Default", "Network"), 0o755));
  assert.throws(() => sdk.deleteProfile("a".repeat(32)));
});
