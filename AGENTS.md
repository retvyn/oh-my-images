# Oh-My-Images

## Commands & Environment

- Prepend `/opt/homebrew/opt/rustup/bin` (and `$HOME/.cargo/bin` for `cargo-deny`) to `PATH` when running `cargo`.
- Entrypoints: `make lint`, `make test-offline`, `make test-fast`, `make z3`, `make tlc`, `make check-deploy`, `make verify-all` (see `Makefile`).
- Run relevant lints, typechecks, formal checks, and tests for changed code before finishing.

## Architectural Invariants (Read Before Editing)

- **Crate DAG**: `omi-net` / `omi-media` / `omi-core` (leaf crates, zero mutual deps) -> `omi-storage` & `omi-drivers` (only `omi-net`, no DB) -> `omi-svc-media` -> `omi-svc-admin` -> `omi-server` (no direct DB/SQL, delegates to services) -> `bins/oh-my-images` (CLI delegates SQL to services).
- **Single gateways**:
  - Env vars: read only in `crates/omi-core/src/config.rs` (`EnvConfig`); process-env-only security controls (`OMI_INSTALL_TOKEN`, `OMI_REQUIRE_INSTALL_TOKEN`, `OMI_COOKIE_SECURE`, `OMI_MEDIA_REQUIRED`, `OMI_STORAGE_ALLOW_LOOPBACK_DNS`, `OMI_SHUTDOWN_DRAIN_DELAY_MS`) must never load from `.env`.
  - DB connections: open only in `crates/omi-core/src/db.rs`.
  - Outbound HTTP: always use SSRF-safe wrappers in `crates/omi-net/src/http.rs`.
  - API routes: all HTTP API routes live under `/api/v1/*`.
- **PostgreSQL lock order & pool depth**:
  - Acquire L1 advisory locks strictly before L2+ row locks, and lock multi-row batches in deterministic ascending key order (`ORDER BY id ASC FOR UPDATE`).
  - Use single-connection `xact_lock` inside transactions; never nest session-level `with_advisory_lock` across multiple pool connections (prevents pool-starvation deadlock).
- **Migrations are append-only**:
  - Never edit historical migrations (`0001`–`0016`, SHA-256 pinned in `crates/omi-server/tests/contracts.rs`). Add `0017_*.sql`, register it in `omi_core::db::MIGRATIONS`, pin its SHA-256 once finalized, and add runtime invariant checks in `omi_core::db::check_invariants` for new cross-table invariants.

## Co-Evolution Triggers

- **DTO / API schema changes**: update `testdata/contracts/api/*.json`, `web/src/lib/schemas.ts`, `crates/omi-server/tests/contracts.rs`, and `web/src/lib/__tests__/contracts.test.ts` together.
- **Admin RBAC permissions**: keep `omi_svc_admin::ADMIN_PERMISSION_CATALOG`, `testdata/contracts/api/admin_permissions.json`, and `web/src/lib/admin-permissions.ts` 1:1 in sync.
- **Policy merge, billing math, RBAC, or concurrency/lock changes**: update `scripts/verify_z3.py` and/or `specs/*.tla` in the same change so formal models never drift from code.
- **Deploy templates**: keep `deploy/install.sh` heredocs in exact parity with `deploy/docker-compose.yml` and `deploy/local/oh-my-images.service` (`make check-deploy`).

## Where Agent/Human Judgment Is Required (Tools Cannot Decide)

Tools already enforce formatting, lints, `#[expect]`, `no-handler-raw-sql`, `no-env-var-outside-config`, import boundaries, Tailwind tokens, `knip`, TLA+/Z3 checks, and contract parity. Focus review and judgment on:
1. **Threat modeling**: SSRF/redirect chains, authz/IDOR, impersonation boundaries, PAT scope isolation, and timing/enumeration leaks on new endpoints or drivers.
2. **State machine & crash recovery**: idempotency keys, partial-failure rollback, and lock ordering on multi-step DB + external-storage mutations.
3. **Domain modeling & API ergonomics**: making illegal states unrepresentable, keeping modules deep (avoid growing mega-files like `AppearanceStudioPage.tsx` or `common.rs`).
4. **Visual & UX craft**: layout clarity, information hierarchy, empty/error states, and motion restraint beyond what CSS token gates assert.
