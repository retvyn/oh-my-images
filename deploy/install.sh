#!/usr/bin/env bash
# Oh-My-Images one-click installer & lifecycle manager
# Repository: https://github.com/retvyn/oh-my-images
# License: MIT
#
# Supports:
#   - Docker Compose mode (default): pulls ghcr.io/retvyn/oh-my-images + pgduckdb/pgduckdb:19-v1.2.3
#   - Bare-metal binary mode: downloads SHA-256 verified single binary for Linux (amd64/arm64)
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/install.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/retvyn/oh-my-images/main/deploy/install.sh | bash -s -- --mode binary

set -euo pipefail

DEFAULT_REPO="retvyn/oh-my-images"
DEFAULT_MODE="docker"
DEFAULT_BIND="127.0.0.1"
DEFAULT_PORT="8080"
DEFAULT_VERSION="latest"
PG_IMAGE="pgduckdb/pgduckdb:19-v1.2.3@sha256:81a55c74376c6f855fa9d34c1603e374911cc8458956e85dc6ad3052a1214ecc"

MODE="$DEFAULT_MODE"
REPO="$DEFAULT_REPO"
BIND="$DEFAULT_BIND"
PORT="$DEFAULT_PORT"
VERSION="$DEFAULT_VERSION"
INSTALL_DIR=""
ACTION="install"
PURGE_DATA="false"
DRY_RUN="false"

BIND_EXPLICIT="false"
PORT_EXPLICIT="false"
VERSION_EXPLICIT="false"

TMP_DIR=""
COMPOSE_BIN=""

cleanup() {
    if [ -n "${TMP_DIR:-}" ] && [ -d "$TMP_DIR" ]; then
        rm -rf "$TMP_DIR"
    fi
}
trap cleanup EXIT

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
    C_BOLD='\033[1m'
    C_GREEN='\033[0;32m'
    C_YELLOW='\033[0;33m'
    C_RED='\033[0;31m'
    C_BLUE='\033[0;34m'
    C_RESET='\033[0m'
else
    C_BOLD=''
    C_GREEN=''
    C_YELLOW=''
    C_RED=''
    C_BLUE=''
    C_RESET=''
fi

info()  { printf '%b[info]%b  %s\n' "$C_BLUE" "$C_RESET" "$*"; }
ok()    { printf '%b[ok]%b    %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn()  { printf '%b[warn]%b  %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
err()   { printf '%b[error]%b %s\n' "$C_RED" "$C_RESET" "$*" >&2; }
die()   { err "$*"; exit 1; }
step()  { printf '\n%b==> %s%b\n' "$C_BOLD" "$*" "$C_RESET"; }

usage() {
    cat <<'EOF'
Oh-My-Images Installer

Usage:
  install.sh [OPTIONS]

Options:
  --mode <docker|binary>   Deployment mode (default: docker)
  --dir <path>             Installation directory (default: /opt/oh-my-images as root, ~/oh-my-images otherwise)
  --bind <addr>            Host listen address (default: 127.0.0.1)
  --port <port>            Host listen port (default: 8080)
  --version <tag|latest>   Release tag to install, e.g. v0.0.1 (default: latest)
  --repo <owner/name>      GitHub repository slug (default: retvyn/oh-my-images)
  --upgrade                Upgrade an existing installation in place while preserving data and .env
  --status                 Show current service/container health and version
  --uninstall              Stop and remove containers/service and binary (preserves data by default)
  --purge-data             Used with --uninstall to also delete Docker volumes or local data directory
  --dry-run                Print planned operations without modifying the system
  -h, --help               Show this help message

Examples:
  # Default Docker Compose stack (PostgreSQL 19 + pg_duckdb + Oh-My-Images)
  ./install.sh

  # Expose on all interfaces at port 8080 with a pinned version
  ./install.sh --mode docker --bind 0.0.0.0 --port 8080 --version v0.0.1

  # Bare-metal single binary (Linux systemd)
  ./install.sh --mode binary --dir /opt/oh-my-images

  # Upgrade existing deployment
  ./install.sh --upgrade

  # Uninstall while keeping database and uploaded files
  ./install.sh --uninstall
EOF
}

parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --mode)
                [ "$#" -ge 2 ] || die "--mode requires a value (docker or binary)"
                MODE="$2"
                shift 2
                ;;
            --mode=*)
                MODE="${1#*=}"
                shift
                ;;
            --dir)
                [ "$#" -ge 2 ] || die "--dir requires a path"
                INSTALL_DIR="$2"
                shift 2
                ;;
            --dir=*)
                INSTALL_DIR="${1#*=}"
                shift
                ;;
            --bind)
                [ "$#" -ge 2 ] || die "--bind requires an address"
                BIND="$2"
                BIND_EXPLICIT="true"
                shift 2
                ;;
            --bind=*)
                BIND="${1#*=}"
                BIND_EXPLICIT="true"
                shift
                ;;
            --port)
                [ "$#" -ge 2 ] || die "--port requires a port number"
                PORT="$2"
                PORT_EXPLICIT="true"
                shift 2
                ;;
            --port=*)
                PORT="${1#*=}"
                PORT_EXPLICIT="true"
                shift
                ;;
            --version)
                [ "$#" -ge 2 ] || die "--version requires a tag or 'latest'"
                VERSION="$2"
                VERSION_EXPLICIT="true"
                shift 2
                ;;
            --version=*)
                VERSION="${1#*=}"
                VERSION_EXPLICIT="true"
                shift
                ;;
            --repo)
                [ "$#" -ge 2 ] || die "--repo requires owner/name"
                REPO="$2"
                shift 2
                ;;
            --repo=*)
                REPO="${1#*=}"
                shift
                ;;
            --upgrade)
                ACTION="upgrade"
                shift
                ;;
            --status)
                ACTION="status"
                shift
                ;;
            --uninstall)
                ACTION="uninstall"
                shift
                ;;
            --purge-data)
                PURGE_DATA="true"
                shift
                ;;
            --dry-run)
                DRY_RUN="true"
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                die "Unknown argument: $1 (run with --help for usage)"
                ;;
        esac
    done
}

