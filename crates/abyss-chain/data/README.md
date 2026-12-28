# Vendored data

`pools-v2.json` is the mining pool table of [mempool/mining-pools](https://github.com/mempool/mining-pools)
at commit `d4ef40fa30ffba4c1ff10fc99f321f8054f000f0` (2026-11-29), unmodified (git blob `38b68c4c`).
MIT License, see `POOLS-LICENSE`.

Abyss compiles it into the binary (`crates/abyss-chain/src/pools.rs`). To update it: replace the file, run
`cargo test -p abyss-chain pools`, deploy. Stored blocks keep their coinbase data and are re-identified with the
new table at the next start; docs/API.md "Mining pools" describes the matching rules.
