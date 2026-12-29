<div align="center">

<img src="web/public/logo.png" width="76" height="76" alt="Oh-My-Images" />

# Oh-My-Images

**Self-hosted image hosting & cloud album platform in a single Rust binary**

**English** | [简体中文](README.zh-CN.md)

[![CI](https://github.com/retvyn/oh-my-images/actions/workflows/ci.yml/badge.svg)](https://github.com/retvyn/oh-my-images/actions/workflows/ci.yml)
[![Release](https://github.com/retvyn/oh-my-images/actions/workflows/release.yml/badge.svg)](https://github.com/retvyn/oh-my-images/actions/workflows/release.yml)
[![GitHub Release](https://img.shields.io/github/v/release/retvyn/oh-my-images?display_name=tag)](https://github.com/retvyn/oh-my-images/releases)
[![GHCR](https://img.shields.io/badge/ghcr.io-retvyn%2Foh--my--images-blue)](https://github.com/retvyn/oh-my-images/pkgs/container/oh-my-images)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

</div>

Single-binary Rust platform backed by **PostgreSQL 19 (`>= 18.0`, optional `pg_duckdb` / DuckLake)**. Embeds a React 19 SPA (separated public portal & 6-domain RBAC admin console with Appearance Studio), in-process SIMD image pipeline, 10 storage drivers, `/i/{key}` transforms, TUS 1.0.0 resumable uploads, OpenAPI 3.1 (`/openapi.json`), AI Agent MCP (`/mcp`), and cold Parquet tiering with zero external daemons. TLS, DB, and storage drivers are pure Rust; `omi-media` links `libwebp-sys` (C) for WebP encoding.

## Highlights

- **Image Pipeline & Delivery**: SHA-256 deduplication, in-process SIMD WebP/AVIF transcoding & EXIF/ICC handling, dynamic `/i/{key}` transforms & signed private URLs, ThumbHash placeholders, 4-band MIH perceptual hash similarity & blacklist, dominant color palette, RGB histogram, OCR search, recycle bin, and in-place replacement.
- **Upload, API & Integrations**: Unified `/api/v1/*` REST API with OpenAPI 3.1 (`/openapi.json`), TUS 1.0.0 resumable uploads (`/api/v1/uploads`), AI Agent MCP server (`/mcp`), one-click ShareX / PicGo / uPic / Flameshot client config generation, scoped Personal Access Tokens, and HMAC-SHA256 signed user webhooks.
- **Separated Portal, Appearance Studio & Mobile**: Dual light/dark public portal, visual Appearance Studio (modular block pages, WCAG color schemes, templates, revision rollback, site assets), smart albums, password-protected shares, and an Android companion app (`android/`).
- **Security, RBAC & Operations**: 6-domain fine-grained Admin RBAC (`super_admin`, `content_moderator`, `commerce_manager`, `ops_manager`, plus custom roles), audited user impersonation, TOTP 2FA & Passkeys (WebAuthn), 7-day cooling-off account deletion, self-service multi-volume ZIP exports, plans/coupons/redeem codes/referrals, and 29 live DB integrity invariants.

## Architecture

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/architecture-en-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/architecture-en-light.svg" />
    <img alt="Oh-My-Images Runtime Architecture" src=".github/assets/architecture-en-dark.svg" width="100%" />
  </picture>
</p>

| Path | Responsibility |
| :--- | :--- |
| `bins/oh-my-images` | Unified CLI (`serve`, `api`, `worker`, `migrate`, `tiering`, `check-invariants`, …) |
| `crates/omi-server` | Thin Axum 0.8 handlers (`/api/v1/*`, `/mcp`, `/openapi.json`), auth/RBAC/rate-limit/idempotency middleware, embedded `web/dist` |
| `crates/omi-svc-media` | Upload, TUS 1.0.0, dedup, albums, sharing, `/i/{key}` delivery, account security (TOTP/Passkeys/webhooks), Zip64 exports, orphan GC |
| `crates/omi-svc-admin` | 6-domain RBAC, Appearance Studio, orders/coupons/redeem codes, tickets, delivery ops, installer, BI analytics |
| `crates/omi-media` | SIMD image pipeline (`libwebp-sys` C WebP; `aarch64` `ravif` NEON), visual analysis (pHash/colors/histogram), cache, captcha, QR |
| `crates/omi-storage` | 10 pure-Rust storage drivers with SSRF guards and AES-256-GCM secret masking |
| `crates/omi-drivers` | SSRF-safe adapters: `ai`, `scan`, `payment`, `oauth`, `mail`, `sms` |
| `crates/omi-net` | Shared SSRF-safe DNS/IP validator and pinned outbound HTTP client |
| `crates/omi-core` | `PgPool`, migrations `0001`–`0016` (96 logical `public` tables + 3 `ducklake_catalog` + `omi_meta.install_state`; runtime `omi_meta.schema_migrations`), 29 invariants, worker, tiering |
| `web/` | React 19 + TypeScript + Vite + Tailwind CSS v4 SPA and Playwright E2E |
| `android/` | Native Android WebView companion app (`make android-test`, `make apk`) |
| `specs/` & `scripts/` | 23 TLA+ specs (`specs/*.{tla,cfg}`, 24 non-vacuity witnesses) + Z3 verifier (`scripts/verify_z3.py`: 6 suites, 54 checks) |

## Quick Start

### 1. One-Click Script

`deploy/install.sh` supports **Docker Compose** (default, includes PG19 + `pg_duckdb`) and **Linux binary** (`systemd`, requires PG `>= 18.0`); both default to `127.0.0.1:8080`.

```bash
# Docker Compose (add `-s -- --mode binary` for bare-metal; see `--help` for --bind/--port/--version/--dir)
curl -fsSL https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/install.sh | bash
# Lifecycle: --dry-run | --upgrade | --status | --uninstall [--purge-data]
./deploy/install.sh --status
```

### 2. Docker Compose (Manual)

Pulls multi-arch (`linux/amd64`, `linux/arm64`) GHCR images with pinned `pgduckdb/pgduckdb:19-v1.2.3`:

```bash
mkdir -p oh-my-images && cd oh-my-images
curl -fsSLO https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/docker-compose.yml
curl -fsSL https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/.env.example -o .env
sed -i.bak "s/replace-with-strong-random-password/$(openssl rand -hex 24)/" .env && rm -f .env.bak
chmod 600 .env && docker compose up -d
```

Open `http://127.0.0.1:8080/install` (4-step Web Installer). Fetch the token with `docker exec omi-app /usr/local/bin/oh-my-images install-token`, and enter Host `postgres`, Port `5432`, DB `oh_my_images`, User `omi`, Password `POSTGRES_PASSWORD`. Local build: copy `deploy/.env.example` to `deploy/.env`, set `POSTGRES_PASSWORD`, run `make docker-up`. Scale horizontally by overriding the container command with `["api"]` or `["worker"]`.

### 3. Prebuilt Linux Binary

Grab `linux-amd64` or `linux-arm64` from [GitHub Releases](https://github.com/retvyn/oh-my-images/releases):

```bash
TAG="v0.0.1"; ARCH="amd64"
ARCHIVE="oh-my-images-${TAG}-linux-${ARCH}.tar.gz"
curl -fsSLO "https://github.com/retvyn/oh-my-images/releases/download/${TAG}/${ARCHIVE}"
curl -fsSLO "https://github.com/retvyn/oh-my-images/releases/download/${TAG}/SHA256SUMS"
grep " ${ARCHIVE}$" SHA256SUMS | sha256sum -c -
tar -xzf "${ARCHIVE}" && cd "oh-my-images-${TAG}-linux-${ARCH}"
./oh-my-images serve --addr 127.0.0.1:8080 --data-dir ./data --env-file ./data/.env
```

Without `pg_duckdb`, all features run in native PG monthly partition mode. Unit file: [`deploy/local/oh-my-images.service`](deploy/local/oh-my-images.service).

## Reverse Proxy

The bare binary and `deploy/local/oh-my-images.service` default to `OMI_ADDR=:8080` (**`0.0.0.0:8080`**); `deploy/docker-compose.yml` (`OMI_BIND_ADDR=127.0.0.1`) and `deploy/install.sh` bind loopback. Pass `--addr 127.0.0.1:8080` behind TLS termination and set `OMI_TRUSTED_PROXIES` (e.g. `127.0.0.1/32,::1/128` or Docker bridge CIDR).

```caddyfile
img.example.com { reverse_proxy 127.0.0.1:8080 { flush_interval -1 } }
```

```nginx
# Inside server { listen 443 ssl http2; server_name img.example.com; }
client_max_body_size 256m;
location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_buffering off; proxy_request_buffering off; proxy_read_timeout 300s;
}
```

## Probes, Metrics & Idempotency

- `GET /livez` (`200` liveness), `GET /healthz` (live DB + media probe; `503` when installed and degraded), `GET /readyz` (2 s-cached probe; `503` while draining or degraded).
- `GET /metrics` (Prometheus): requires `Authorization: Bearer <OMI_METRICS_TOKEN>` when set; empty restricts access to loopback (`403` remotely).
- `Idempotency-Key` (`1..=192` printable ASCII): required on `POST /api/v1/user/orders`, `POST /api/v1/user/orders/{trade_no}/pay`, `POST /api/v1/admin/users/{id}/capacity-grants`, and `POST /api/v1/admin/orders/{id}/refund`; format-validated globally when supplied elsewhere.

## Configuration

Env vars override `OMI_ENV_FILE` for `EnvConfig` keys. Keys marked `†` read **only** from `std::env::var`, ignoring `OMI_ENV_FILE` (use `systemd` `EnvironmentFile=`). See [`deploy/.env.example`](deploy/.env.example) for Compose defaults; other runtime settings live in Admin UI.

| Variable | Default | Notes |
| :--- | :--- | :--- |
| `APP_ENV` / `OMI_ADDR` | `production` / `:8080` | `production`\|`development`; `:port` binds `0.0.0.0:port` |
| `OMI_DATA_DIR` / `OMI_ENV_FILE` | `./data` / `.env` | Data dir; runtime `.env` written by installer |
| `OMI_WEB_DIR` / `OMI_SITE_URL` | `""` | External SPA override; public origin URL |
| `OMI_MEDIA_URL` / `OMI_MEDIA_ENFORCE_HOST` | `""` / auto | Separate media origin (distinct from `OMI_SITE_URL`); enforce Host check on `/i/*` |
| `OMI_MAX_UPLOAD_BYTES` | `104857600` | Global hard ceiling per upload in bytes (max `268435456`) |
| `OMI_ALLOWED_LOCAL_ROOTS` / `OMI_ALLOW_FILENAME_NAMING_RULE` | `""` / `false` | Additional local storage roots (comma-separated); allow `{filename}` naming rule |
| `DATABASE_URL` | `""` | Full PG DSN (overrides `PG_*`) |
| `PG_HOST` / `PG_PORT` / `PG_USER` / `PG_PASSWORD` / `PG_DATABASE` / `PG_SSLMODE` | `127.0.0.1` / `5432` / `omi` / `""` / `oh_my_images` / `disable` | Used only when `DATABASE_URL` is empty and `PG_HOST` or `PG_DATABASE` is set |
| `OMI_APP_KEY` | `""` | 64-hex (32-byte) AES-256-GCM key; installer-generated, required once installed & for `worker` |
| `OMI_JWT_SECRET` / `OMI_HMAC_SECRET` | `""` | Installer-generated; empty `JWT` → `OMI_APP_KEY`, empty `HMAC` → `JWT` |
| `OMI_METRICS_TOKEN` | `""` | Bearer token for `/metrics` (empty = loopback-only) |
| `OMI_MAX_PIXELS` / `OMI_MEDIA_CONCURRENCY` | `100000000` / `0` | Max decoded pixels; SIMD threads (`0` = auto) |
| `OMI_LAKEHOUSE_PATH` | `/var/lib/lakehouse` | DuckLake Parquet directory |
| `OMI_TRUSTED_PROXIES` | `""` | Trusted proxy IPs/CIDRs (comma-separated) |
| `OMI_ALLOW_THEME_IMPORT` | `false` | Allow external theme import in admin UI |
| `OMI_REQUIRE_INSTALL_TOKEN`† | `false` | Also require token on direct loopback (remote/forwarded always require it; Compose/`install.sh` set `true`) |
| `OMI_INSTALL_TOKEN`† | `""` | Optional static install token override |
| `OMI_COOKIE_SECURE`† | auto | Force `Secure` on `omi_session` (`true`/`false`/`1`/`0`/`yes`/`no`) |
| `OMI_MEDIA_REQUIRED`† | `true` | Fail `/healthz` & `/readyz` on unhealthy media engine |
| `OMI_STORAGE_ALLOW_LOOPBACK_DNS`† | `false` | Allow storage DNS → loopback (testing only) |
| `OMI_SHUTDOWN_DRAIN_DELAY_MS`† | `3000` prod / `0` dev | Wait after marking `/readyz` draining on exit signal |
| `OMI_DB_IDLE_IN_TX_TIMEOUT_MS`† | `30000` | `idle_in_transaction_session_timeout` (ms) |
| `OMI_DB_STATEMENT_TIMEOUT_MS`† / `OMI_DB_POOL_WAIT_MS`† | `60000` / `5000` | `statement_timeout` / pool wait (ms) |
| `OMI_SLOW_QUERY_MS`† | `250` | Slow-query log threshold (ms) |
| `RUST_LOG`† | `info,omi_http=warn` | Async tracing filter |
| `OMI_EMBED_WEBDIST` | build-time | SPA dir to embed; fails closed if set and missing `index.html` |

Also: `OMI_PORT`†/`PORT`† (`healthcheck` default port), `OMI_VERSION` (build-time label), and `OMI_TEST_DATABASE_URL` / `OMI_TEST_DSN` / `TEST_DATABASE_URL` (test-only DSN; never `DATABASE_URL`).

## CLI

`oh-my-images <subcommand>` (`--help` for flags):

| Command | Purpose |
| :--- | :--- |
| `serve` / `api` / `worker` | All-in-one; stateless HTTP API; 4-queue worker + Cron |
| `migrate` | Forward-only `0001`–`0016` (`*ducklake*` runs only with `pg_duckdb` enabled) |
| `tiering` | `partitions` (monthly prep) and `run` (cold DuckLake archival) |
| `rehandle` / `clean-orphans` | Re-process (`--photo-id`/`--all`); purge orphans (`--older-than`, default `10m`) |
| `check-invariants` | 29 integrity invariants in one `REPEATABLE READ READ ONLY` transaction |
| `healthcheck` / `version` | `/healthz` HTTP probe; print version, OS, arch |
| `reset-password` / `install-token` | Reset password (`--username`/`--email`, `--password`); print install token |

## Building & Verification

**Prerequisites**: Rust `1.100.1` (`rust-toolchain.toml`), C compiler (`libwebp-sys`), Node `26` (`.node-version`), `pnpm 12.29.0`, Docker, Java 21 (TLC), Python 3 + `z3-solver`, `shellcheck` (required when `CI=true`), `ast-grep 0.51.4` (auto-fetched via `pnpm dlx` if absent).

```bash
make test-offline      # Offline Rust tests + web typecheck & unit tests
make test-fast         # DB-free Rust tests (loopback allowed) + web tests
make test-db-migrate   # Apply 0001-0016 to TEST DSN only (start PG19 via `make test-db-up`)
make test              # Full Rust tests against PG19 + web unit tests
make lint              # rustfmt, clippy (-D warnings), cargo-deny, cargo-machete, biome, knip, 14 ast-grep rules (17 test suites)
make check-deploy      # install.sh syntax, shellcheck, compose/systemd parity, dry-run
make tlc               # TLC across all 23 TLA+ specs
make tlc-non-vacuous   # Auto-discovered NotWitness* refutation across all 23 specs (24 witnesses)
make tlc-fault-toggles # Flip each boolean toggle to FALSE and assert TLC fails (nightly)
make mutants           # DB-free cargo-mutants suite across policy, security, SSRF & PAT logic (nightly)
make z3                # scripts/verify_z3.py (6 suites, 54 checks)
make check-invariants  # 29 invariants against TEST DSN
make e2e               # Mocked Playwright E2E (`make e2e-real` for live binary + PG19)
make android-test      # Android companion JVM unit tests (`make apk` builds debug + release APKs)
make perf-release      # Release-mode Rust benchmarks
make build             # Build web/dist + embedded bin/oh-my-images (`make clean` clears outputs)
make verify-all        # lint check-deploy test test-db-migrate check-invariants tlc tlc-non-vacuous z3 e2e build
```

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) additionally runs `pnpm audit --prod --audit-level=high`, Android JVM unit tests, `e2e-real`, and the `< 160 MB` `docker-budget` check.

## Automated Releases

[`.github/workflows/release.yml`](.github/workflows/release.yml) runs on `v*.*.*` tags (native runners, no QEMU) and gates on `ci.yml` (`needs: [ci]`):

- Push `vX.Y.Z`, or trigger **workflow_dispatch** for a non-publishing dry-run.
- Publishes deterministic `linux/amd64` and `linux/arm64` tarballs, `SHA256SUMS`, and `deploy/*`. Any tag containing `-` is marked `--prerelease` (does not move `latest`).
- Pushes native OCI images (`< 160 MB`, smoke-tested) to `ghcr.io/retvyn/oh-my-images`. After the first publish, set the GHCR package visibility to **Public**.

## License

**[MIT License](LICENSE)**.
