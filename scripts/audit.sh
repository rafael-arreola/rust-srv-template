#!/usr/bin/env bash
# Auditoría ligera de fronteras arquitectónicas y reglas operativas de service/src/.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1

FAILURES=0

scan_code() {
  local dir="$1"
  local pattern="$2"
  [[ -d "$dir" ]] || return 0
  grep -rnE --include='*.rs' "$pattern" "$dir" | grep -vE '^[^:]+:[0-9]+:[[:space:]]*//' || true
}

check_forbidden() {
  local id="$1"
  local desc="$2"
  local out="$3"
  if [[ -n "$out" ]]; then
    printf '[FAIL] %s: %s\n' "$id" "$desc"
    printf '%s\n' "$out" | sed 's/^/  /'
    FAILURES=$((FAILURES + 1))
  else
    printf '[ ok ] %s: %s\n' "$id" "$desc"
  fi
}

check_forbidden "M1" "models/ no importa capas superiores ni engine::{db,stores,web} ni validator" \
  "$(scan_code "service/src/models" '(crate::(stores|clients|services|http|bootstrap|routes)|engine::(db|stores|web)|validator::|use validator)')"

M2_OUT="$(scan_code "service/src/models" 'skip_serializing' | grep -v 'skip_serializing_if' || true)"
check_forbidden "M2" "models/ no usa #[serde(skip_serializing)] sin _if" "$M2_OUT"

check_forbidden "S1" "stores/ no importa services/, clients/, http/ ni engine::web" \
  "$(scan_code "service/src/stores" '(crate::(services|clients|http)|engine::web)')"

check_forbidden "C1" "clients/ no importa stores/, services/, http/, engine::{db,web} ni reqwest::Client crudo" \
  "$(scan_code "service/src/clients" '(crate::(stores|services|http)|engine::(db|web)|reqwest::Client)')"

check_forbidden "V1" "services/ no importa http/, bootstrap, routes, engine::{web,db} ni llama *Store::new(" \
  "$(scan_code "service/src/services" '(crate::(http|bootstrap|routes)|engine::(web|db)|[A-Za-z0-9_]+Store::new\()')"

check_forbidden "H1" "http/ no importa stores/, clients/, engine::db ni Mongo::" \
  "$(scan_code "service/src/http" '(crate::(stores|clients)|engine::db|Mongo::)')"

check_forbidden "R1" "service/src/ no usa tokio::spawn" \
  "$(scan_code "service/src" 'tokio::spawn')"

check_forbidden "R2" "service/src/ no usa std::env::var" \
  "$(scan_code "service/src" 'std::env::var')"

R3_OUTSIDE_MODELS="$(scan_code "service/src" '#\[(allow|expect)\(' | grep -v '^service/src/models/' || true)"
R3_IN_MODELS="$(scan_code "service/src/models" '#\[(allow|expect)\(' | grep -v '#\[allow(clippy::too_many_arguments)\]' || true)"
R3_OUT="${R3_OUTSIDE_MODELS}"$'\n'"${R3_IN_MODELS}"
R3_OUT="$(printf '%s' "$R3_OUT" | sed '/^$/d')"
check_forbidden "R3" "sin #[allow]/#[expect] salvo too_many_arguments en models/" "$R3_OUT"

D1_OUT=""
if [[ -f "service/Cargo.toml" ]]; then
  D1_OUT="$(grep -nE '^[[:space:]]*(axum|tower|tower-http|mongodb|bson|reqwest|reqwest-middleware|reqwest-tracing|redis|jsonwebtoken|opentelemetry|opentelemetry_sdk|opentelemetry-gcloud-trace|tracing-opentelemetry|tracing-subscriber|dotenvy)([[:space:]]*=|\.workspace[[:space:]]*=)' service/Cargo.toml | grep -vE '^[0-9]+:[[:space:]]*#' || true)"
fi
check_forbidden "D1" "service/Cargo.toml no declara crates gobernados por engine" "$D1_OUT"

if [[ "$FAILURES" -gt 0 ]]; then
  printf '\nAuditoría fallida: %d regla(s) violada(s).\n' "$FAILURES"
  exit 1
fi

printf '\nAuditoría completada sin violaciones.\n'