validate_args() {
    case "$MODE" in
        docker|binary) ;;
        *) die "Invalid --mode '$MODE': expected 'docker' or 'binary'" ;;
    esac

    case "$PORT" in
        ''|*[!0-9]*) die "Invalid --port '$PORT': expected integer in 1..65535" ;;
    esac
    if [ "$PORT" -lt 1 ] || [ "$PORT" -gt 65535 ]; then
        die "Invalid --port '$PORT': expected integer in 1..65535"
    fi

    if [[ ! "$REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
        die "Invalid --repo '$REPO': expected 'owner/name'"
    fi

    if [[ ! "$VERSION" =~ ^[A-Za-z0-9._+-]+$ ]]; then
        die "Invalid --version '$VERSION'"
    fi

    if [ "$PURGE_DATA" = "true" ] && [ "$ACTION" != "uninstall" ]; then
        die "--purge-data can only be used together with --uninstall"
    fi

    if [ -z "$INSTALL_DIR" ]; then
        if [ "$(id -u)" -eq 0 ]; then
            INSTALL_DIR="/opt/oh-my-images"
        else
            INSTALL_DIR="${HOME}/oh-my-images"
        fi
    fi
}

lowercase() {
    printf '%s' "$1" | tr '[:upper:]' '[:lower:]'
}

display_host() {
    case "$1" in
        0.0.0.0|'') printf '127.0.0.1' ;;
        ::|\[::\]) printf '[::1]' ;;
        \[*\]) printf '%s' "$1" ;;
        *:*) printf '[%s]' "$1" ;;
        *) printf '%s' "$1" ;;
    esac
}

format_host_port() {
    local host="$1"
    local port="$2"
    case "$host" in
        '') printf ':%s' "$port" ;;
        \[*\]) printf '%s:%s' "$host" "$port" ;;
        *:*) printf '[%s]:%s' "$host" "$port" ;;
        *) printf '%s:%s' "$host" "$port" ;;
    esac
}

parse_addr_host_port() {
    local addr="$1"
    local fallback_host="$2"
    local fallback_port="$3"
    PARSED_HOST="$fallback_host"
    PARSED_PORT="$fallback_port"
    case "$addr" in
        \[*\]:*)
            PARSED_HOST="${addr%%]:*}]"
            PARSED_PORT="${addr##*]:}"
            ;;
        :*)
            PARSED_HOST="0.0.0.0"
            PARSED_PORT="${addr#:}"
            ;;
        *:*)
            PARSED_HOST="${addr%:*}"
            PARSED_PORT="${addr##*:}"
            ;;
    esac
}

require_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "Required command '$1' not found in PATH"
}

generate_random_hex() {
    if command -v openssl >/dev/null 2>&1; then
        openssl rand -hex 24
    elif [ -r /dev/urandom ] && command -v od >/dev/null 2>&1; then
        od -An -tx1 -N24 /dev/urandom | tr -d ' \n\r\t'
    elif command -v python3 >/dev/null 2>&1; then
        python3 -c 'import secrets; print(secrets.token_hex(24))'
    else
        die "Unable to generate random secret (need openssl, /dev/urandom+od, or python3)"
    fi
}

