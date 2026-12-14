#!/usr/bin/env bash
set -euo pipefail

CERT_NAME="${1:-ScrollShot Local Dev}"
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"

if security find-identity -v -p codesigning "$KEYCHAIN" 2>/dev/null | grep -Fq "\"$CERT_NAME\""; then
    echo "==> Code-signing identity '$CERT_NAME' already exists."
    exit 0
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

cat > "$TMP_DIR/cert.cnf" <<EOF
[ req ]
default_bits       = 2048
distinguished_name = req_dn
x509_extensions    = v3_codesign
prompt             = no

[ req_dn ]
CN = $CERT_NAME

[ v3_codesign ]
basicConstraints       = critical, CA:false
keyUsage               = critical, digitalSignature
extendedKeyUsage       = critical, codeSigning
subjectKeyIdentifier   = hash
EOF

echo "==> Generating self-signed code-signing certificate '$CERT_NAME'..."
openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "$TMP_DIR/key.pem" \
    -out "$TMP_DIR/cert.pem" \
    -days 3650 \
    -config "$TMP_DIR/cert.cnf" 2>/dev/null

PASS="scrollshot-local-tmp"
# Use legacy PKCS#12 algorithms if OpenSSL 3 defaults are rejected by macOS security import.
if ! openssl pkcs12 -export -legacy \
    -inkey "$TMP_DIR/key.pem" \
    -in "$TMP_DIR/cert.pem" \
    -out "$TMP_DIR/cert.p12" \
    -passout "pass:$PASS" 2>/dev/null; then
    openssl pkcs12 -export \
        -inkey "$TMP_DIR/key.pem" \
        -in "$TMP_DIR/cert.pem" \
        -out "$TMP_DIR/cert.p12" \
        -passout "pass:$PASS"
fi

echo "==> Importing identity into login keychain..."
security import "$TMP_DIR/cert.p12" \
    -k "$KEYCHAIN" \
    -P "$PASS" \
    -T /usr/bin/codesign \
    -T /usr/bin/security >/dev/null

echo "==> Trusting certificate for code signing..."
security add-trusted-cert -r trustRoot -p codeSign -k "$KEYCHAIN" "$TMP_DIR/cert.pem"

echo "==> Verifying available code-signing identities:"
security find-identity -v -p codesigning "$KEYCHAIN" | grep -F "$CERT_NAME" || true
