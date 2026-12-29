CARGO_BIN_DIR := $(shell \
	if command -v cargo >/dev/null 2>&1; then dirname "$$(command -v cargo)"; \
	elif [ -x "$(HOME)/.cargo/bin/cargo" ]; then echo "$(HOME)/.cargo/bin"; \
	elif command -v rustup >/dev/null 2>&1; then dirname "$$(rustup which cargo 2>/dev/null)" 2>/dev/null; \
	elif [ -x /opt/homebrew/opt/rustup/bin/cargo ]; then echo /opt/homebrew/opt/rustup/bin; \
	fi)
ifneq ($(strip $(CARGO_BIN_DIR)),)
export PATH := $(CARGO_BIN_DIR):$(PATH)
CARGO ?= $(CARGO_BIN_DIR)/cargo
else
CARGO ?= cargo
endif

ANDROID_HOME ?= $(shell \
	if [ -n "$$ANDROID_HOME" ] && [ -d "$$ANDROID_HOME" ]; then echo "$$ANDROID_HOME"; \
	elif [ -n "$$ANDROID_SDK_ROOT" ] && [ -d "$$ANDROID_SDK_ROOT" ]; then echo "$$ANDROID_SDK_ROOT"; \
	elif [ -d "$(HOME)/Library/Android/sdk" ]; then echo "$(HOME)/Library/Android/sdk"; \
	elif [ -d "$(HOME)/Android/Sdk" ]; then echo "$(HOME)/Android/Sdk"; \
	elif [ -d /opt/homebrew/share/android-commandlinetools ]; then echo /opt/homebrew/share/android-commandlinetools; \
	fi)
ifneq ($(strip $(ANDROID_HOME)),)
export ANDROID_HOME
export ANDROID_SDK_ROOT := $(ANDROID_HOME)
endif
MUMU_ADB_TARGET ?= 127.0.0.1:16384

OMI_BIN          := bin/oh-my-images
OMI_VERSION      ?= $(shell git describe --tags --always --dirty 2>/dev/null || echo dev)
WEBDIST_DIR      := crates/omi-server/webdist
PG_TEST_IMAGE    := pgduckdb/pgduckdb:19-v1.2.3@sha256:81a55c74376c6f855fa9d34c1603e374911cc8458956e85dc6ad3052a1214ecc
PG_TEST_NAME     := omi-pg19-test
PG_TEST_PORT     ?= 55432
PG_TEST_USER     ?= omi
PG_TEST_PASS     ?= omi_test_pass
PG_TEST_DB       ?= omi_test
DEFAULT_TEST_DSN := postgres://$(PG_TEST_USER):$(PG_TEST_PASS)@127.0.0.1:$(PG_TEST_PORT)/$(PG_TEST_DB)?sslmode=disable
TLA_JAR          := $(if $(wildcard tools/tla2tools.jar),tools/tla2tools.jar,.cache/tla2tools.jar)
TLA_VERSION      := v1.7.4
TLA_URL          := https://github.com/tlaplus/tlaplus/releases/download/$(TLA_VERSION)/tla2tools.jar
TLA_SHA256       := 936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88
AST_GREP_VERSION := 0.51.4
MUTANTS_JOBS     ?= 2

.PHONY: web frontend backend build test-offline test-fast test-db-up test-db-down test-db-migrate test e2e e2e-real perf-release static-rust static-web static-ast-grep lint check-deploy _verify-tla-jar tla tlc tlc-non-vacuous tlc-fault-toggles z3 mutants check-invariants verify-all dev-api dev-web migrate docker-up docker-down clean android-test android-lint apk-debug apk-release apk android-deploy-mumu

web: frontend

frontend:
	pnpm --dir web install --frozen-lockfile
	pnpm --dir web typecheck
	pnpm --dir web build

backend:
	mkdir -p bin
	OMI_VERSION="$(OMI_VERSION)" $(CARGO) build --release --locked --bin oh-my-images
	rm -f "$(OMI_BIN)" && cp target/release/oh-my-images "$(OMI_BIN)"

