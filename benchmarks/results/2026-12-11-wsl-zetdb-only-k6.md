# ZetDB-only TCP/RESP k6 results — 2026-12-11

- Target: ZetDB release binary running inside WSL Ubuntu on `127.0.0.1:16380`.
- Load generator: k6 v2.4.0 with `xk6-tcp` v0.3.1.
- Concurrency: 2 VUs, 500 iterations per VU, 1,000 operations per command.
- Connection model: one new TCP connection per operation; throughput and latency include connection establishment.
- Payload: PING; SET/GET use a one-byte value; DEL removes keys created by the isolated SET run.
- Each command ran in a separate k6 invocation. SET prepared the key set; GET read it in its own invocation; DEL consumed it in its own invocation. No Redis instance or remote VM was used.

| Command | Throughput (ops/s) | Mean latency | p95 latency | Errors |
|---|---:|---:|---:|---:|
| PING | 2,294 | 0.839 ms | 1 ms | 0 / 1,000 |
| SET | 2,336 | 0.823 ms | 1 ms | 0 / 1,000 |
| GET | 2,280 | 0.848 ms | 1 ms | 0 / 1,000 |
| DEL | 1,891 | 1.010 ms | 2 ms | 0 / 1,000 |

The harness reports operation round-trip latency using millisecond-resolution `Date.now()`, so the p95 values have 1 ms granularity. Throughput is the k6 operation counter rate for each isolated invocation. Since the previous mixed run reused one connection for four commands, its aggregate rate is not directly comparable with these per-command runs. This is a short local WSL sample, not a sustained-load result or a Redis comparison. The temporary server used `/tmp/zetdb-k6-isolated.zdb` with periodic snapshots disabled and was stopped after the run.
