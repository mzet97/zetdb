# ZetDB-only TCP/RESP k6 results — 2026-12-11

- Target: ZetDB release binary inside WSL Ubuntu on `127.0.0.1:16380`.
- Load generator: k6 v2.4.0 with `xk6-tcp` v0.3.1.
- Pipelined load: 2 VUs, 100 iterations per VU, 100 commands per batch, 20,000 commands per isolated run.
- SET creates the keys used by separate GET and DEL runs. GET reads the same key set; DEL consumes it.
- No Redis instance or remote VM was used.

## Pipelined: send each batch before awaiting responses

For each batch, k6 writes all 100 RESP requests in one socket write, then collects and checks the 100 replies. It does not wait for each individual response before sending the next request.

| Command | Throughput (ops/s) | Mean batch latency | p95 batch latency | Errors |
|---|---:|---:|---:|---:|
| PING | 48,847 | 4.04 ms | 6 ms | 0 / 20,000 |
| SET | 50,338 | 3.91 ms | 5 ms | 0 / 20,000 |
| GET | 46,278 | 4.20 ms | 6 ms | 0 / 20,000 |
| DEL | 53,820 | 3.67 ms | 5 ms | 0 / 20,000 |

Batch latency includes opening the connection and receiving all batch responses; it is not the latency of one command. The harness uses millisecond-resolution `Date.now()`, so latency percentiles have 1 ms granularity. Throughput is measured in individual commands per second, not batches per second.

## Earlier serial sample

This sample ran one request and awaited its response before sending another. Each operation opened a connection. It is retained for context, but its rates are not directly comparable with the pipelined run.

| Command | Throughput (ops/s) | Mean operation latency | p95 | Errors |
|---|---:|---:|---:|---:|
| PING | 2,294 | 0.839 ms | 1 ms | 0 / 1,000 |
| SET | 2,336 | 0.823 ms | 1 ms | 0 / 1,000 |
| GET | 2,280 | 0.848 ms | 1 ms | 0 / 1,000 |
| DEL | 1,891 | 1.010 ms | 2 ms | 0 / 1,000 |

Both are short local WSL samples, not sustained-load claims or Redis comparisons. The temporary server used a `/tmp` snapshot path with periodic snapshots disabled and was stopped after the runs.