sha256_file() {
    local file="$1"
    require_cmd sha256sum
    sha256sum "$file" | awk '{print $1}' | tr '[:upper:]' '[:lower:]'
}

read_env_val() {
    local file="$1"
    local key="$2"
    local default_val="${3:-}"
    if [ ! -f "$file" ]; then
        printf '%s' "$default_val"
        return 0
    fi
    local val
    val="$(awk -F= -v k="$key" '
        $0 ~ /^[[:space:]]*#/ { next }
        $1 == k {
            sub(/^[^=]*=/, "", $0)
            gsub(/^[[:space:]]+|[[:space:]]+$/, "", $0)
            gsub(/^["'\'']|["'\'']$/, "", $0)
            v = $0
        }
        END { print v }
    ' "$file")"
    if [ -n "$val" ]; then
        printf '%s' "$val"
    else
        printf '%s' "$default_val"
    fi
}

upsert_env_val() {
    local file="$1"
    local key="$2"
    local val="$3"
    local tmp="${file}.tmp.$$"
    if [ -f "$file" ] && grep -Eq "^${key}=" "$file"; then
        awk -v k="$key" -v v="$val" '
            BEGIN { replaced = 0 }
            $0 ~ ("^" k "=") && !replaced { print k "=" v; replaced = 1; next }
            { print }
        ' "$file" > "$tmp"
    else
        if [ -f "$file" ]; then
            cat "$file" > "$tmp"
        else
            : > "$tmp"
        fi
        printf '%s=%s\n' "$key" "$val" >> "$tmp"
    fi
    chmod 600 "$tmp"
    mv "$tmp" "$file"
}

detect_compose() {
    if command -v docker >/dev/null 2>&1 && docker compose version >/dev/null 2>&1; then
        COMPOSE_BIN="docker compose"
        return 0
    fi
    if command -v docker-compose >/dev/null 2>&1; then
        COMPOSE_BIN="docker-compose"
        return 0
    fi
    return 1
}

run_compose() {
    local compose_file="${INSTALL_DIR}/docker-compose.yml"
    local env_file="${INSTALL_DIR}/.env"
    if [ "$COMPOSE_BIN" = "docker compose" ]; then
        docker compose --project-directory "$INSTALL_DIR" -f "$compose_file" --env-file "$env_file" "$@"
    else
        (cd "$INSTALL_DIR" && docker-compose -f "$compose_file" "$@")
    fi
}

docker_image_ref() {
    local repo_lc
    repo_lc="$(lowercase "$REPO")"
    if [ "$VERSION" = "latest" ]; then
        printf 'ghcr.io/%s:latest' "$repo_lc"
    else
        printf 'ghcr.io/%s:%s' "$repo_lc" "$VERSION"
    fi
}

write_docker_compose_file() {
    local target="$1"
    local default_img
    default_img="ghcr.io/$(lowercase "$REPO"):latest"
    cat > "$target" <<EOF
name: oh-my-images

services:
  postgres:
    image: ${PG_IMAGE}
    container_name: omi-postgres
    user: "0:0"
    shm_size: 256mb
    environment:
      POSTGRES_DB: \${POSTGRES_DB:-oh_my_images}
      POSTGRES_USER: \${POSTGRES_USER:-omi}
      POSTGRES_PASSWORD: \${POSTGRES_PASSWORD:?Set POSTGRES_PASSWORD in .env}
    entrypoint:
      - /bin/sh
      - -c
      - "mkdir -p /var/lib/lakehouse && chown -R postgres:postgres /var/lib/lakehouse && exec docker-entrypoint.sh postgres"
    volumes:
      - pgdata:/var/lib/postgresql
      - omi_lakehouse:/var/lib/lakehouse
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U \${POSTGRES_USER:-omi} -d \${POSTGRES_DB:-oh_my_images}"]
      interval: 5s
      timeout: 5s
      retries: 10
    restart: unless-stopped

  app:
    image: \${OMI_IMAGE:-${default_img}}
    container_name: omi-app
    init: true
    depends_on:
      postgres:
        condition: service_healthy
    ports:
      - "\${OMI_BIND_ADDR:-127.0.0.1}:\${OMI_PORT:-8080}:8080"
    environment:
      APP_ENV: "\${APP_ENV:-production}"
      OMI_ADDR: ":8080"
      OMI_DATA_DIR: "/app/data"
      OMI_ENV_FILE: "/app/data/.env"
      OMI_SITE_URL: "\${OMI_SITE_URL:-}"
      OMI_TRUSTED_PROXIES: "\${OMI_TRUSTED_PROXIES:-}"
      OMI_MAX_PIXELS: "\${OMI_MAX_PIXELS:-100000000}"
      OMI_MEDIA_CONCURRENCY: "\${OMI_MEDIA_CONCURRENCY:-0}"
      OMI_LAKEHOUSE_PATH: "/var/lib/lakehouse"
      OMI_ALLOW_THEME_IMPORT: "\${OMI_ALLOW_THEME_IMPORT:-false}"
      OMI_REQUIRE_INSTALL_TOKEN: "\${OMI_REQUIRE_INSTALL_TOKEN:-true}"
      OMI_METRICS_TOKEN: "\${OMI_METRICS_TOKEN:-}"
      OMI_DB_IDLE_IN_TX_TIMEOUT_MS: "\${OMI_DB_IDLE_IN_TX_TIMEOUT_MS:-30000}"
    volumes:
      - omi_data:/app/data
    healthcheck:
      test: ["CMD", "/usr/local/bin/oh-my-images", "healthcheck"]
      interval: 15s
      timeout: 5s
      retries: 5
      start_period: 15s
    restart: unless-stopped

volumes:
  pgdata:
  omi_lakehouse:
  omi_data:
EOF
}