build: frontend
	mkdir -p bin
	OMI_EMBED_WEBDIST="$(CURDIR)/web/dist" OMI_VERSION="$(OMI_VERSION)" $(CARGO) build --release --locked --bin oh-my-images
	rm -f "$(OMI_BIN)" && cp target/release/oh-my-images "$(OMI_BIN)"

# Pure-offline unit/contract/property suite (no DB, no loopback socket bind)
test-offline:
	$(CARGO) test --locked -p omi-net -- --skip live_loopback_ --skip read_capped_aborts_on_oversized_body
	$(CARGO) test --locked -p omi-media -- --skip perf_ --skip bench_
	$(CARGO) test --locked -p omi-storage --test contract_schemas
	$(CARGO) test --locked -p omi-drivers --test contracts_and_ssrf -- --skip mock_ --skip ssrf_redirect_policy_
	$(CARGO) test --locked -p omi-drivers --test ai_parser_eval
	$(CARGO) test --locked -p omi-core --lib -- --skip live_pg19_
	$(CARGO) test --locked -p omi-core --test bug_regressions_props -- --skip live_pg19_
	$(CARGO) test --locked -p omi-core --test deterministic_sim
	$(CARGO) test --locked -p omi-svc-admin --lib
	$(CARGO) test --locked -p omi-svc-admin --test bug_regressions_props -- --skip live_pg19_
	$(CARGO) test --locked -p omi-svc-media --lib -- --skip live_pg19_
	$(CARGO) test --locked -p omi-svc-media --test bug_regressions_props -- --skip live_pg19_
	$(CARGO) test --locked -p omi-svc-media --test ai_chat_eval
	$(CARGO) test --locked -p omi-server --lib
	$(CARGO) test --locked -p omi-server --test contracts -- --skip live_http_
	$(CARGO) test --locked -p omi-server --test bug_regressions_props -- --skip live_pg19_ --skip prop_05_ --skip prop_07_ --skip prop_10_
	$(CARGO) test --locked -p oh-my-images --test cli_tests -- --skip healthcheck_check_invariants_and_reset_password_cli
	pnpm --dir web typecheck
	pnpm --dir web test

# Fast DB-free suite (loopback sockets allowed; debug-mode perf/bench tests skipped)
test-fast:
	$(CARGO) test --locked -p omi-net
	$(CARGO) test --locked -p omi-media -- --skip perf_ --skip bench_
	$(CARGO) test --locked -p omi-storage -p omi-drivers -- --skip perf_ --skip bench_
	$(CARGO) test --locked -p omi-core -p omi-svc-admin -- --skip live_pg19_ --skip perf_ --skip bench_
	$(CARGO) test --locked -p omi-svc-media --lib -- --skip live_pg19_
	$(CARGO) test --locked -p omi-svc-media --test bug_regressions_props -- --skip live_pg19_
	$(CARGO) test --locked -p omi-svc-media --test ai_chat_eval
	$(CARGO) test --locked -p omi-server --lib
	$(CARGO) test --locked -p omi-server --test contracts
	$(CARGO) test --locked -p omi-server --test bug_regressions_props -- --skip live_pg19_ --skip prop_05_ --skip prop_07_ --skip prop_10_
	$(CARGO) test --locked -p omi-server --test perf_delivery_bench -- safety_
	$(CARGO) test --locked -p oh-my-images --test cli_tests -- --skip healthcheck_check_invariants_and_reset_password_cli
	pnpm --dir web typecheck
	pnpm --dir web test

