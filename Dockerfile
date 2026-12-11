# --- Stage 1: Build ---
FROM rust:1.99-bookworm AS builder

WORKDIR /usr/src/zetdb

# Cache dependencies
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src/bin && echo "fn main() {}" > src/main.rs && \
    echo "" > src/lib.rs && \
    for f in bench maxthroughput pipeline redis_compare saturation; do \
      echo "fn main() {}" > "src/bin/${f}.rs"; \
    done && \
    cargo build --release && rm -rf src

# Build actual binary
COPY . .
RUN touch src/main.rs src/lib.rs && cargo build --release

# --- Stage 2: Runtime ---
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates && rm -rf /var/lib/apt/lists/* && \
    mkdir -p /data && chown 65532:65532 /data

COPY --from=builder /usr/src/zetdb/target/release/zetdb /usr/local/bin/zetdb

EXPOSE 6379
VOLUME ["/data"]
USER 65532:65532

ENTRYPOINT ["zetdb", "--bind-addr", "0.0.0.0", "--snapshot-path", "/data/dump.zdb", "--aof-path", "/data/appendonly.zdb"]
