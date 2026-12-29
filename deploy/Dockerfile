# syntax=docker/dockerfile:1

FROM node:26-slim@sha256:d1bc497dd8ceb2b022365a924f667bca16d1cfe64079911ede70f426a8346818 AS web-builder
RUN npm install -g pnpm@12.29.0
WORKDIR /src/web
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml ./
RUN pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm typecheck && pnpm build

FROM rust:1.100.1-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS rust-builder
ARG VERSION=dev
ARG SOURCE_DATE_EPOCH=0
ENV SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH}
RUN apt-get update && \
    apt-get install -y --no-install-recommends build-essential pkg-config ca-certificates \
        $(if [ "$(dpkg --print-architecture)" = "amd64" ]; then echo nasm; fi) && \
    rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY crates ./crates
COPY bins ./bins
COPY --from=web-builder /src/web/dist /src/web/dist
RUN mkdir -p /out && \
    OMI_EMBED_WEBDIST=/src/web/dist OMI_VERSION="${VERSION}" \
        RUSTFLAGS="--remap-path-prefix=/usr/local/cargo=/cargo --remap-path-prefix=/usr/local/rustup=/rustup" \
        cargo build --release --locked --bin oh-my-images && \
    cp target/release/oh-my-images /out/oh-my-images && \
    strip --strip-all /out/oh-my-images

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates tzdata && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --gid 65532 --system nonroot && \
    useradd --uid 65532 --gid 65532 --system --home-dir /app --shell /usr/sbin/nologin nonroot && \
    mkdir -p /app/data && \
    chown -R 65532:65532 /app
WORKDIR /app
COPY --from=rust-builder --chmod=0755 /out/oh-my-images /usr/local/bin/oh-my-images
USER 65532:65532
ENV OMI_DATA_DIR=/app/data \
    OMI_ENV_FILE=/app/data/.env
LABEL org.opencontainers.image.title="Oh-My-Images" \
      org.opencontainers.image.description="Pure-Rust cloud-native image hosting and album SaaS backed by PostgreSQL 19 and DuckLake" \
      org.opencontainers.image.url="https://github.com/retvyn/oh-my-images" \
      org.opencontainers.image.source="https://github.com/retvyn/oh-my-images" \
      org.opencontainers.image.licenses="MIT"
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=5s --start-period=15s --retries=5 \
    CMD ["/usr/local/bin/oh-my-images", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/oh-my-images"]
CMD ["serve"]