test-db-up:
	@if [ -n "$(OMI_TEST_DATABASE_URL)" ] || [ -n "$(OMI_TEST_DSN)" ] || [ -n "$(TEST_DATABASE_URL)" ]; then \
		echo "Using external test DSN (OMI_TEST_DATABASE_URL/OMI_TEST_DSN/TEST_DATABASE_URL)"; \
	elif docker ps --format '{{.Names}}' | grep -qx "$(PG_TEST_NAME)"; then \
		echo "$(PG_TEST_NAME) already running on port $(PG_TEST_PORT)"; \
	elif docker ps -a --format '{{.Names}}' | grep -qx "$(PG_TEST_NAME)"; then \
		docker start "$(PG_TEST_NAME)"; \
	else \
		docker run -d --name "$(PG_TEST_NAME)" \
			-p "127.0.0.1:$(PG_TEST_PORT):5432" \
			-e "POSTGRES_USER=$(PG_TEST_USER)" \
			-e "POSTGRES_PASSWORD=$(PG_TEST_PASS)" \
			-e "POSTGRES_DB=$(PG_TEST_DB)" \
			"$(PG_TEST_IMAGE)"; \
	fi
	@if [ -z "$(OMI_TEST_DATABASE_URL)" ] && [ -z "$(OMI_TEST_DSN)" ] && [ -z "$(TEST_DATABASE_URL)" ]; then \
		ready=0; \
		for i in $$(seq 1 30); do \
			if docker exec "$(PG_TEST_NAME)" pg_isready -U "$(PG_TEST_USER)" -d "$(PG_TEST_DB)" >/dev/null 2>&1; then \
				ready=1; break; \
			fi; \
			sleep 1; \
		done; \
		if [ "$$ready" -ne 1 ]; then \
			echo "Timed out waiting for $(PG_TEST_NAME)" >&2; exit 1; \
		fi; \
		docker exec -u 0 "$(PG_TEST_NAME)" sh -c 'mkdir -p /var/lib/lakehouse && chown -R postgres:postgres /var/lib/lakehouse'; \
		echo "PostgreSQL test server ready on 127.0.0.1:$(PG_TEST_PORT)"; \
	fi

test-db-down:
	@docker rm -f "$(PG_TEST_NAME)" >/dev/null 2>&1 || true

test:
	@dsn="$${OMI_TEST_DATABASE_URL:-$${OMI_TEST_DSN:-$${TEST_DATABASE_URL:-$(DEFAULT_TEST_DSN)}}}"; \
	OMI_TEST_DATABASE_URL="$$dsn" $(CARGO) test --workspace --locked
	pnpm --dir web typecheck
	pnpm --dir web test

e2e:
	pnpm --dir web build
	pnpm --dir web exec playwright test

e2e-real: build
	@set -euo pipefail; \
	db_name="omi_e2e_real_$$$$"; \
	docker exec "$(PG_TEST_NAME)" psql -U "$(PG_TEST_USER)" -d postgres -c "DROP DATABASE IF EXISTS $$db_name" >/dev/null; \
	docker exec "$(PG_TEST_NAME)" psql -U "$(PG_TEST_USER)" -d postgres -c "CREATE DATABASE $$db_name OWNER $(PG_TEST_USER)" >/dev/null; \
	tmp_data="$$(mktemp -d)"; \
	cleanup() { \
		kill "$${srv_pid:-}" 2>/dev/null || true; \
		rm -rf "$$tmp_data"; \
		docker exec "$(PG_TEST_NAME)" psql -U "$(PG_TEST_USER)" -d postgres -c "DROP DATABASE IF EXISTS $$db_name WITH (FORCE)" >/dev/null 2>&1 || true; \
	}; \
	trap cleanup EXIT; \
	OMI_DATA_DIR="$$tmp_data" OMI_ENV_FILE="$$tmp_data/.env" OMI_ADDR="127.0.0.1:18081" \
		OMI_REQUIRE_INSTALL_TOKEN="false" OMI_SHUTDOWN_DRAIN_DELAY_MS="0" \
		./$(OMI_BIN) serve --web-dir="" & \
	srv_pid=$$!; \
	ready=0; \
	for _ in $$(seq 1 30); do \
		if curl -fsS http://127.0.0.1:18081/healthz >/dev/null 2>&1; then ready=1; break; fi; \
		sleep 0.5; \
	done; \
	if [ "$$ready" -ne 1 ]; then echo "oh-my-images did not become healthy on 127.0.0.1:18081" >&2; exit 1; fi; \
	E2E_REAL_BACKEND=1 E2E_BASE_URL="http://127.0.0.1:18081" E2E_PG_PORT="$(PG_TEST_PORT)" \
		E2E_PG_USER="$(PG_TEST_USER)" E2E_PG_PASS="$(PG_TEST_PASS)" E2E_PG_DB="$$db_name" \
		pnpm --dir web exec playwright test e2e/real_backend.spec.ts --grep @install; \
	docker exec "$(PG_TEST_NAME)" psql -U "$(PG_TEST_USER)" -d "$$db_name" \
		-c "UPDATE settings SET payload = 'false'::jsonb WHERE \"group\" = 'auth' AND name = 'captcha_enabled'; SELECT pg_notify('omi_settings_changed', 'auth:captcha_enabled');" >/dev/null; \
	cap_off=0; \
	for _ in $$(seq 1 25); do \
		if curl -fsS http://127.0.0.1:18081/api/v1/configs | grep -q '"captcha_enabled":false'; then cap_off=1; break; fi; \
		sleep 0.2; \
	done; \
	if [ "$$cap_off" -ne 1 ]; then echo "Timed out waiting for captcha_enabled=false via pg_notify" >&2; exit 1; fi; \
	E2E_REAL_BACKEND=1 E2E_BASE_URL="http://127.0.0.1:18081" E2E_PG_PORT="$(PG_TEST_PORT)" \
		E2E_PG_USER="$(PG_TEST_USER)" E2E_PG_PASS="$(PG_TEST_PASS)" E2E_PG_DB="$$db_name" \
		pnpm --dir web exec playwright test e2e/real_backend.spec.ts --grep @app; \
	./$(OMI_BIN) check-invariants --dsn "postgres://$(PG_TEST_USER):$(PG_TEST_PASS)@127.0.0.1:$(PG_TEST_PORT)/$$db_name?sslmode=disable"

