# Template Backend Modular en Rust

Plantilla de microservicio en Rust organizada como un **Cargo Virtual Workspace** en dos crates (`engine/` y `service/`) bajo una arquitectura por capas sobre `mongodb::Collection<T>` nativo, inyección de dependencias en arranque, modelo único por entidad (`_id` uniforme en BSON y JSON) y sobre HTTP JSON uniforme.

## Estructura del Workspace

```text
rust-srv-template/
├── Cargo.toml                  # Virtual Workspace (engine + service), TLS aws-lc-rs y lints estrictos
├── AGENTS.md                   # Lineamientos de arquitectura y reglas verificables (enlazado desde CLAUDE.md/GEMINI.md)
├── .env.example                # Catálogo simplificado de variables de entorno del servicio
├── rust-toolchain.toml         # Versión de toolchain fijada
├── deny.toml                   # Política de supply-chain (cargo-deny)
├── .github/workflows/ci.yml    # CI mínimo en un solo job ejecutando ./scripts/check.sh --full
├── scripts/
│   ├── audit.sh                # Auditoría automática de fronteras entre capas y reglas operativas
│   └── check.sh                # Compuerta unificada fail-fast (audit, fmt, clippy, tests y cargo-deny)
├── build/
│   ├── Dockerfile              # Build multi-stage minimalista (builder + distroless)
│   └── cloudbuild.yaml         # Pipeline CI/CD para Google Cloud Run
├── engine/                     # Motor técnico reutilizable (runtime, types, stores, web)
│   └── src/
│       ├── runtime/            # Parsers engine::env y telemetría OTEL/GCP
│       ├── types/              # Cast<Db>, define_id!, UtcDateTime, DelegatedCredential y AppError
│       ├── stores/             # MongoDb (Collection<T> nativo + helpers), RedisProvider opt-in, HttpClient (map_client_error/without_url) y QueryResult
│       └── web/                # ServerLauncher (/healthz + drain + 2 MiB), layers (access log + trace), extractors, ApiResponse, FileResponse, auth/guards, provide!
└── service/                    # Código del microservicio de negocio
    └── src/
        ├── main.rs             # Arranque limpio: engine::boot, envs::init, Telemetry, MongoDb, HttpClient
        ├── bootstrap.rs        # Instancia *Store/*Client con DI explícita, verifica índices y publica *Service con provide!
        ├── envs.rs             # Struct Env en OnceLock<Env> + USER_AGENT + envs::init()/get()
        ├── routes.rs           # Tabla única de rutas de negocio (/api/v1 y reinos de auth)
        ├── models/             # Modelos puros de dominio e invariantes (User, Order, Money, Kilograms)
        ├── stores/             # Almacenes sobre Collection<T> nativo del driver (new(db: &MongoDb))
        ├── clients/            # Adaptadores salientes sobre HttpClient o SDK oficial (Google Cloud: https://docs.cloud.google.com/rust/docs/reference?hl=es-419)
        ├── services/           # Lógica de negocio y agregación (*Service ensamblados por DI)
        └── http/               # *Request/*Query, *Resource opcional, ApiResponse / StatusCode y rutas con State<*Service>
```

## Flujo y Capas

```text
Cliente HTTP ─▶ http/ (ValidatedBody / ApiResponse) ─▶ services/ (*Service DI) ─▶ stores/ (Collection<T>) ─▶ MongoDB (Redis opt-in)
                                                            │
                                                            └─▶ clients/ (HttpClient / SDK) ─▶ APIs Externas
```

