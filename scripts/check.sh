#!/usr/bin/env bash
# Compuerta unificada y fail-fast de verificación del workspace.
# Uso: ./scripts/check.sh [--full]
set -euo pipefail

cd "$(dirname "$0")/.."

FULL=0
if [[ "${1:-}" == "--full" || -n "${CI:-}" ]]; then
  FULL=1
elif [[ -n "$(git --no-optional-locks status --porcelain -- engine/ 2>/dev/null)" ]]; then
  FULL=1
fi

./scripts/audit.sh
cargo fmt --all --check

if [[ "$FULL" -eq 0 ]]; then
  cargo clippy -p service -- -D warnings
  printf '\nVerificación rápida completada (sin cambios en engine/).\n'
  exit 0
fi

cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p engine --no-default-features -- -D warnings
cargo clippy -p engine --all-features -- -D warnings
cargo test -p engine --all-features
cargo test -p engine --no-default-features

if command -v cargo-deny >/dev/null 2>&1; then
  cargo deny check advisories bans sources
elif [[ -n "${CI:-}" ]]; then
  printf 'ERROR: cargo-deny es obligatorio en CI.\n' >&2
  exit 1
else
  printf '[skip] cargo-deny no instalado localmente (omitido fuera de CI).\n'
fi

printf '\nVerificación completa completada.\n'