docker_install_or_upgrade() {
    local image_ref
    image_ref="$(docker_image_ref)"
    local compose_file="${INSTALL_DIR}/docker-compose.yml"
    local env_file="${INSTALL_DIR}/.env"

    if [ "$DRY_RUN" = "true" ]; then
        step "[dry-run] Docker Compose ${ACTION}"
        info "Install dir:   ${INSTALL_DIR}"
        info "App image:     ${image_ref}"
        info "Postgres:      ${PG_IMAGE}"
        info "Listen addr:   ${BIND}:${PORT}"
        info "Would write:   ${compose_file}"
        if [ -f "$env_file" ]; then
            info "Would keep:    ${env_file} (preserving existing POSTGRES_PASSWORD)"
        else
            info "Would create:  ${env_file} (chmod 600, auto-generated 48-hex POSTGRES_PASSWORD)"
        fi
        info "Would run:     docker compose pull && docker compose up -d"
        info "Would verify:  docker exec omi-app /usr/local/bin/oh-my-images healthcheck"
        return 0
    fi

    require_cmd docker
    detect_compose || die "Docker Compose plugin ('docker compose') or 'docker-compose' is required"
    docker info >/dev/null 2>&1 || die "Docker daemon is not running or current user lacks permission"

    step "Preparing Docker Compose deployment in ${INSTALL_DIR}"
    mkdir -p "$INSTALL_DIR"

    if [ -f "$compose_file" ] && [ "$ACTION" = "upgrade" ]; then
        cp "$compose_file" "${compose_file}.bak"
        info "Backed up existing docker-compose.yml to ${compose_file}.bak"
    fi
    write_docker_compose_file "$compose_file"
    ok "Wrote ${compose_file}"

    local fresh_env="false"
    local pg_pass=""
    if [ ! -f "$env_file" ]; then
        fresh_env="true"
        pg_pass="$(generate_random_hex)"
        umask 077
        cat > "$env_file" <<EOF
# Managed by Oh-My-Images installer — keep permissions 0600
OMI_IMAGE=${image_ref}
POSTGRES_DB=oh_my_images
POSTGRES_USER=omi
POSTGRES_PASSWORD=${pg_pass}
OMI_BIND_ADDR=${BIND}
OMI_PORT=${PORT}
OMI_SITE_URL=
OMI_TRUSTED_PROXIES=
OMI_MAX_PIXELS=100000000
OMI_MEDIA_CONCURRENCY=0
OMI_ALLOW_THEME_IMPORT=false
OMI_REQUIRE_INSTALL_TOKEN=true
EOF
        chmod 600 "$env_file"
        ok "Created ${env_file} (chmod 600) with generated PostgreSQL password"
    else
        info "Preserving existing ${env_file}"
        if [ "$VERSION_EXPLICIT" = "true" ]; then
            upsert_env_val "$env_file" "OMI_IMAGE" "$image_ref"
        fi
        if [ "$BIND_EXPLICIT" = "true" ]; then
            upsert_env_val "$env_file" "OMI_BIND_ADDR" "$BIND"
        fi
        if [ "$PORT_EXPLICIT" = "true" ]; then
            upsert_env_val "$env_file" "OMI_PORT" "$PORT"
        fi
    fi

    local effective_bind
    local effective_port
    local effective_db
    local effective_user
    effective_bind="$(read_env_val "$env_file" "OMI_BIND_ADDR" "$BIND")"
    effective_port="$(read_env_val "$env_file" "OMI_PORT" "$PORT")"
    effective_db="$(read_env_val "$env_file" "POSTGRES_DB" "oh_my_images")"
    effective_user="$(read_env_val "$env_file" "POSTGRES_USER" "omi")"

    step "Pulling container images and starting stack"
    run_compose pull
    run_compose up -d

    step "Waiting for Oh-My-Images healthcheck"
    local ready="false"
    local i=0
    while [ "$i" -lt 30 ]; do
        if docker exec omi-app /usr/local/bin/oh-my-images healthcheck >/dev/null 2>&1; then
            ready="true"
            break
        fi
        sleep 2
        i=$((i + 1))
    done
    if [ "$ready" != "true" ]; then
        warn "Container did not pass healthcheck within 60s; check logs with:"
        warn "  docker logs omi-app"
        exit 1
    fi
    ok "Oh-My-Images is healthy"

    local host_url
    host_url="http://$(display_host "$effective_bind"):${effective_port}"

    step "Deployment ready"
    printf '  Web UI / Installer : %s/install\n' "$host_url"
    printf '  Compose directory  : %s\n' "$INSTALL_DIR"
    printf '  App version        : %s\n' "$(docker exec omi-app /usr/local/bin/oh-my-images version 2>/dev/null || printf 'unknown')"

    if [ "$ACTION" = "install" ]; then
        printf '\n  Database settings for Web Installer Step 2:\n'
        printf '    Host     : postgres\n'
        printf '    Port     : 5432\n'
        printf '    User     : %s\n' "$effective_user"
        printf '    Database : %s\n' "$effective_db"
        if [ "$fresh_env" = "true" ]; then
            printf '    Password : %s\n' "$pg_pass"
        else
            printf '    Password : (see POSTGRES_PASSWORD in %s)\n' "$env_file"
        fi
        printf '\n  One-time Install Token:\n'
        local token_out=""
        if token_out="$(docker exec omi-app /usr/local/bin/oh-my-images install-token 2>/dev/null)"; then
            printf '    %s\n' "$token_out"
        else
            printf '    Run: docker exec omi-app /usr/local/bin/oh-my-images install-token\n'
        fi
    fi
}