perf-release:
	$(CARGO) test --release --locked -p omi-core --test perf_core_bench -- --skip live_pg19_ --nocapture --test-threads=1
	$(CARGO) test --release --locked -p omi-drivers --test perf_bench -- --nocapture --test-threads=1
	$(CARGO) test --release --locked -p omi-storage --test perf_bench -- --nocapture --test-threads=1
	$(CARGO) test --release --locked -p omi-media --test perf_benchmark -- --nocapture --test-threads=1
	$(CARGO) test --release --locked -p omi-svc-admin --test integration_tests perf_security_ip_referer_and_xlsx_microbench -- --nocapture --test-threads=1
	$(CARGO) test --release --locked -p omi-server --test perf_delivery_bench -- --nocapture --test-threads=1

static-rust:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets --locked -- -D warnings
	$(CARGO) deny --all-features --locked check advisories bans licenses sources
	@if command -v cargo-machete >/dev/null 2>&1; then \
		$(CARGO) machete --with-metadata; \
	elif [ "$${CI:-}" = "true" ]; then \
		echo "ERROR: cargo-machete is required in CI" >&2; exit 1; \
	else \
		echo "WARN: cargo-machete not installed; skipping locally"; \
	fi

static-web:
	pnpm --dir web typecheck
	pnpm --dir web exec biome check --error-on-warnings .
	pnpm --dir web exec knip

static-ast-grep:
	@if command -v ast-grep >/dev/null 2>&1 && ast-grep --version 2>/dev/null | grep -q "$(AST_GREP_VERSION)"; then \
		ast-grep scan && ast-grep test --skip-snapshot-tests; \
	else \
		pnpm dlx --package=@ast-grep/cli@$(AST_GREP_VERSION) ast-grep scan && \
		pnpm dlx --package=@ast-grep/cli@$(AST_GREP_VERSION) ast-grep test --skip-snapshot-tests; \
	fi

lint: static-rust static-web static-ast-grep

