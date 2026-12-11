# ZetDB-only TCP/RESP k6 run — 2026-12-11

- Environment: WSL Ubuntu, local release binary on `127.0.0.1:16380`
- Tooling: k6 v2.4.0 with `xk6-tcp` v0.3.1
- Load: 2 VUs, 500 shared iterations, 2,000 RESP commands across PING, SET, GET, and DEL
- Throughput: 3,391 commands/s
- Command latency: 0.409 ms average, 1 ms p90, 1 ms p95, 4 ms maximum
- Response errors: 0 of 2,000

The test used a unique key prefix and deleted each key after GET. This is a short app-only smoke run, not a merge threshold or a long-duration performance claim.