docker_status() {
    require_cmd docker
    detect_compose || die "Docker Compose is not installed"
    local compose_file="${INSTALL_DIR}/docker-compose.yml"
    [ -f "$compose_file" ] || die "No docker-compose.yml found in ${INSTALL_DIR}"
    step "Docker Compose status (${INSTALL_DIR})"
    run_compose ps
    if grep -qx 'omi-app' < <(docker ps --format '{{.Names}}'); then
        info "Version: $(docker exec omi-app /usr/local/bin/oh-my-images version 2>/dev/null || printf 'unavailable')"
        if docker exec omi-app /usr/local/bin/oh-my-images healthcheck >/dev/null 2>&1; then
            ok "Healthcheck: healthy"
        else
            warn "Healthcheck: unhealthy"
            exit 1
        fi
    else
        warn "omi-app container is not running"
        exit 1
    fi
}

docker_uninstall() {
    local compose_file="${INSTALL_DIR}/docker-compose.yml"
    if [ "$DRY_RUN" = "true" ]; then
        step "[dry-run] Docker Compose uninstall"
        if [ "$PURGE_DATA" = "true" ]; then
            info "Would run: docker compose down -v --remove-orphans"
            info "Would remove: ${compose_file} and ${INSTALL_DIR}/.env"
        else
            info "Would run: docker compose down --remove-orphans (volumes preserved)"
        fi
        return 0
    fi

    require_cmd docker
    detect_compose || die "Docker Compose is not installed"
    [ -f "$compose_file" ] || die "No docker-compose.yml found in ${INSTALL_DIR}"

    step "Stopping and removing Oh-My-Images containers"
    if [ "$PURGE_DATA" = "true" ]; then
        run_compose down -v --remove-orphans
        rm -f "$compose_file" "${compose_file}.bak" "${INSTALL_DIR}/.env"
        ok "Containers, volumes, and configuration removed"
    else
        run_compose down --remove-orphans
        ok "Containers removed (Docker volumes pgdata, omi_lakehouse, omi_data and .env preserved)"
        info "Re-run with '--uninstall --purge-data' to permanently delete volumes and .env"
    fi
}