check-deploy:
	@set -eu; \
	bash -n deploy/install.sh; \
	if command -v shellcheck >/dev/null 2>&1; then \
		shellcheck -S warning deploy/install.sh; \
	elif [ "$${CI:-}" = "true" ]; then \
		echo "ERROR: shellcheck is required in CI" >&2; exit 1; \
	else \
		echo "WARN: shellcheck not installed; skipping locally"; \
	fi; \
	tmp="$$(mktemp -d)"; \
	trap 'rm -rf "$$tmp"' EXIT; \
	pg_img="$$(sed -n 's/^PG_IMAGE="\([^"]*\)"$$/\1/p' deploy/install.sh | head -n 1)"; \
	test -n "$$pg_img"; \
	sed 's/[[:space:]]*#.*$$//' deploy/docker-compose.yml | sed '/^[[:space:]]*$$/d' > "$$tmp/compose.repo"; \
	awk '/^[[:space:]]*cat > "\$$target" <<EOF/{flag=1;next} /^EOF$$/{flag=0} flag' deploy/install.sh \
		| sed -e 's/\\\$$/\$$/g' -e "s|\$${PG_IMAGE}|$$pg_img|g" -e 's|\$${default_img}|ghcr.io/retvyn/oh-my-images:latest|g' -e '/^[[:space:]]*$$/d' \
		> "$$tmp/compose.inst"; \
	diff -u "$$tmp/compose.repo" "$$tmp/compose.inst" || { echo "ERROR: deploy/install.sh docker-compose.yml differs from deploy/docker-compose.yml" >&2; exit 1; }; \
	grep -v '^[[:space:]]*#' deploy/local/oh-my-images.service | sed '/^[[:space:]]*$$/d' > "$$tmp/unit.repo"; \
	awk '/^[[:space:]]*cat > "\$$unit_tmp" <<EOF/{flag=1;next} /^EOF$$/{flag=0} flag' deploy/install.sh \
		| sed -e 's|\$${svc_user}|omi|g' -e 's|\$${svc_group}|omi|g' -e 's|\$${INSTALL_DIR}|/opt/oh-my-images|g' \
		      -e 's|\$${bin_path}|/opt/oh-my-images/bin/oh-my-images|g' -e 's|\$${data_dir}|/opt/oh-my-images/data|g' \
		      -e 's|\$${env_file}|/opt/oh-my-images/data/.env|g' -e 's|\$${listen_addr}|:8080|g' -e '/^[[:space:]]*$$/d' \
		> "$$tmp/unit.inst"; \
	diff -u "$$tmp/unit.repo" "$$tmp/unit.inst" || { echo "ERROR: deploy/install.sh systemd unit differs from deploy/local/oh-my-images.service" >&2; exit 1; }; \
	bash deploy/install.sh --dry-run --mode docker >/dev/null; \
	if [ "$$(uname -s)" = "Linux" ]; then bash deploy/install.sh --dry-run --mode binary --version v0.0.1 >/dev/null; fi; \
	echo "OK: deploy/install.sh syntax, parity, and dry-run passed"

$(TLA_JAR):
	mkdir -p "$(dir $@)"
	curl -fsSL -o "$@.tmp" "$(TLA_URL)"
	@actual="$$(if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@.tmp" | awk '{print $$1}'; else shasum -a 256 "$@.tmp" | awk '{print $$1}'; fi)"; \
	if [ "$$actual" != "$(TLA_SHA256)" ]; then \
		rm -f "$@.tmp"; \
		echo "SHA-256 mismatch for tla2tools.jar: expected $(TLA_SHA256), got $$actual" >&2; \
		exit 1; \
	fi; \
	mv "$@.tmp" "$@"

_verify-tla-jar: $(TLA_JAR)
	@actual="$$(if command -v sha256sum >/dev/null 2>&1; then sha256sum "$(TLA_JAR)" | awk '{print $$1}'; else shasum -a 256 "$(TLA_JAR)" | awk '{print $$1}'; fi)"; \
	if [ "$$actual" != "$(TLA_SHA256)" ]; then \
		echo "SHA-256 mismatch for $(TLA_JAR): expected $(TLA_SHA256), got $$actual" >&2; \
		exit 1; \
	fi

tla: tlc

tlc: _verify-tla-jar
	@set -e; \
	specs="$$(ls specs/*.cfg 2>/dev/null || true)"; \
	if [ -z "$$specs" ]; then \
		echo "ERROR: no TLA+ configs found in specs/*.cfg" >&2; \
		exit 1; \
	fi; \
	for tla in specs/*.tla; do \
		cfg="$${tla%.tla}.cfg"; \
		if [ ! -f "$$cfg" ]; then echo "ERROR: missing config $$cfg for $$tla" >&2; exit 1; fi; \
	done; \
	mkdir -p .cache/tlc-states; \
	for cfg in $$specs; do \
		tla="$${cfg%.cfg}.tla"; \
		if [ ! -f "$$tla" ]; then echo "ERROR: missing spec $$tla for $$cfg" >&2; exit 1; fi; \
		base="$$(basename "$$cfg" .cfg)"; \
		md=".cache/tlc-states/tlc_$$base"; \
		rm -rf "$$md" && mkdir -p "$$md"; \
		echo "Running TLC on $$tla ($$cfg)"; \
		java -XX:+UseParallelGC -cp "$(TLA_JAR)" tlc2.TLC -cleanup -metadir "$$md" -workers auto -config "$$cfg" "$$tla" || exit 1; \
	done

# Non-vacuity witness check: auto-discovers every NotWitness* predicate across specs/*.tla.
# TLC MUST find a counterexample (non-zero exit with "Invariant <wit> is violated") for every witness.
tlc-non-vacuous: _verify-tla-jar
	@set -e; \
	mkdir -p .cache/tlc-states; \
	total=0; \
	for tla in specs/*.tla; do \
		base="$$(basename "$$tla" .tla)"; \
		base_cfg="$${tla%.tla}.cfg"; \
		if [ ! -f "$$base_cfg" ]; then echo "ERROR: missing config $$base_cfg for $$tla" >&2; exit 1; fi; \
		wits="$$(sed -nE 's/^[[:space:]]*(NotWitness[A-Za-z0-9_]*)[[:space:]]*==.*/\1/p' "$$tla")"; \
		if [ -z "$$wits" ]; then \
			echo "ERROR: $$tla defines no NotWitness* predicate" >&2; \
			exit 1; \
		fi; \
		for wit in $$wits; do \
			md=".cache/tlc-states/nonvac_$${base}_$${wit}"; \
			rm -rf "$$md" && mkdir -p "$$md"; \
			tmp_cfg=".cache/tlc-states/nonvac_$${base}_$${wit}.cfg"; \
			awk '/^(SPECIFICATION|INIT|NEXT|CONSTANTS?|INVARIANTS?|PROPERTIES|PROPERTY|SYMMETRY|CONSTRAINT|ACTION_CONSTRAINT|VIEW|CHECK_DEADLOCK|ALIAS|POSTCONDITION|TERMINAL)([[:space:]]|$$)/ { skip = ($$1 == "PROPERTIES" || $$1 == "PROPERTY") } !skip { print }' "$$base_cfg" > "$$tmp_cfg"; \
			printf '\nINVARIANT %s\n' "$$wit" >> "$$tmp_cfg"; \
			echo "Verifying non-vacuity witness $$wit on $$tla (expecting TLC counterexample)..."; \
			set +e; \
			out="$$(java -XX:+UseParallelGC -cp "$(TLA_JAR)" tlc2.TLC -cleanup -metadir "$$md" -workers auto -config "$$tmp_cfg" "$$tla" 2>&1)"; \
			rc=$$?; \
			set -e; \
			rm -rf "$$tmp_cfg" "$$md"; \
			if [ "$$rc" -eq 0 ] || ! printf '%s' "$$out" | grep -q "Invariant $$wit is violated"; then \
				echo "ERROR: $$tla witness $$wit was NOT violated (rc=$$rc) — spec may be vacuously true!" >&2; \
				printf '%s\n' "$$out" >&2; \
				exit 1; \
			fi; \
			echo "  OK: $$wit refuted (non-vacuous trace reached)"; \
			total=$$((total + 1)); \
		done; \
	done; \
	if [ "$$total" -eq 0 ]; then echo "ERROR: no TLA+ witnesses checked" >&2; exit 1; fi; \
	echo "OK: $$total non-vacuity witnesses refuted"

# Fault-toggle refutation check (run nightly): flips each boolean `Name = TRUE` in CONSTANTS to FALSE
# one at a time and asserts TLC reports a violation or deadlock.
tlc-fault-toggles: _verify-tla-jar
	@set -e; \
	mkdir -p .cache/tlc-states; \
	checked=0; \
	for cfg in specs/*.cfg; do \
		tla="$${cfg%.cfg}.tla"; \
		base="$$(basename "$$cfg" .cfg)"; \
		toggles="$$(awk ' \
			/^(SPECIFICATION|INIT|NEXT|CONSTANTS?|INVARIANTS?|PROPERTIES|PROPERTY|SYMMETRY|CONSTRAINT|ACTION_CONSTRAINT|VIEW|CHECK_DEADLOCK|ALIAS|POSTCONDITION|TERMINAL)([[:space:]]|$$)/ { in_c = ($$1 == "CONSTANT" || $$1 == "CONSTANTS") } \
			in_c { \
				line = $$0; sub(/\\\*.*/, "", line); \
				if (match(line, /^[[:space:]]*(CONSTANTS?[[:space:]]+)?[A-Za-z_][A-Za-z0-9_]*[[:space:]]*=[[:space:]]*TRUE[[:space:]]*$$/)) { \
					sub(/^[[:space:]]*(CONSTANTS?[[:space:]]+)?/, "", line); \
					sub(/[[:space:]]*=.*/, "", line); \
					print line; \
				} \
			}' "$$cfg")"; \
		for tog in $$toggles; do \
			md=".cache/tlc-states/tog_$${base}_$${tog}"; \
			rm -rf "$$md" && mkdir -p "$$md"; \
			tmp_cfg=".cache/tlc-states/tog_$${base}_$${tog}.cfg"; \
			awk -v t="$$tog" '{ \
				if (match($$0, "^[[:space:]]*(CONSTANTS?[[:space:]]+)?" t "[[:space:]]*=[[:space:]]*TRUE([[:space:]]|\\\\\\*|$$)")) { \
					sub(/=[[:space:]]*TRUE/, "= FALSE"); \
				} \
				print; \
			}' "$$cfg" > "$$tmp_cfg"; \
			echo "Flipping fault toggle $$base:$$tog -> FALSE (expecting TLC failure)..."; \
			set +e; \
			out="$$(java -XX:+UseParallelGC -cp "$(TLA_JAR)" tlc2.TLC -cleanup -metadir "$$md" -workers auto -config "$$tmp_cfg" "$$tla" 2>&1)"; \
			rc=$$?; \
			set -e; \
			rm -rf "$$tmp_cfg" "$$md"; \
			if [ "$$rc" -eq 0 ] || ! printf '%s' "$$out" | grep -Eq 'is violated|Deadlock reached|Temporal properties were violated'; then \
				echo "ERROR: $$base toggle $$tog=FALSE did NOT trigger a violation (rc=$$rc)!" >&2; \
				printf '%s\n' "$$out" >&2; \
				exit 1; \
			fi; \
			checked=$$((checked + 1)); \
		done; \
	done; \
	if [ "$$checked" -eq 0 ]; then echo "ERROR: no fault toggles found in specs/*.cfg" >&2; exit 1; fi; \
	echo "OK: $$checked fault toggles triggered TLC violations"

