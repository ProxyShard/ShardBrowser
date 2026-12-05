#!/bin/sh
# Test CA for the proxy TLS check (CONTRACT §2, client.rs): roots A (primary), B (backup) and a
# stranger, each with the Name Constraints of the real roots (any IP + the four zones);
# intermediates "ShardX Proxy Intermediate G<N>"; leaves for 127.0.0.1 as the proxy serves them
# (<name>.pem = leaf, intermediate, PKCS#8 key). Valid for a hundred years, the expired leaf aside.
# Copies live in node/test/fixtures/proxy_tls and rust/testdata/proxy_tls: rerun and copy all three.
# Needs OpenSSL 3.4+ (-not_before/-not_after).
set -eu
cd "$(dirname "$0")"
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
DAYS=36500
key() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1" 2>/dev/null; }

root() { # name cn
  key "$W/$1.key"
  cat > "$W/$1.cnf" <<CNF
[req]
distinguished_name = dn
prompt = no
x509_extensions = ext
[dn]
CN = $2
[ext]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
subjectKeyIdentifier = hash
nameConstraints = critical, permitted;IP:0.0.0.0/0.0.0.0, permitted;IP:::/::, permitted;DNS:relay.shardx.com, permitted;DNS:dc.shardx.com, permitted;DNS:isp.shardx.com, permitted;DNS:mobile.shardx.com
CNF
  openssl req -x509 -new -key "$W/$1.key" -config "$W/$1.cnf" -days $DAYS -sha256 -out "$1.pem"
}

inter() { # name issuer cn
  key "$W/$1.key"
  printf 'basicConstraints = critical, CA:TRUE, pathlen:0\nkeyUsage = critical, keyCertSign, cRLSign\nsubjectKeyIdentifier = hash\nauthorityKeyIdentifier = keyid\n' > "$W/$1.ext"
  openssl req -new -key "$W/$1.key" -subj "/CN=$3" -out "$W/$1.csr"
  openssl x509 -req -in "$W/$1.csr" -CA "$2.pem" -CAkey "$W/$2.key" -set_serial "0x$(openssl rand -hex 8)" \
    -days $DAYS -sha256 -extfile "$W/$1.ext" -out "$W/$1.pem" 2>/dev/null
}

leaf() { # name issuer-pem issuer-key san [dates...]
  name=$1; ipem=$2; ikey=$3; san=$4; shift 4
  key "$W/$name.leaf.key"
  printf 'basicConstraints = critical, CA:FALSE\nkeyUsage = critical, digitalSignature\nextendedKeyUsage = serverAuth\nsubjectAltName = %s\nauthorityKeyIdentifier = keyid\n' "$san" > "$W/$name.leaf.ext"
  openssl req -new -key "$W/$name.leaf.key" -subj "/CN=proxy" -out "$W/$name.leaf.csr"
  if [ $# -gt 0 ]; then dates="$*"; else dates="-days $DAYS"; fi
  # shellcheck disable=SC2086
  openssl x509 -req -in "$W/$name.leaf.csr" -CA "$ipem" -CAkey "$ikey" -set_serial "0x$(openssl rand -hex 8)" \
    $dates -sha256 -extfile "$W/$name.leaf.ext" -out "$W/$name.leaf.pem" 2>/dev/null
}

bundle() { # name leaf-name [inter-name]
  { cat "$W/$2.leaf.pem"; [ $# -gt 2 ] && cat "$W/$3.pem"; openssl pkcs8 -topk8 -nocrypt -in "$W/$2.leaf.key"; } > "$1.pem"
}

root root_a "Test Proxy Root A"
root root_b "Test Proxy Root B"
root stranger_root "Stranger Root"
cat root_a.pem root_b.pem > roots.pem

inter a_g1 root_a "ShardX Proxy Intermediate G1"
inter a_g2 root_a "ShardX Proxy Intermediate G2"
inter a_g5 root_a "ShardX Proxy Intermediate G5"
inter a_nogen root_a "ShardX Proxy Intermediate"
inter b_g3 root_b "ShardX Proxy Intermediate G3"
inter s_g9 stranger_root "ShardX Proxy Intermediate G9"

IP="IP:127.0.0.1"
for c in a_g1 a_g2 a_g5 a_nogen b_g3 s_g9; do leaf "$c" "$W/$c.pem" "$W/$c.key" "$IP"; bundle "$c" "$c" "$c"; done
leaf a_g1_other_ip "$W/a_g1.pem" "$W/a_g1.key" "IP:127.0.0.2"; bundle a_g1_other_ip a_g1_other_ip a_g1
leaf a_g1_expired "$W/a_g1.pem" "$W/a_g1.key" "$IP" -not_before 20200101000000Z -not_after 20210101000000Z
bundle a_g1_expired a_g1_expired a_g1
leaf a_g1_outside "$W/a_g1.pem" "$W/a_g1.key" "$IP, DNS:google.com"; bundle a_g1_outside a_g1_outside a_g1
leaf a_direct root_a.pem "$W/root_a.key" "$IP"; bundle a_direct a_direct
echo "written to $(pwd)"