detect_platform() {
    local os_raw
    local arch_raw
    os_raw="$(uname -s)"
    arch_raw="$(uname -m)"

    case "$os_raw" in
        Linux) DETECTED_OS="linux" ;;
        *) die "Unsupported operating system: ${os_raw} (only Linux amd64/arm64 is supported)" ;;
    esac

    case "$arch_raw" in
        x86_64|amd64)  DETECTED_ARCH="amd64" ;;
        aarch64|arm64) DETECTED_ARCH="arm64" ;;
        *) die "Unsupported CPU architecture: ${arch_raw} (supported: amd64, arm64)" ;;
    esac
}

resolve_release_tag() {
    if [ "$VERSION" != "latest" ]; then
        case "$VERSION" in
            v*) printf '%s' "$VERSION" ;;
            *)  printf 'v%s' "$VERSION" ;;
        esac
        return 0
    fi

    local api_url="https://api.github.com/repos/${REPO}/releases/latest"
    local resp
    if ! resp="$(curl -fsSL -H 'Accept: application/vnd.github+json' "$api_url" 2>/dev/null)"; then
        if [ "$DRY_RUN" = "true" ]; then
            printf '<latest-release-tag>'
            return 0
        fi
        die "Failed to resolve latest release tag from ${api_url} (specify --version vX.Y.Z explicitly)"
    fi

    local tag
    tag="$(printf '%s\n' "$resp" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    if [ -z "$tag" ]; then
        if [ "$DRY_RUN" = "true" ]; then
            printf '<latest-release-tag>'
            return 0
        fi
        die "Could not parse tag_name from ${api_url}"
    fi
    printf '%s' "$tag"
}

run_as_root_if_needed() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        die "Root privileges or sudo required for: $*"
    fi
}

setup_linux_systemd() {
    local bin_path="$1"
    local data_dir="$2"
    local env_file="$3"
    local listen_addr="$4"

    if ! command -v systemctl >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then
        warn "systemd is not active on this host; skipping service installation"
        info "Start manually with:"
        info "  ${bin_path} serve --addr ${listen_addr} --data-dir ${data_dir} --env-file ${env_file}"
        return 0
    fi

    local svc_user
    local svc_group
    if [ "$(id -u)" -eq 0 ]; then
        if ! id -u omi >/dev/null 2>&1; then
            useradd --system --home-dir "$INSTALL_DIR" --shell /usr/sbin/nologin omi 2>/dev/null || true
        fi
        if id -u omi >/dev/null 2>&1; then
            svc_user="omi"
            svc_group="$(id -gn omi)"
            chown -R "${svc_user}:${svc_group}" "$INSTALL_DIR"
        else
            svc_user="root"
            svc_group="root"
        fi
    else
        svc_user="$(id -un)"
        svc_group="$(id -gn)"
    fi

    local unit_tmp="${TMP_DIR}/oh-my-images.service"
    cat > "$unit_tmp" <<EOF
[Unit]
Description=Oh-My-Images Cloud-Native Image Hosting & Album SaaS
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
Type=simple
User=${svc_user}
Group=${svc_group}
WorkingDirectory=${INSTALL_DIR}
Environment=OMI_ENV_FILE=${env_file}
EnvironmentFile=-${INSTALL_DIR}/.env
EnvironmentFile=-${env_file}
ExecStart=${bin_path} serve --addr ${listen_addr} --data-dir ${data_dir} --env-file ${env_file}
Restart=on-failure
RestartSec=3
LimitNOFILE=65536
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ReadWritePaths=${data_dir}

[Install]
WantedBy=multi-user.target
EOF

    step "Installing and starting systemd unit oh-my-images.service"
    run_as_root_if_needed install -m 0644 "$unit_tmp" /etc/systemd/system/oh-my-images.service
    run_as_root_if_needed systemctl daemon-reload
    run_as_root_if_needed systemctl enable oh-my-images.service
    run_as_root_if_needed systemctl restart oh-my-images.service
    ok "systemd service oh-my-images.service is active"
}