- **Modelo único (`Cast<Db>`, `define_id!` y `UtcDateTime`)**: cada entidad se define una sola vez en `service/src/models/` usando `#[serde(rename = "_id")]` para mantener `_id` consistente en MongoDB y JSON. `engine::define_id!(pub UserId => engine::ObjectId)` genera newtypes nominales distintos en compilación sobre `Cast<Db>`. `Cast<Db>` y `UtcDateTime` detectan el formato automáticamente mediante `serde::is_human_readable()` (nativo en `Collection<T>` y string en JSON).
- **Almacenes tipados nativos (`service/src/stores/`)**: cada `*Store` (o `*Repository`) recibe `&MongoDb` explícitamente en `new(db: &MongoDb)` y obtiene un `mongodb::Collection<T>` directo con `db.collection::<User>("users")` (o `db.secondary_collection::<User>("users")` para `SecondaryPreferred`), conectando en `main.rs` con `MongoDb::connect(&env.mongo_url, &env.mongo_db, &env.service_name)`. `engine::db` aporta únicamente helpers puros (`paginate`, `drop_index_if_exists`, `drop_mismatched_index`, `escape_regex`, `is_duplicate_key`, `BsonExt`) sin envolver el driver.
- **Clientes externos y errores (`service/src/clients/`)**: usa `engine::net::map_client_error` para clasificar timeouts (`504`) frente a fallos de transporte o servicio (`502`). Para servicios de Google Cloud, consulta la [referencia oficial de librerías Rust de Google Cloud](https://docs.cloud.google.com/rust/docs/reference?hl=es-419).
- **Concurrencia acotada inline**: usa `tokio::try_join!` para llamadas fijas y `futures::stream::iter(...).map(...).buffered(n)` o `.try_buffered(n)` para concurrencia acotada dentro de la misma tarea (sin `tokio::spawn`), preservando el orden de entrada.
- **Dependencias en `service/` (`audit.sh` `D1`)**: los crates core del ecosistema (`tokio`, `futures`, `serde`, `serde_json`, `time`, `bytes`, `tracing`, `validator`, `uuid`) se consumen directo vía `.workspace = true`, mientras que los crates de infraestructura gobernados por `engine` (`axum`, `tower`, `tower-http`, `mongodb`, `bson`, `reqwest`, `redis`, `jsonwebtoken`, `opentelemetry`, `tracing-subscriber`, `dotenvy`) solo se exponen a través de `engine`.
- **Inyección de dependencias (`bootstrap.rs` -> `services/` -> `http/`)**: `bootstrap.rs` ensambla los `*Service` y los expone con `engine::provide!`; los handlers en `http/` reciben `State<*Service>` y extraen `Auth<I>`, `DelegatedCredential` o `Extension<T>` solo cuando el caso de uso los necesita.
- **Salud, access log y sobre HTTP JSON uniforme (`engine::web`)**:
  - Sonda integrada `GET /healthz` (`200 OK` en servicio, `503 SERVICE_UNAVAILABLE` durante drenado; configurable con `.with_health_check(false)`), límite de cuerpo por defecto de `2 MiB` (ajustable con `.with_body_limit(...)`) y access log estructurado con `http.status_code` y `latency_ms` (omitiendo `/healthz`).
  - Éxito (`200`, `201`, etc. con `ApiResponse::ok`, `ApiResponse::created`, `ApiResponse::with_status`): `{ "trace_id": "...", "data": ... }`
  - Paginado (`ApiResponse<QueryResult<T>>`): `{ "trace_id": "...", "data": { "items": [...], "total": 42 } }`
  - Sin carga (`ApiResponse::empty(StatusCode::ACCEPTED)`): `{ "trace_id": "..." }`
  - Sin contenido (`StatusCode::NO_CONTENT` / `304`): cuerpo vacío
  - Descargas directas: `FileResponse` con `Content-Disposition` y `x-trace-id`
  - Error (`4xx` / `5xx`): `{ "trace_id": "...", "code": "...", "cause": "...", "details"?: ... }`

## Autenticación y Reinos

`engine::web::auth` (habilitada por la feature `auth`, activa por defecto) provee el motor JWKS (`JwksConfig`, `JwksVerifier::verify::<C>`) y los andamios `AuthProvider`, `TokenAuthProvider<I>`, `Auth<I>`, `DelegatedCredential` (relay) y `AuthGuard` / `RouterGuardExt` (`.guard(...)`, `.require(...)`). El servicio declara sus propios claims, identidades de dominio (`models/auth.rs`) y reglas de extracción/autorización (`http/auth.rs`). En `service/src/routes.rs` puedes montar múltiples reinos (`/api/v1/ui`, `/api/v1/xb`, `/api/v1/b2b`, `/api/v1/worker`) pasando cada proveedor a `.with_bearer_auth(provider)`, `.with_relay_auth(provider)`, `.with_header_auth("x-api-key", provider)` o `.with_task_auth(secret)`, y requerir headers tipados con `.require_header::<T>("x-country")` (inyectados en `Extension<T>`). En el template base los endpoints de ejemplo quedan abiertos hasta que el servicio conecte su proveedor real.

## Features de `engine`

Por defecto `engine` activa `default = ["auth", "mongo"]` con TLS unificado sobre `aws-lc-rs` (`mongodb` con `rustls-tls-aws-lc` y `reqwest` con `rustls`). Activa `redis` cuando el servicio requiera caché distribuida, `uuid` para `Cast<Uuid>` (`new_v7()`), `multipart` para `ValidatedMultipart<T>` y `testing` para pruebas de integración.

## Guía Rápida de Ejecución

### 1. Variables de entorno

El archivo `.env.example` concentra las variables operativas del servicio (`SERVICE_NAME`, `SERVICE_ENV`, `PORT`, `CORS_ORIGINS`, `MONGO_URL`, `MONGO_DB` e integraciones; `REDIS_URL`/`REDIS_PREFIX` quedan comentadas como opt-in). `CORS_ORIGINS` usa `*` (permisivo) por defecto y puede restringirse explícitamente cuando el servicio lo requiera.

```bash
cp .env.example .env
cargo run -p service
```

### 2. Compuertas de verificación

```bash
./scripts/check.sh          # rápido para cambios en service/ (escala a --full si cambia engine/)
./scripts/check.sh --full   # matriz completa + tests de engine + cargo-deny si está instalado
```
