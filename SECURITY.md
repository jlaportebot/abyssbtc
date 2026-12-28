# Security Policy

## Reporting a Vulnerability
If you discover a security vulnerability in Abyss (XSS, CSP bypass, memory/DoS bug, parser crash, wallet-key leakage, or RPC/REST handling issue), please report it privately via GitHub Security Advisories on this repository rather than opening a public issue.

## Security Model
- Abyss is read-only against Bitcoin Core (no transaction broadcasting, wallet RPCs, or node administration RPCs).
- `POST /api/wallet` processes extended public keys in memory only (`Cache-Control: no-store`) and refuses private keys and recovery phrases.
- See [docs/DEPLOY.md](docs/DEPLOY.md) for systemd sandboxing and public reverse-proxy hardening recommendations.