z3:
	@py="$${PYTHON:-}"; \
	if [ -z "$$py" ]; then \
		if [ -x .cache/z3-venv/bin/python ] && .cache/z3-venv/bin/python -c 'import z3' >/dev/null 2>&1; then py=.cache/z3-venv/bin/python; \
		elif command -v python3 >/dev/null 2>&1 && python3 -c 'import z3' >/dev/null 2>&1; then py="$$(command -v python3)"; \
		elif [ -x /opt/homebrew/bin/python3 ] && /opt/homebrew/bin/python3 -c 'import z3' >/dev/null 2>&1; then py=/opt/homebrew/bin/python3; \
		else py=python3; fi; \
	fi; \
	"$$py" scripts/verify_z3.py

mutants:
	@if ! command -v cargo-mutants >/dev/null 2>&1; then \
		echo "ERROR: cargo-mutants is not installed (install via: cargo install --locked cargo-mutants)" >&2; \
		exit 1; \
	fi
	$(CARGO) mutants --config .cargo/mutants.toml --package omi-core --cargo-arg=--locked --cargo-arg=--lib --jobs $(MUTANTS_JOBS) -- -- --skip live_pg19_
	$(CARGO) mutants --config .cargo/mutants.toml --package omi-net --cargo-arg=--locked --cargo-arg=--lib --jobs $(MUTANTS_JOBS) -- ssrf::tests
	$(CARGO) mutants --config .cargo/mutants.toml --package omi-svc-media --cargo-arg=--locked --cargo-arg=--lib --jobs $(MUTANTS_JOBS) -- token::tests

