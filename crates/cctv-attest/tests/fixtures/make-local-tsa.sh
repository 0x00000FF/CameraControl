#!/bin/sh
# Makes the local-*.tsr fixtures: a private authority with one good signer and
# several faulty ones. All answers are for the digest and nonce in local.tsq.
# Needs OpenSSL 3 or newer. The keys are thrown away.
set -eu
out=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

cat > c.cnf <<'C'
[req]
distinguished_name = dn
[dn]
[root]
basicConstraints = critical,CA:true
keyUsage = critical,keyCertSign,cRLSign
[badca]
basicConstraints = critical,CA:true
keyUsage = critical,cRLSign
[good]
extendedKeyUsage = critical,timeStamping
keyUsage = critical,digitalSignature
[noeku]
keyUsage = critical,digitalSignature
[noncritical]
extendedKeyUsage = timeStamping
[mixed]
extendedKeyUsage = critical,timeStamping,codeSigning
[tsa]
default_tsa = t
[t]
serial = serial
default_policy = 1.2.3.4.1
digests = sha256
signer_digest = sha256
ess_cert_id_alg = sha256
C
echo 01 > serial

key() { openssl genpkey -quiet -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1.key"; }
ca() { # name, issuer, section
    key "$1"
    openssl req -new -config c.cnf -key "$1.key" -subj "/O=Test/CN=$1" -out "$1.csr"
    openssl x509 -req -in "$1.csr" -CA "$2.pem" -CAkey "$2.key" -days 7300 -extfile c.cnf -extensions "$3" -out "$1.pem" 2>/dev/null
}
key root
openssl req -x509 -new -config c.cnf -extensions root -key root.key -subj "/O=Test/CN=Test Root" -days 7300 -out root.pem
ca badca root badca
for s in good noeku noncritical mixed; do ca $s root $s; done
ca underbad badca good
key expired
openssl req -new -config c.cnf -key expired.key -subj "/O=Test/CN=expired" -out expired.csr
openssl x509 -req -in expired.csr -CA root.pem -CAkey root.key -not_before 20200101000000Z -not_after 20210101000000Z \
    -extfile c.cnf -extensions good -out expired.pem 2>/dev/null

openssl rand -hex 32 > hex
openssl ts -query -digest "$(cat hex)" -sha256 -cert -out local.tsq 2>/dev/null
openssl ts -reply -config c.cnf -section t -queryfile local.tsq -signer good.pem -inkey good.key -out local-good.tsr 2>/dev/null

# The others are signed as plain CMS: "openssl ts" refuses such certificates.
openssl ts -reply -in local-good.tsr -token_out -out token.der 2>/dev/null
openssl cms -verify -noverify -inform DER -in token.der -binary -out tst.der 2>/dev/null
wrap() { # name: PKIStatusInfo "granted" and the token
    python3 -I - "$1" <<'P'
import sys
def tlv(tag, v):
    n = len(v)
    l = bytes([n]) if n < 128 else bytes([0x82, n >> 8, n & 255])
    return bytes([tag]) + l + v
t = open(sys.argv[1] + ".p7", "rb").read()
open("local-" + sys.argv[1] + ".tsr", "wb").write(tlv(0x30, bytes.fromhex("3003020100") + t))
P
}
for s in good noeku noncritical mixed expired underbad; do
    [ $s = underbad ] && extra="-certfile badca.pem" || extra=
    openssl cms -sign -cades -binary -nodetach -md sha256 -econtent_type 1.2.840.113549.1.9.16.1.4 \
        -signer $s.pem -inkey $s.key $extra -in tst.der -outform DER -out $s.p7
    [ $s = good ] || wrap $s
done
# Signed by the good key, but without naming its certificate.
openssl cms -sign -binary -nodetach -md sha256 -econtent_type 1.2.840.113549.1.9.16.1.4 \
    -signer good.pem -inkey good.key -in tst.der -outform DER -out noess.p7
wrap noess
# No certificate in the token.
openssl cms -sign -cades -binary -nodetach -nocerts -md sha256 -econtent_type 1.2.840.113549.1.9.16.1.4 \
    -signer good.pem -inkey good.key -in tst.der -outform DER -out nocert.p7
wrap nocert
# A refusal: the authority does not accept SHA-512.
openssl ts -query -digest "$(cat hex)$(cat hex)" -sha512 -out bad.tsq 2>/dev/null
openssl ts -reply -config c.cnf -section t -queryfile bad.tsq -signer good.pem -inkey good.key -out local-rejected.tsr 2>/dev/null

python3 -I -c 'import sys; open("local.dig","wb").write(bytes.fromhex(open("hex").read()))'
cp root.pem "$out/local-root.pem"
cp local.dig local.tsq local-*.tsr "$out/"