binary_install_or_upgrade() {
    detect_platform
    require_cmd curl
    require_cmd tar

    local tag
    tag="$(resolve_release_tag)"
    local archive="oh-my-images-${tag}-${DETECTED_OS}-${DETECTED_ARCH}.tar.gz"
    local base_url="https://github.com/${REPO}/releases/download/${tag}"
    local bin_dir="${INSTALL_DIR}/bin"
    local bin_path="${bin_dir}/oh-my-images"
    local data_dir="${INSTALL_DIR}/data"
    local env_file="${data_dir}/.env"
    local listen_addr
    listen_addr="$(format_host_port "$BIND" "$PORT")"

    if [ "$DRY_RUN" = "true" ]; then
        step "[dry-run] Binary ${ACTION} (${DETECTED_OS}/${DETECTED_ARCH})"
        info "Release tag:   ${tag}"
        info "Archive URL:   ${base_url}/${archive}"
        info "Checksums URL: ${base_url}/SHA256SUMS"
        info "Binary path:   ${bin_path}"
        info "Data dir:      ${data_dir}"
        info "Listen addr:   ${listen_addr}"
        info "Service unit:  /etc/systemd/system/oh-my-images.service"
        return 0
    fi

    TMP_DIR="$(mktemp -d)"

    step "Downloading ${archive} and SHA256SUMS"
    curl -fsSL -o "${TMP_DIR}/${archive}" "${base_url}/${archive}" \
        || die "Failed to download ${base_url}/${archive}"
    curl -fsSL -o "${TMP_DIR}/SHA256SUMS" "${base_url}/SHA256SUMS" \
        || die "Failed to download ${base_url}/SHA256SUMS"

    step "Verifying SHA-256 checksum"
    local expected_hash
    expected_hash="$(awk -v f="$archive" '$2 == f || $2 == ("*" f) { print tolower($1); exit }' "${TMP_DIR}/SHA256SUMS")"
    [ -n "$expected_hash" ] || die "Archive '${archive}' not found in SHA256SUMS"
    local actual_hash
    actual_hash="$(sha256_file "${TMP_DIR}/${archive}")"
    if [ "$actual_hash" != "$expected_hash" ]; then
        die "SHA-256 mismatch for ${archive}: expected ${expected_hash}, got ${actual_hash}"
    fi
    ok "SHA-256 verified (${actual_hash})"

    step "Installing binary to ${bin_path}"
    tar -xzf "${TMP_DIR}/${archive}" -C "$TMP_DIR"
    local extracted_bin=""
    if [ -f "${TMP_DIR}/oh-my-images" ]; then
        extracted_bin="${TMP_DIR}/oh-my-images"
    else
        extracted_bin="$(find "$TMP_DIR" -maxdepth 3 -type f -name 'oh-my-images' | head -n 1)"
    fi
    [ -n "$extracted_bin" ] && [ -f "$extracted_bin" ] || die "Could not locate oh-my-images binary in archive"

    mkdir -p "$bin_dir" "$data_dir"
    chmod 750 "$data_dir"
    install -m 0755 "$extracted_bin" "${bin_path}.new"
    mv "${bin_path}.new" "$bin_path"
    ok "Installed $("$bin_path" version 2>/dev/null || printf '%s' "$bin_path")"

    local effective_bind="$BIND"
    local effective_port="$PORT"
    if [ ! -f "$env_file" ]; then
        umask 077
        cat > "$env_file" <<EOF
# Managed by Oh-My-Images installer — keep permissions 0600
APP_ENV=production
OMI_ADDR=${listen_addr}
OMI_DATA_DIR=${data_dir}
OMI_ENV_FILE=${env_file}
OMI_REQUIRE_INSTALL_TOKEN=true
EOF
        chmod 600 "$env_file"
        ok "Created ${env_file} (chmod 600)"
    else
        info "Preserving existing ${env_file}"
        local existing_addr
        existing_addr="$(read_env_val "$env_file" "OMI_ADDR" "$listen_addr")"
        parse_addr_host_port "$existing_addr" "$BIND" "$PORT"
        if [ "$BIND_EXPLICIT" != "true" ]; then
            effective_bind="$PARSED_HOST"
        fi
        if [ "$PORT_EXPLICIT" != "true" ]; then
            effective_port="$PARSED_PORT"
        fi
        listen_addr="$(format_host_port "$effective_bind" "$effective_port")"
        if [ "$BIND_EXPLICIT" = "true" ] || [ "$PORT_EXPLICIT" = "true" ]; then
            upsert_env_val "$env_file" "OMI_ADDR" "$listen_addr"
        fi
    fi

    setup_linux_systemd "$bin_path" "$data_dir" "$env_file" "$listen_addr"

    local check_host
    check_host="$(display_host "$effective_bind")"
    local check_url="http://${check_host}:${effective_port}/healthz"

    step "Waiting for ${check_url}"
    local ready="false"
    local i=0
    while [ "$i" -lt 30 ]; do
        if "$bin_path" healthcheck --url "$check_url" >/dev/null 2>&1; then
            ready="true"
            break
        fi
        sleep 1
        i=$((i + 1))
    done
    if [ "$ready" = "true" ]; then
        ok "Oh-My-Images is healthy"
    else
        warn "Healthcheck did not respond yet at ${check_url} (verify systemd service logs)"
    fi

    step "Deployment ready"
    printf '  Web UI / Installer : http://%s:%s/install\n' "$check_host" "$effective_port"
    printf '  Binary             : %s\n' "$bin_path"
    printf '  Data directory     : %s\n' "$data_dir"
    printf '  Prerequisite       : PostgreSQL 19 (>= 18.0; pg_duckdb optional for DuckLake tiering)\n'
    if [ "$ACTION" = "install" ]; then
        printf '\n  One-time Install Token:\n'
        local token_out=""
        if token_out="$("$bin_path" install-token --data-dir "$data_dir" --env-file "$env_file" 2>/dev/null)"; then
            printf '    %s\n' "$token_out"
        else
            printf '    Run: %s install-token --data-dir %s --env-file %s\n' "$bin_path" "$data_dir" "$env_file"
        fi
    fi
}

