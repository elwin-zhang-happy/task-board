# syntax=docker/dockerfile:1

# Build from the repository root:
#   docker build -f deploy/sync-server/Dockerfile -t lighthouse-sync .
FROM rust:1.98-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The root workspace lists src-tauri; Cargo needs its manifest to load the
# workspace even though only the sync-server package is built.
COPY src-tauri/Cargo.toml ./src-tauri/Cargo.toml
COPY src-tauri/build.rs ./src-tauri/build.rs
COPY src-tauri/src ./src-tauri/src
RUN cargo build --release --locked -p lighthouse-task-board-sync-server --bin sync-server

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin lighthouse \
    && mkdir -p /data \
    && chown lighthouse:lighthouse /data

COPY --from=builder /src/target/release/sync-server /usr/local/bin/sync-server

USER lighthouse
WORKDIR /data
VOLUME ["/data"]
EXPOSE 17830

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:17830/api/health || exit 1

ENTRYPOINT ["sync-server"]
# TLS is terminated by Caddy on the compose network; the port is not published.
CMD ["serve", "--data-dir", "/data", "--bind", "0.0.0.0:17830", "--allow-insecure-http", "--trust-proxy"]
