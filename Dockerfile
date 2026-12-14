# syntax=docker/dockerfile:1
FROM rust:1.100.1-trixie AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY crates ./crates
COPY tests/parity ./tests/parity
RUN cargo build --locked --release -p ckb-explorer-rust -p parity \
    --bin ckb-explorer-rust --bin diff-sidecar

FROM debian:trixie-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /app/config
WORKDIR /app
USER 10001:10001

FROM runtime AS api
COPY --from=builder /src/target/release/ckb-explorer-rust /usr/local/bin/ckb-explorer-rust
COPY config/settings.mainnet.yml config/settings.testnet.yml /app/config/
ENV PORT=3001
EXPOSE 3001
ENTRYPOINT ["ckb-explorer-rust"]
CMD ["api"]

FROM runtime AS diff-sidecar
COPY --from=builder /src/target/release/diff-sidecar /usr/local/bin/diff-sidecar
EXPOSE 4000
ENTRYPOINT ["diff-sidecar", "--bind", "0.0.0.0"]
CMD ["--port", "4000"]