binary_status() {
    detect_platform
    local bin_path="${INSTALL_DIR}/bin/oh-my-images"
    [ -x "$bin_path" ] || die "Binary not found at ${bin_path}"
    step "Binary deployment status (${INSTALL_DIR})"
    info "Version: $("$bin_path" version)"
    if command -v systemctl >/dev/null 2>&1 && [ -f /etc/systemd/system/oh-my-images.service ]; then
        systemctl --no-pager --lines=5 status oh-my-images.service || true
    fi
    local env_file="${INSTALL_DIR}/data/.env"
    local effective_bind="$BIND"
    local effective_port="$PORT"
    if [ -f "$env_file" ]; then
        local existing_addr
        existing_addr="$(read_env_val "$env_file" "OMI_ADDR" "")"
        if [ -n "$existing_addr" ]; then
            parse_addr_host_port "$existing_addr" "$BIND" "$PORT"
            if [ "$BIND_EXPLICIT" != "true" ]; then
                effective_bind="$PARSED_HOST"
            fi
            if [ "$PORT_EXPLICIT" != "true" ]; then
                effective_port="$PARSED_PORT"
            fi
        fi
    fi
    local check_host check_url
    check_host="$(display_host "$effective_bind")"
    check_url="http://${check_host}:${effective_port}/healthz"
    if "$bin_path" healthcheck --url "$check_url" >/dev/null 2>&1; then
        ok "Healthcheck (${check_url}): healthy"
    else
        warn "Healthcheck (${check_url}): unhealthy"
        exit 1
    fi
}

binary_uninstall() {
    detect_platform
    local bin_path="${INSTALL_DIR}/bin/oh-my-images"
    local data_dir="${INSTALL_DIR}/data"

    if [ "$DRY_RUN" = "true" ]; then
        step "[dry-run] Binary uninstall"
        info "Would stop/disable/remove /etc/systemd/system/oh-my-images.service"
        info "Would remove: ${bin_path}"
        if [ "$PURGE_DATA" = "true" ]; then
            info "Would purge: ${data_dir} and ${INSTALL_DIR}/logs"
        else
            info "Would preserve: ${data_dir}"
        fi
        return 0
    fi

    step "Removing Oh-My-Images binary service"
    if command -v systemctl >/dev/null 2>&1 && [ -f /etc/systemd/system/oh-my-images.service ]; then
        run_as_root_if_needed systemctl stop oh-my-images.service || true
        run_as_root_if_needed systemctl disable oh-my-images.service || true
        run_as_root_if_needed rm -f /etc/systemd/system/oh-my-images.service
        run_as_root_if_needed systemctl daemon-reload || true
        ok "Removed systemd unit"
    fi

    rm -f "$bin_path"
    rmdir "${INSTALL_DIR}/bin" 2>/dev/null || true

    if [ "$PURGE_DATA" = "true" ]; then
        rm -rf "$data_dir" "${INSTALL_DIR}/logs"
        rmdir "$INSTALL_DIR" 2>/dev/null || true
        ok "Binary and data directory purged"
    else
        ok "Binary removed (data directory ${data_dir} preserved)"
        info "Re-run with '--uninstall --purge-data' to delete ${data_dir}"
    fi
}

main() {
    parse_args "$@"
    validate_args

    case "${MODE}:${ACTION}" in
        docker:install|docker:upgrade) docker_install_or_upgrade ;;
        docker:status)                 docker_status ;;
        docker:uninstall)              docker_uninstall ;;
        binary:install|binary:upgrade) binary_install_or_upgrade ;;
        binary:status)                 binary_status ;;
        binary:uninstall)              binary_uninstall ;;
        *) die "Unsupported mode/action combination: ${MODE}:${ACTION}" ;;
    esac
}

main "$@"
