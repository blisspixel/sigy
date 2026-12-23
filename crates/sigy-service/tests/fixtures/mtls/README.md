# Mutual-TLS loopback fixtures

All DER files in this directory are deliberately public, test-only ECDSA P-256 keys and certificates
for loopback verification tests (`sigy-service` remote mTLS control and `sigy-client` remote parity).
Never install `ca-cert.der` into any system trust store or use any key in this directory operationally.

- `ca-cert.der`: Self-signed test-only CA (`CN=sigy-fixture-ca.invalid`, `CA=true`).
- `server-cert.der` / `server-key.der`: CA-signed server identity (`CN=sigy-remote.invalid`, SAN `sigy-remote.invalid`, `localhost`, `127.0.0.1`, EKU `ServerAuth`).
- `client-cert.der` / `client-key.der`: CA-signed client identity (`CN=sigy-client.invalid`, SAN `sigy-client.invalid`, EKU `ClientAuth`).
- `rogue-cert.der` / `rogue-key.der`: Untrusted self-signed client identity (`CN=rogue.invalid`, EKU `ClientAuth`) used to verify mTLS rejection.

Regenerated cleanly via .NET `Security.Cryptography.X509Certificates.CertificateRequest` with ECDSA P-256 and SHA-256 signatures (no external OpenSSL runtime needed).
