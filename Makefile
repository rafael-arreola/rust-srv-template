SHELL := /bin/bash
.DEFAULT_GOAL := help
.PHONY: help audit test-rules check check-full

AST_GREP = $(shell command -v ast-grep 2>/dev/null)
D1_CRATES := axum|tower|tower-http|mongodb|bson|reqwest|reqwest-middleware|reqwest-tracing|jsonwebtoken|opentelemetry|opentelemetry_sdk|opentelemetry-gcloud-trace|tracing-opentelemetry|tracing-subscriber|dotenvy

define CHECK_AST_GREP
	@[ -n "$(AST_GREP)" ] || { printf '%s\n' \
		'ERROR: ast-grep no está instalado o no se encuentra en PATH.' \
		'Instálalo y vuelve a ejecutar make check:' \
		'  - macOS (Homebrew): brew install ast-grep' \
		'  - Rust (Cargo):     cargo install ast-grep --locked' \
		'  - Node (npm):       npm install -g @ast-grep/cli' \
		'Guía oficial: https://ast-grep.github.io/guide/quick-start.html#installation' >&2; exit 1; }
endef

help:
	@printf '%s\n' \
		'Targets disponibles:' \
		'  make check        Verificación rápida (auto-escala a test-rules o check-full según cambios)' \
		'  make check-full   Matriz completa: audit, test-rules, fmt, clippy, rustdoc, tests y cargo-deny' \
		'  make audit        Compuertas D1 (Cargo.toml), G1 (ast-grep-ignore) y ast-grep scan' \
		'  make test-rules   Ejecuta la suite declarativa en ast-grep/tests/'

audit:
	$(CHECK_AST_GREP)
	@set -uo pipefail; fail=0; \
	gate() { [ -z "$$2" ] && printf '[ ok ] %s\n' "$$1" || { printf '[FAIL] %s\n' "$$1"; printf '%s\n' "$$2" | sed 's/^/  /'; fail=$$((fail + 1)); }; }; \
	gate 'D1: service/Cargo.toml no declara crates gobernados por engine' "$$([ -f service/Cargo.toml ] && grep -nE '^[[:space:]]*($(D1_CRATES))([[:space:]]*=|\.workspace[[:space:]]*=)' service/Cargo.toml || true)"; \
	gate 'G1: service/src/ no contiene comentarios ast-grep-ignore' "$$([ -d service/src ] && grep -rnE --include='*.rs' 'ast-grep-ignore' service/src || true)"; \
	if "$(AST_GREP)" scan; then printf '[ ok ] ast-grep scan completado sin errores.\n'; else printf '[FAIL] ast-grep scan reportó violaciones.\n'; fail=$$((fail + 1)); fi; \
	[ "$$fail" -eq 0 ] || { printf '\nAuditoría fallida: %d verificación(es) con errores.\n' "$$fail"; exit 1; }; \
	printf '\nAuditoría completada sin violaciones.\n'

test-rules:
	$(CHECK_AST_GREP)
	@"$(AST_GREP)" test --skip-snapshot-tests
	@printf '[ ok ] ast-grep test completado sin fallos.\n'

check:
	@set -euo pipefail; \
	if [ -n "$${CI:-}" ] || [ -n "$$(git --no-optional-locks status --porcelain -- engine/ 2>/dev/null)" ]; then $(MAKE) check-full; exit 0; fi; \
	$(MAKE) audit; \
	[ -z "$$(git --no-optional-locks status --porcelain -- ast-grep/ sgconfig.yml 2>/dev/null)" ] || $(MAKE) test-rules; \
	cargo fmt --all --check; \
	cargo clippy -p service -- -D warnings; \
	printf '\nVerificación rápida completada (sin cambios en engine/).\n'

check-full: audit test-rules
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo clippy -p engine --no-default-features -- -D warnings
	cargo clippy -p engine --all-features -- -D warnings
	RUSTDOCFLAGS="-D warnings" cargo doc -p engine --no-deps --all-features
	cargo test -p engine --all-features
	cargo test -p engine --no-default-features
	@set -euo pipefail; \
	if command -v cargo-deny >/dev/null 2>&1; then cargo deny check advisories bans sources; \
	elif [ -n "$${CI:-}" ]; then printf 'ERROR: cargo-deny es obligatorio en CI.\n' >&2; exit 1; \
	else printf '[skip] cargo-deny no instalado localmente (omitido fuera de CI).\n'; fi; \
	printf '\nVerificación completa completada.\n'
