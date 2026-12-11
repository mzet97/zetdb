# ZetDB maximum tested RESP throughput — WSL — 2026-12-11

- Build: Rust release profile, WSL Ubuntu.
- Protocol: real RESP arrays over TCP; Rust-native load generator, no k6.
- Each sample ran for 2 seconds with pipelined batches; every response frame was parsed and validated.
- Configurations swept: 8 clients with pipeline 100; 16, 32, and 64 clients with pipeline 500 for every command; PING and DEL also tested 128 and 256 clients.
- The application and generator ran in one process on the same WSL machine. These are maximum observed settings from this sweep, not theoretical limits or a Redis comparison.

| Operation | Highest tested throughput | Clients | Batch | Response errors |
|---|---:|---:|---:|---:|
| PING | 16,610,890 ops/s | 256 | 500 | 0 |
| SET | 5,036,216 ops/s | 32 | 500 | 0 |
| GET | 6,687,640 ops/s | 32 | 500 | 0 |
| DEL | 8,331,293 ops/s | 256 | 500 | 0 |
| INCR | 4,811,425 ops/s | 16 | 500 | 0 |

The generator used a 100,000-key ring for SET/GET/DEL and a 1,000-key ring for INCR. SET overwrites after filling the ring; GET reads seeded values. DEL clients share the ring, so concurrent clients quickly turn many deletes into misses; the DEL peak is not sustained deletion of distinct existing keys. The Rust-native RESP harness is [src/bin/resp_pipeline.rs](../../src/bin/resp_pipeline.rs).
