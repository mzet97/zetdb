# ZetDB-only TCP/RESP k6 results — 2026-12-11

- Target: ZetDB release binary running inside WSL Ubuntu on `127.0.0.1:16380`.
- Load generator: k6 v2.4.0 with `xk6-tcp` v0.3.1.
- One k6 invocation, 1 VU, 100 commands per pipeline batch, 50,000 batches, 5,000,000 commands total.
- The invocation ran five sequential phases: 1,000,000 each of PING, SET, GET, DEL, and INCR.
- GET read the keys created by SET; DEL removed them; INCR operated on missing keys and returned 1.
- Overall throughput: 33,450 commands/s over 2m29.1s. All 5,000,000 responses passed checks; 0 errors.
- No Redis instance or remote VM was used.

## Per-operation results

For each batch, k6 sends 100 RESP commands in one socket write and then collects and validates all 100 responses. It does not wait for a response after each command. The throughput below is measured within each sequential phase. Latency is for a full 100-command batch, including the TCP connection and all responses.

| Operation | Commands | Throughput (ops/s) | Mean batch latency | p95 batch latency | Errors |
|---|---:|---:|---:|---:|---:|
| PING | 1,000,000 | 33,615 | 2.94 ms | 4 ms | 0 |
| SET | 1,000,000 | 32,014 | 3.09 ms | 4 ms | 0 |
| GET | 1,000,000 | 32,291 | 3.07 ms | 4 ms | 0 |
| DEL | 1,000,000 | 34,221 | 2.89 ms | 4 ms | 0 |
| INCR | 1,000,000 | 35,338 | 2.80 ms | 4 ms | 0 |

Latency statistics use millisecond-resolution `Date.now()`. DEL had a 407 ms maximum batch-latency outlier; its p95 was 4 ms. This is a local WSL benchmark, not a sustained-load result or a Redis comparison. The temporary ZetDB process used `/tmp/zetdb-k6-five-million.zdb`, periodic snapshots were disabled, and the process was stopped after the run.
