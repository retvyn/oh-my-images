<div align="center">

<img src="web/public/logo.png" width="76" height="76" alt="Oh-My-Images" />

# Oh-My-Images

**Rust 单一二进制自托管图床与云端相册平台**

[English](README.md) | **简体中文**

[![CI](https://github.com/retvyn/oh-my-images/actions/workflows/ci.yml/badge.svg)](https://github.com/retvyn/oh-my-images/actions/workflows/ci.yml)
[![Release](https://github.com/retvyn/oh-my-images/actions/workflows/release.yml/badge.svg)](https://github.com/retvyn/oh-my-images/actions/workflows/release.yml)
[![GitHub Release](https://img.shields.io/github/v/release/retvyn/oh-my-images?display_name=tag)](https://github.com/retvyn/oh-my-images/releases)
[![GHCR](https://img.shields.io/badge/ghcr.io-retvyn%2Foh--my--images-blue)](https://github.com/retvyn/oh-my-images/pkgs/container/oh-my-images)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

</div>

单一二进制 Rust 平台，基于 **PostgreSQL 19（`>= 18.0`，可选 `pg_duckdb` / DuckLake）**。内嵌 React 19 SPA（独立前台门户与 6 域 RBAC 管理后台及外观工作室）、进程内 SIMD 图像管线、10 种存储驱动、`/i/{key}` 动态缩放、TUS 1.0.0 断点续传、OpenAPI 3.1（`/openapi.json`）、AI Agent MCP（`/mcp`）与 Parquet 冷分层，零外部守护进程。TLS、数据库与存储驱动为纯 Rust；`omi-media` 链接 `libwebp-sys`（C）以支持 WebP 编码。

## 核心能力

- **图像管线与分发**：SHA-256 去重秒传、进程内 SIMD WebP/AVIF 转码与 EXIF/ICC 处理、`/i/{key}` 动态缩放与私有签名直链、ThumbHash 占位、4-Band MIH 感知哈希相似检索与黑名单封禁、主色调色板、RGB 直方图、OCR 搜图、回收站与原位替换。
- **上传、开放 API 与生态集成**：统一 `/api/v1/*` REST API 与 OpenAPI 3.1（`/openapi.json`）、TUS 1.0.0 断点续传（`/api/v1/uploads`）、AI Agent MCP 端点（`/mcp`）、ShareX / PicGo / uPic / Flameshot 一键配置生成、最小权限 API 令牌与 HMAC-SHA256 个人 Webhook。
- **独立门户、外观工作室与移动端**：浅色/深色双模公开前台、可视化外观工作室（积木式页面编排、WCAG 配色方案、模板库、版本回滚、站点素材库）、智能相册、加密分享与 Android 伴侣客户端（`android/`）。
- **安全、RBAC 与运营运维**：6 业务域细粒度管理角色 RBAC（`super_admin`、`content_moderator`、`commerce_manager`、`ops_manager` 及自定义角色）、可审计代登、TOTP 双因素认证与通行密钥（Passkeys/WebAuthn）、7 天冷静期自助注销、分卷 ZIP 导出、套餐/优惠券/兑换码/邀请裂变，以及 29 项数据库一致性不变量。

## 系统架构

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/architecture-zh-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/architecture-zh-light.svg" />
    <img alt="Oh-My-Images 运行时架构" src=".github/assets/architecture-zh-dark.svg" width="100%" />
  </picture>
</p>

| 路径 | 职责 |
| :--- | :--- |
| `bins/oh-my-images` | 统一 CLI（`serve`、`api`、`worker`、`migrate`、`tiering`、`check-invariants` 等） |
| `crates/omi-server` | 薄 Axum 0.8 路由（`/api/v1/*`、`/mcp`、`/openapi.json`）、鉴权/RBAC/限流/幂等中间件与内嵌 `web/dist` |
| `crates/omi-svc-media` | 上传、TUS 1.0.0、去重、相册、分享、`/i/{key}` 分发、账号安全（TOTP/通行密钥/Webhook）、Zip64 导出、孤儿回收 |
| `crates/omi-svc-admin` | 6 域 RBAC、外观工作室、订单/优惠券/兑换码、工单、分发运维、安装向导、BI 统计 |
| `crates/omi-media` | SIMD 图像管线（`libwebp-sys` C WebP；`aarch64` `ravif` NEON）、视觉分析（pHash/主色/直方图）、缓存、验证码、二维码 |
| `crates/omi-storage` | 10 种纯 Rust 存储驱动、SSRF 校验与 AES-256-GCM 凭据脱敏 |
| `crates/omi-drivers` | SSRF 安全适配器：`ai`、`scan`、`payment`、`oauth`、`mail`、`sms` |
| `crates/omi-net` | 共享 SSRF 安全 DNS/IP 校验与固定连接出站 HTTP 客户端 |
| `crates/omi-core` | `PgPool`、迁移 `0001`–`0016`（96 张 `public` 逻辑表 + 3 `ducklake_catalog` + `omi_meta.install_state`；运行时 `omi_meta.schema_migrations`）、29 项不变量、Worker、分层 |
| `web/` | React 19 + TypeScript + Vite + Tailwind CSS v4 SPA 与 Playwright E2E |
| `android/` | 原生 Android WebView 伴侣应用（`make android-test`、`make apk`） |
| `specs/` 与 `scripts/` | 23 份 TLA+ 规约（`specs/*.{tla,cfg}`，24 项非空真见证）+ Z3 验证（`scripts/verify_z3.py`：6 套件，54 项检查） |

## 快速部署

### 1. 一键脚本

`deploy/install.sh` 支持 **Docker Compose**（默认，含 PG19 + `pg_duckdb`）与 **Linux 二进制**（`systemd`，需 PG `>= 18.0`），默认均绑定 `127.0.0.1:8080`。

```bash
# Docker Compose（裸机追加 `-s -- --mode binary`；`--help` 查看 --bind/--port/--version/--dir）
curl -fsSL https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/install.sh | bash
# 运维：--dry-run | --upgrade | --status | --uninstall [--purge-data]
./deploy/install.sh --status
```

### 2. Docker Compose（手动）

拉取 GHCR 多架构镜像（`linux/amd64`、`linux/arm64`）与固定摘要 `pgduckdb/pgduckdb:19-v1.2.3`：

```bash
mkdir -p oh-my-images && cd oh-my-images
curl -fsSLO https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/docker-compose.yml
curl -fsSL https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/.env.example -o .env
sed -i.bak "s/replace-with-strong-random-password/$(openssl rand -hex 24)/" .env && rm -f .env.bak
chmod 600 .env && docker compose up -d
```

访问 `http://127.0.0.1:8080/install`（4 步 Web 安装向导）。用 `docker exec omi-app /usr/local/bin/oh-my-images install-token` 获取令牌，数据库填 `postgres` / `5432` / `oh_my_images` / `omi` / `POSTGRES_PASSWORD`。本地构建：复制 `deploy/.env.example` 为 `deploy/.env`，设置 `POSTGRES_PASSWORD`，执行 `make docker-up`。横向扩展可覆盖命令为 `["api"]` 或 `["worker"]`。

### 3. 预编译 Linux 二进制

从 [GitHub Releases](https://github.com/retvyn/oh-my-images/releases) 下载 `linux-amd64` 或 `linux-arm64`：

```bash
TAG="v0.0.1"; ARCH="amd64"
ARCHIVE="oh-my-images-${TAG}-linux-${ARCH}.tar.gz"
curl -fsSLO "https://github.com/retvyn/oh-my-images/releases/download/${TAG}/${ARCHIVE}"
curl -fsSLO "https://github.com/retvyn/oh-my-images/releases/download/${TAG}/SHA256SUMS"
grep " ${ARCHIVE}$" SHA256SUMS | sha256sum -c -
tar -xzf "${ARCHIVE}" && cd "oh-my-images-${TAG}-linux-${ARCH}"
./oh-my-images serve --addr 127.0.0.1:8080 --data-dir ./data --env-file ./data/.env
```

未安装 `pg_duckdb` 时自动以原生 PG 月度分区运行全部功能。`systemd` 模板：[`deploy/local/oh-my-images.service`](deploy/local/oh-my-images.service)。

## 反向代理

裸二进制与 `deploy/local/oh-my-images.service` 默认 `OMI_ADDR=:8080`（**`0.0.0.0:8080`**）；`deploy/docker-compose.yml`（`OMI_BIND_ADDR=127.0.0.1`）与 `deploy/install.sh` 默认绑定回环。前置反代请传 `--addr 127.0.0.1:8080` 并配置 `OMI_TRUSTED_PROXIES`（如 `127.0.0.1/32,::1/128` 或 Docker 网桥网段）。

```caddyfile
img.example.com { reverse_proxy 127.0.0.1:8080 { flush_interval -1 } }
```

```nginx
# 置于 server { listen 443 ssl http2; server_name img.example.com; } 内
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

## 探针、指标与幂等性

- `GET /livez`（`200` 存活）、`GET /healthz`（实时 DB + 媒体探针；已安装且降级时 `503`）、`GET /readyz`（2 秒缓存；排水或降级时 `503`）。
- `GET /metrics`（Prometheus）：设置 `OMI_METRICS_TOKEN` 时需 `Authorization: Bearer <token>`；留空仅限回环（远端 `403`）。
- `Idempotency-Key`（`1..=192` 可打印 ASCII）：`POST /api/v1/user/orders`、`POST /api/v1/user/orders/{trade_no}/pay`、`POST /api/v1/admin/users/{id}/capacity-grants`、`POST /api/v1/admin/orders/{id}/refund` **必填**；其余接口携带时也会做全局格式校验。

## 环境变量

`EnvConfig` 键以进程环境变量优先于 `OMI_ENV_FILE`。带 `†` 标记的变量**仅**读自 `std::env::var`，忽略 `OMI_ENV_FILE`（`systemd` 用 `EnvironmentFile=`）。Compose 默认值见 [`deploy/.env.example`](deploy/.env.example)；其余业务项在管理后台配置。

| 环境变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `APP_ENV` / `OMI_ADDR` | `production` / `:8080` | `production`\|`development`；`:port` 绑定 `0.0.0.0:port` |
| `OMI_DATA_DIR` / `OMI_ENV_FILE` | `./data` / `.env` | 数据目录；安装向导写入的 `.env` 路径 |
| `OMI_WEB_DIR` / `OMI_SITE_URL` | `""` | 外部 SPA 覆盖；公开源站 URL |
| `OMI_MEDIA_URL` / `OMI_MEDIA_ENFORCE_HOST` | `""` / 自动 | 独立媒体域名（须与 `OMI_SITE_URL` 异源）；启用时强制校验 `/i/*` 的 Host |
| `OMI_MAX_UPLOAD_BYTES` | `104857600` | 单文件全局上传硬上限（字节，最大 `268435456`） |
| `OMI_ALLOWED_LOCAL_ROOTS` / `OMI_ALLOW_FILENAME_NAMING_RULE` | `""` / `false` | 额外允许的本地存储根目录（逗号分隔）；是否允许 `{filename}` 命名规则 |
| `DATABASE_URL` | `""` | 完整 PG DSN（优先于 `PG_*`） |
| `PG_HOST` / `PG_PORT` / `PG_USER` / `PG_PASSWORD` / `PG_DATABASE` / `PG_SSLMODE` | `127.0.0.1` / `5432` / `omi` / `""` / `oh_my_images` / `disable` | 仅在 `DATABASE_URL` 为空且设置了 `PG_HOST` 或 `PG_DATABASE` 时生效 |
| `OMI_APP_KEY` | `""` | 64 位十六进制（32 字节）AES-256-GCM 密钥；安装向导生成，已安装与 `worker` 必填 |
| `OMI_JWT_SECRET` / `OMI_HMAC_SECRET` | `""` | 安装向导生成；留空 `JWT` → `OMI_APP_KEY`，`HMAC` → `JWT` |
| `OMI_METRICS_TOKEN` | `""` | `/metrics` Bearer Token（留空仅限回环） |
| `OMI_MAX_PIXELS` / `OMI_MEDIA_CONCURRENCY` | `100000000` / `0` | 最大解码像素；SIMD 并发（`0` = 自动） |
| `OMI_LAKEHOUSE_PATH` | `/var/lib/lakehouse` | DuckLake Parquet 目录 |
| `OMI_TRUSTED_PROXIES` | `""` | 可信反代 IP/CIDR（逗号分隔） |
| `OMI_ALLOW_THEME_IMPORT` | `false` | 允许后台导入外部主题包 |
| `OMI_REQUIRE_INSTALL_TOKEN`† | `false` | 直连回环也要求令牌（远端/反代始终要求；Compose/`install.sh` 设为 `true`） |
| `OMI_INSTALL_TOKEN`† | `""` | 可选静态安装令牌覆盖 |
| `OMI_COOKIE_SECURE`† | 自动 | 强制 `omi_session` 的 `Secure`（`true`/`false`/`1`/`0`/`yes`/`no`） |
| `OMI_MEDIA_REQUIRED`† | `true` | 媒体引擎异常时令 `/healthz` 与 `/readyz` 降级 |
| `OMI_STORAGE_ALLOW_LOOPBACK_DNS`† | `false` | 允许存储 DNS 解析至回环（仅测试） |
| `OMI_SHUTDOWN_DRAIN_DELAY_MS`† | 生产 `3000` / 开发 `0` | 退出信号将 `/readyz` 标为排水后的等待毫秒数 |
| `OMI_DB_IDLE_IN_TX_TIMEOUT_MS`† | `30000` | `idle_in_transaction_session_timeout`（ms） |
| `OMI_DB_STATEMENT_TIMEOUT_MS`† / `OMI_DB_POOL_WAIT_MS`† | `60000` / `5000` | `statement_timeout` / 连接池等待（ms） |
| `OMI_SLOW_QUERY_MS`† | `250` | 慢查询日志阈值（ms） |
| `RUST_LOG`† | `info,omi_http=warn` | 异步 tracing 过滤 |
| `OMI_EMBED_WEBDIST` | 构建期 | 内嵌 SPA 目录；显式设置且缺 `index.html` 时快速失败 |

另：`OMI_PORT`†/`PORT`†（`healthcheck` 默认端口）、`OMI_VERSION`（构建期版本）及 `OMI_TEST_DATABASE_URL` / `OMI_TEST_DSN` / `TEST_DATABASE_URL`（仅测试库，绝不触碰 `DATABASE_URL`）。

## CLI

`oh-my-images <subcommand>`（`--help` 查看参数）：

| 命令 | 说明 |
| :--- | :--- |
| `serve` / `api` / `worker` | 一体化；无状态 HTTP API；4 队列 Worker + Cron |
| `migrate` | 前向 `0001`–`0016`（`*ducklake*` 仅在启用 `pg_duckdb` 时执行） |
| `tiering` | `partitions`（预建月度分区）与 `run`（冷层 DuckLake 归档） |
| `rehandle` / `clean-orphans` | 重处理（`--photo-id`/`--all`）；清理孤儿（`--older-than`，默认 `10m`） |
| `check-invariants` | 单事务 `REPEATABLE READ READ ONLY` 校验 29 项不变量 |
| `healthcheck` / `version` | `/healthz` 探针；输出版本、OS、架构 |
| `reset-password` / `install-token` | 重置密码（`--username`/`--email`、`--password`）；打印安装令牌 |

## 源码构建与验证

**前置**：Rust `1.100.1`（`rust-toolchain.toml`）、C 编译器（`libwebp-sys`）、Node `26`（`.node-version`）、`pnpm 12.29.0`、Docker、Java 21（TLC）、Python 3 + `z3-solver`、`shellcheck`（`CI=true` 必需）、`ast-grep 0.51.4`（缺失时 `pnpm dlx` 自动拉取）。

```bash
make test-offline      # 离线 Rust 测试 + 前端类型检查与单测
make test-fast         # 无 DB Rust 测试（允许回环）+ 前端单测
make test-db-migrate   # 仅对测试 DSN 应用 0001-0016（`make test-db-up` 启动 PG19）
make test              # 基于 PG19 全量 Rust 测试 + 前端单测
make lint              # rustfmt、clippy (-D warnings)、cargo-deny、cargo-machete、biome、knip、14 条 ast-grep 规则（17 组自测）
make check-deploy      # install.sh 语法、shellcheck、compose/systemd 一致性与干跑
make tlc               # 全部 23 份 TLA+ 规约模型检查
make tlc-non-vacuous   # 自动发现并验证全部 23 份 NotWitness* 非空真见证（24 项见证）
make tlc-fault-toggles # 逐个翻转布尔故障开关为 FALSE 并断言 TLC 失败（夜间）
make mutants           # 策略、安全原语、SSRF 与 PAT 无库变异测试（夜间）
make z3                # scripts/verify_z3.py（6 套件，54 项检查）
make check-invariants  # 对测试 DSN 校验 29 项不变量
make e2e               # Mock Playwright E2E（`make e2e-real` 为真实二进制 + PG19）
make android-test      # Android 伴侣 JVM 单测（`make apk` 构建 debug 与 release APK）
make perf-release      # Release 模式 Rust 基准测试
make build             # 构建 web/dist + 内嵌 bin/oh-my-images（`make clean` 清理产物）
make verify-all        # lint check-deploy test test-db-migrate check-invariants tlc tlc-non-vacuous z3 e2e build
```

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) 额外执行 `pnpm audit --prod --audit-level=high`、Android JVM 单测、`e2e-real` 与 `< 160 MB` `docker-budget` 检查。

## 自动发布

[`.github/workflows/release.yml`](.github/workflows/release.yml) 监听 `v*.*.*` 标签（原生 Runner，无 QEMU）并以 `ci.yml` 为前置门禁（`needs: [ci]`）：

- 推送 `vX.Y.Z`，或手动运行 **workflow_dispatch** 干跑验证（不发布）。
- 发布确定性 `linux/amd64` / `linux/arm64` 归档、`SHA256SUMS` 与 `deploy/*`。任何含 `-` 的标签均标为 `--prerelease`（不推进 `latest`）。
- 推送原生 OCI 镜像（`< 160 MB`，含冒烟测试）至 `ghcr.io/retvyn/oh-my-images`。首次发布后请在 GitHub Packages 将可见性设为 **Public**。

## 开源协议

**[MIT License](LICENSE)**。
