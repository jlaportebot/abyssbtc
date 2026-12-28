# Deploying Abyss (Self-Hosted)

## Topology
Abyss runs as a single Rust binary (`abyss`) alongside a local `electrs` 0.11 database (opened strictly read-only as a RocksDB secondary) and connects to Bitcoin Core over JSON-RPC (`:8332`), binary REST (`rest=1`), and P2P (`:8333`) on localhost or your private LAN.

## Bitcoin Core: `rest=1` (Recommended)
Enabling `rest=1` in `bitcoin.conf` lets Abyss fetch spent transaction outputs via `/rest/spenttxouts/<hash>.bin` instead of `getblock <hash> 3` (~10x faster with far lower memory/CPU on Bitcoin Core).

REST has **no login** and serves public chain/mempool data to every address in `rpcallowip`, so keep `rpcallowip` strictly limited to localhost or your private LAN and never expose port 8332 publicly. If `rest=1` is off, Abyss automatically falls back to `getblock <hash> 3`.

## Build
```bash
scripts/build-wasm.sh               # optional: builds WebGL2/WASM graph renderer (requires wasm-pack)
python3 scripts/build-frontend.py   # builds content-hashed static bundle into frontend/dist
cargo build --release -p abyss-server --bin abyss
```

## Configuration
Copy [deploy/abyss.example.toml](../deploy/abyss.example.toml) to `/var/lib/abyss/abyss.toml` and set your node URL, `electrs_db`, `store_path`, and `static_dir`. Unknown TOML keys are rejected at startup.

Store the Bitcoin Core RPC password in `/var/lib/abyss/abyss.env` (mode `600`, never committed):
```env
ABYSS_RPC_PASS=your-rpc-password
RUST_LOG=info
```

Set `allowed_hosts` in `abyss.toml` if placing a reverse proxy with a domain name in front of Abyss (protects against DNS rebinding).

## Systemd Sandbox
[deploy/abyss.service](../deploy/abyss.service) runs Abyss under a hardened systemd unit (`systemd-analyze security` rating `1.5`):
- `ProtectSystem=strict`, `ProtectHome=tmpfs`, `NoNewPrivileges=yes`, `CapabilityBoundingSet=`, `MemoryDenyWriteExecute=yes`, `SystemCallFilter=@system-service`.
- Read-only access to the `electrs` database and install directory; writable access limited to `db/` and `secondary/`.
- `MemoryMax=3584M`, `MemorySwapMax=0`, `MALLOC_ARENA_MAX=2`, `MALLOC_TRIM_THRESHOLD_=131072`, `MIMALLOC_PURGE_DELAY=100`.

## Public Exposure Recommendations
Abyss intentionally has no login or built-in per-IP rate limiter. If exposing an instance to the public internet:
1. Do not forward ports directly to Abyss or Bitcoin Core. Use an outbound-only encrypted tunnel or private reverse proxy.
2. Put an edge proxy / rate limiter in front of `/api/*` with strict route/method/body-size allowlists and per-IP caps (especially on `/api/wallet*`, `/api/balances*`, `/api/trace`, and `/api/address/*`).
3. Isolate the tunnel daemon with kernel network rules (`IPAddressDeny`) so it cannot reach Bitcoin Core or other LAN services.
4. Keep `Cache-Control: no-store` on `/api/wallet*`, `/api/balances*`, and SSE streams.
