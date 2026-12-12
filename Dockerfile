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
RUN mkdir -p /data && chown 65532:65532 /data

# --- Stage 2: Runtime ---
FROM gcr.io/distroless/cc-debian13:nonroot

COPY --from=builder /usr/src/zetdb/target/release/zetdb /usr/local/bin/zetdb
COPY --from=builder --chown=65532:65532 /data /data

EXPOSE 6379
VOLUME ["/data"]
USER 65532:65532

ENTRYPOINT ["zetdb", "--bind-addr", "0.0.0.0", "--snapshot-path", "/data/dump.zdb", "--aof-path", "/data/appendonly.zdb"]
