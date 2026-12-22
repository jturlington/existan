# Multi-stage build: SolidJS UI + Rust server with embedded assets.
# Result: a single /usr/local/bin/existan binary, suitable for --read-only rootfs
# with writable mounts at /data and /plugins.

# --- Stage 1: build web/dist ---
FROM node:22-alpine AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

# --- Stage 2: compile existan (embeds web/dist) ---
FROM rust:1-slim AS builder
WORKDIR /src
RUN apt-get update \
  && apt-get install -y --no-install-recommends build-essential pkg-config libssl-dev \
  && rm -rf /var/lib/apt/lists/*

COPY server-rs/ ./server-rs/
COPY --from=web /src/web/dist ./web/dist

WORKDIR /src/server-rs
RUN cargo build --release --locked \
  && strip target/release/existan

# --- Stage 3: minimal non-root runtime (no curl; built-in healthcheck) ---
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates \
  && rm -rf /var/lib/apt/lists/* \
  && useradd --system --uid 10001 --home /data --shell /usr/sbin/nologin existan \
  && mkdir -p /data /plugins \
  && chown existan:existan /data /plugins \
  && find /usr -perm /6000 -type f -exec chmod a-s {} + 2>/dev/null || true

COPY --from=builder /src/server-rs/target/release/existan /usr/local/bin/existan

ENV EXISTAN_HOST=0.0.0.0 \
    EXISTAN_PORT=8765 \
    EXISTAN_DB_PATH=/data/existan.db \
    EXISTAN_PLUGINS_DIR=/plugins \
    EXISTAN_AUTH=1

EXPOSE 8765
VOLUME ["/data", "/plugins"]
USER existan
WORKDIR /data

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/existan", "healthcheck"]

ENTRYPOINT ["/usr/local/bin/existan"]