# Explicitly migrate the TEST database only (never touches production DATABASE_URL).
test-db-migrate:
	@set -e; \
	dsn="$${OMI_TEST_DATABASE_URL:-$${OMI_TEST_DSN:-$${TEST_DATABASE_URL:-$(DEFAULT_TEST_DSN)}}}"; \
	DATABASE_URL="$$dsn" $(CARGO) run --locked --bin oh-my-images -- migrate

# Read-only invariant verification against the TEST database (never runs migrations or touches DATABASE_URL).
check-invariants:
	@set -e; \
	dsn="$${OMI_TEST_DATABASE_URL:-$${OMI_TEST_DSN:-$${TEST_DATABASE_URL:-$(DEFAULT_TEST_DSN)}}}"; \
	$(CARGO) run --locked --bin oh-my-images -- check-invariants --dsn "$$dsn"

verify-all: lint check-deploy test test-db-migrate check-invariants tlc tlc-non-vacuous z3 e2e build

dev-api:
	$(CARGO) run --bin oh-my-images -- serve --web-dir=""

dev-web:
	pnpm --dir web dev

migrate:
	$(CARGO) run --bin oh-my-images -- migrate

docker-up:
	docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.build.yml up -d --build

docker-down:
	docker compose -f deploy/docker-compose.yml down

