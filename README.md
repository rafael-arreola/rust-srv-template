# Template Backend Modular en Rust

Plantilla de microservicio en Rust organizada como un **Cargo Virtual Workspace** (`engine/` y `service/`) bajo una arquitectura por capas sobre `mongodb::Collection<T>` nativo, inyección explícita de dependencias, modelo único por entidad (`_id` uniforme en BSON y JSON) y sobre HTTP JSON uniforme.

## Estructura del Workspace

```text
rust-srv-template/
├── Cargo.toml                  # Virtual Workspace (engine + service), TLS aws-lc-rs y lints estrictos
├── AGENTS.md                   # Lineamientos para agentes (enlazado desde CLAUDE.md y GEMINI.md)
├── sgconfig.yml                # Configuración raíz de ast-grep (rules, utils y tests)
├── ast-grep/
│   ├── rules/                  # 5 YAML multi-doc (arch, http, models, stores, runtime)
│   ├── utils/                  # Predicados compartidos (in-test-context, is-serde-struct)
│   └── tests/                  # 5 suites YAML multi-doc valid/invalid (25 reglas)
├── Makefile                    # Compuertas unificadas (check, check-full, audit, test-rules)
├── .env.example                # Variables de entorno base del servicio
├── rust-toolchain.toml         # Canal stable de Rust (con rustfmt y clippy)
├── deny.toml                   # Política de supply-chain (cargo-deny)
├── .github/workflows/ci.yml    # CI en un solo job ejecutando make check-full
├── build/
│   ├── Dockerfile              # Build multi-stage minimalista (builder + distroless)
│   └── cloudbuild.yaml         # Pipeline CI/CD para Google Cloud Run
├── engine/                     # Motor técnico reutilizable
│   └── src/
│       ├── lib.rs              # boot, QueryResult y re-exports principales
│       ├── env.rs              # Parsers tipados engine::env (load_dotenv, required, or, optional)
│       ├── error.rs            # AppError (#[track_caller], censura 5xx) y AppResult
│       ├── telemetry.rs        # Telemetry, CloudLoggingFormat y TracerGuard (gcp-trace opt-in)
│       ├── time.rs             # UtcDateTime (RFC 3339 en JSON, BSON DateTime en MongoDB)
│       ├── id.rs               # Macro engine::define_id!(pub *Id) sobre ObjectId
│       ├── db.rs               # MongoDb (Deref<Target = Database>), named_index, paginate, escape_regex, is_duplicate_key
│       ├── net.rs              # HttpClient (new, with_timeout, with_timeout_no_redirect) y map_client_error
│       ├── auth/               # Opt-in (feature `auth`): JwksVerifier, AuthProvider, Auth<I>, DelegatedCredential, AuthGuard
│       └── web/                # ServerLauncher (/healthz + drain + 2 MiB), extractors, ApiResponse y provide!
└── service/                    # Microservicio de negocio (ejemplo mínimo: dominio `users`)
    └── src/
        ├── main.rs             # engine::boot, Env::load, Telemetry, MongoDb y ServerLauncher
        ├── envs.rs             # Struct Env con fmt::Debug redactado y Env::load()
        ├── app.rs              # AppContext, init_indexes, engine::provide! y router() (/api/v1/users)
        ├── models/             # Entidad User, UserId e invariantes puras
        ├── stores/             # UserStore sobre Collection<User> nativo
        ├── services/           # UserService ensamblado por DI con tracing por caso de uso
        └── http/               # UserPayload, ListUsersQuery y handlers sobre State<UserService>
```

## Bloques Principales de `engine`

- **Identificadores y fechas (`define_id!` y `UtcDateTime`)**: `engine::define_id!(pub UserId)` genera un newtype `Copy` de 12 bytes sobre `ObjectId` con `From<T> for Bson` y `From<T> for String`. Tanto `*Id` como `UtcDateTime` adaptan automáticamente su serialización vía `serde::is_human_readable()` (nativo en `Collection<T>` y string en JSON) y se pasan directo en `doc!`.
- **MongoDB sin wrapper (`engine::db`)**: `MongoDb::connect(&env.mongo_url, &env.mongo_db, &env.service_name)` aplica `ReadPreference::Primary` y `WriteConcern::Majority`, y expone `Database` vía `Deref` para usar `db.collection::<T>(...)` directamente junto con `named_index`, `paginate`, `escape_regex` e `is_duplicate_key`.
- **Cliente HTTP (`engine::net`)**: `HttpClient::new(&env.service_name)` (o `with_timeout` / `with_timeout_no_redirect`) aplica sanitización de URL en errores (`without_url`) y clasificación de fallos con `engine::net::map_client_error` (`504` / `502`). Cuando se requiera consumir APIs externas o SDKs de Google Cloud (`google-cloud-*`), el adaptador vive en `service/src/clients/`.
- **Servidor HTTP y sobre uniforme (`engine::web`)**: `ServerLauncher` incluye `GET /healthz` (`200` en servicio, `503` al drenar), fallbacks `404`/`405` uniformes, drenado de `8s`, timeout de `30s`, límite de cuerpo de `2 MiB` tras descompresión, CORS y access log estructurado.
  - Éxito (`ApiResponse::ok`, `created`, `with_status`): `{ "trace_id": "...", "data": ... }`
  - Paginado (`ApiResponse<QueryResult<T>>`): `{ "trace_id": "...", "data": { "items": [...], "total": 42 } }`
  - Sin carga (`ApiResponse::empty(status)`): `{ "trace_id": "..." }`; sin contenido: `StatusCode::NO_CONTENT`
  - Error (`AppError`): `{ "trace_id": "...", "code": "...", "cause": "...", "details"?: ... }`
- **Autenticación opt-in (`engine::auth`, feature `auth`)**: provee `JwksConfig`, `JwksVerifier::verify::<C>`, `AuthProvider`, `Auth<I>`, `DelegatedCredential`, `AuthGuard` y las extensiones `RouterAuthExt` (`.with_bearer_auth`, `.with_relay_auth`, `.with_header_auth`, `.with_task_auth`) y `RouterGuardExt` (`.guard`, `.require`).

## Features de `engine`

`engine` activa por defecto `default = ["mongo"]` con TLS unificado sobre `aws-lc-rs`. Las features opt-in son:

- `auth`: habilita `engine::auth` (`jsonwebtoken` con `aws_lc_rs` y `JwksVerifier`).
- `gcp-trace`: habilita exportación OpenTelemetry hacia Google Cloud Trace y propagación en `HttpClient` (`CloudLoggingFormat` y `trace_context` están siempre activos sin esta feature).

## Ejecución y Verificación

```bash
cp .env.example .env
cargo run -p service
```

Las compuertas requieren [`ast-grep`](https://ast-grep.github.io/guide/quick-start.html#installation) (`brew install ast-grep`, `cargo install ast-grep --locked` o `npm install -g @ast-grep/cli`):

```bash
make check          # verificación rápida sobre service/ (auto-escala ante cambios en ast-grep/ o engine/)
make check-full     # audit + test-rules + fmt + clippy (matriz de features) + rustdoc + tests de engine + cargo-deny
make audit          # compuertas D1 (service/Cargo.toml), G1 (ast-grep-ignore) y ast-grep scan
make test-rules     # suite declarativa de las 25 reglas en ast-grep/tests/
```