clean:
	rm -rf bin target .cache mutants.out mutants.out.old web/dist web/.vite web/test-results web/playwright-report "$(WEBDIST_DIR)"/*
	mkdir -p "$(WEBDIST_DIR)"
	printf '%s\n' \
		'<!doctype html>' \
		'<html lang="zh-CN">' \
		'  <head>' \
		'    <meta charset="UTF-8" />' \
		'    <meta name="viewport" content="width=device-width, initial-scale=1.0" />' \
		'    <title>Oh-My-Images</title>' \
		'  </head>' \
		'  <body>' \
		'    <!-- OMI_PLACEHOLDER_WEBDIST -->' \
		'    <main style="font-family: system-ui, -apple-system, sans-serif; max-width: 640px; margin: 4rem auto; padding: 0 1.5rem; line-height: 1.6;">' \
		'      <h1>Oh-My-Images</h1>' \
		'      <p>Frontend assets have not been embedded in this build yet. Run <code>make build</code> to embed <code>web/dist</code>, or start the server with <code>--web-dir=./web/dist</code>.</p>' \
		'    </main>' \
		'  </body>' \
		'</html>' > "$(WEBDIST_DIR)/index.html"

_check-android-sdk:
	@if [ -z "$(ANDROID_HOME)" ] || [ ! -d "$(ANDROID_HOME)" ]; then \
		echo "ERROR: ANDROID_HOME not found. Install Android SDK into ~/Library/Android/sdk or set ANDROID_HOME." >&2; \
		exit 1; \
	fi

android-test: _check-android-sdk
	cd android && ./gradlew testDebugUnitTest

android-lint: _check-android-sdk
	cd android && ./gradlew lintDebug

apk-debug: _check-android-sdk
	cd android && OMI_VERSION="$(OMI_VERSION)" ./gradlew assembleDebug
	@echo "Debug APK: android/app/build/outputs/apk/debug/app-debug.apk"

apk-release: _check-android-sdk
	cd android && OMI_VERSION="$(OMI_VERSION)" ./gradlew assembleRelease
	@echo "Release APK: android/app/build/outputs/apk/release/app-release.apk"

apk: apk-debug apk-release

android-deploy-mumu: apk-debug
	adb connect "$(MUMU_ADB_TARGET)"
	adb -s "$(MUMU_ADB_TARGET)" wait-for-device
	adb -s "$(MUMU_ADB_TARGET)" install -r android/app/build/outputs/apk/debug/app-debug.apk
	adb -s "$(MUMU_ADB_TARGET)" shell am start -n io.retvyn.ohmyimages/.MainActivity
