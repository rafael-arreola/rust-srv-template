## 1. Arquitectura y Fronteras de Capas

Mantendré `engine/` intacto como motor reutilizable salvo solicitud explícita para modificarlo, y desarrollaré el microservicio únicamente dentro de `service/`. Trataré el código inicial de `service/` como un ejemplo descartable del molde por capas y lo sustituiré por los dominios reales del usuario.

Organizaré cada dominio en `service/src/` como un archivo plano por defecto, y solo lo dividiré en `<dominio>/mod.rs` cuando agrupe varios sub-flujos o subestructuras cohesivas:

```text
service/src/
├── main.rs        # engine::boot, envs::init, Telemetry, singletons y ServerLauncher
├── envs.rs        # Struct Env en OnceLock<Env> + envs::init() / envs::get()?
├── bootstrap.rs   # Inicialización de índices, ensamblaje DI y engine::provide!(AppContext => ...)
├── routes.rs      # Árbol de rutas (/api/v1) y middlewares de autenticación o cabeceras
├── models/        # Entidades, alias *Id, objetos de valor, identidades de dominio e invariantes
├── stores/        # Opcional: *Store o *Repository cerrados sobre Mongo
├── clients/       # Opcional: *Client hacia APIs externas sobre HttpClient
├── services/      # *Service con reglas de negocio y orquestación por DI
└── http/          # *Request, *Resource opcional, auth.rs (claims/providers/guards) y handlers con ApiResponse
```

| Capa en `service/src/`                            | Responsabilidad que mantendré                                                                                                                                   | Límites y dependencias que tengo prohibidos                                                                                                                     |
| :------------------------------------------------ | :-------------------------------------------------------------------------------------------------------------------------------------------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `main.rs`, `envs.rs`, `bootstrap.rs`, `routes.rs` | Cargaré variables en `envs.rs`, iniciaré singletons en `main.rs`, inyectaré dependencias en `bootstrap.rs` y montaré rutas/reinos en `routes.rs`.               | No leeré `std::env::var` fuera de `engine::env`, no expondré stores ni clientes en `AppContext` y dejaré los fallbacks `404`/`405` a `ServerLauncher`.          |
| `models/`                                         | Definiré entidades en singular, alias `*Id`, objetos de valor, identidades/permisos de auth e invariantes usando solo `serde` y tipos puros de `engine` (`Cast`, `UtcDateTime`, `AppError`). | No importaré `stores/`, `clients/`, `services/`, `http/`, `bootstrap`, `routes`, `engine::db`, `engine::stores`, `engine::web` ni `validator`.                  |
| `stores/`                                         | Encapsularé consultas e índices (`init_indexes`) sobre `crate::models::*`, `Mongo` y `engine::db`.                                                              | No importaré `services/`, `http/`, `clients/`, `engine::web` ni otro módulo hermano de `stores/`, y no expondré tipos BSON ni `Collection` en firmas `pub`.     |
| `clients/`                                        | Adaptaré proveedores HTTP externos usando `Http::get()?` y tipos de `crate::models::*`, manteniendo privados los structs del protocolo remoto.                  | No importaré `stores/`, `services/`, `http/`, `engine::db`, `engine::web` ni otro cliente hermano, y no construiré `reqwest::Client` crudo.                     |
| `services/`                                       | Implementaré lógica de negocio en structs `<Nombre>Service` `#[derive(Clone)]` recibiendo stores, clientes y otros servicios por constructor en `new(...)`.     | No importaré `http/`, `bootstrap`, `routes`, `engine::web` ni `engine::db`, no usaré tipos HTTP (`*Request`, `*Resource`, `*Dto`) y no llamaré `*Store::new(`.  |
| `http/`                                           | Declararé `*Request` (`Deserialize + Validate`), `*Resource` opcional, adaptadores de auth (`http/auth.rs` o `http/auth/`) y `pub fn routes() -> Router<AppContext>`, desarmando DTO hacia modelos o primitivas. | No importaré `stores/`, `clients/`, `engine::db` ni `Mongo::`, no instanciaré servicios sin `State<*Service>` y no usaré `Query<T>`/`Path<T>` crudos ni `:id`. |

## 2. Contratos de Integración con engine

- Ajustaré las features de `engine` en `service/Cargo.toml` a lo que use el servicio: aprovecharé `default = ["auth", "mongo", "redis"]`, usaré `default-features = false` para elegir un subconjunto, y activaré `uuid` (`Cast<String, Uuid>` con `new_v7()`) o `multipart` (`ValidatedMultipart<T>`, añadiendo `axum_typed_multipart` en `service/Cargo.toml` cuando derive `TryFromMultipart`) solo si se requieren.
- Cargaré `OnceLock<Env>` en `envs::init()` con `engine::env::{load_dotenv, required, or, optional}` y lo consultaré con `envs::get()?` (`AppResult<&'static Env>`), teniendo en cuenta que los parsers sin signo (`u16`, `u32`, `u64`, `usize`) exigen valores mayores a `0` y `Vec<String>` separa por comas sin elementos vacíos.
- Usaré `Cast<String, Db>` (`ObjectId`, `FlexibleId`, `Uuid`, `i64`, `i32`, `u64`) únicamente cuando la representación JSON (`String`) difiera del tipo nativo en base de datos; cuando coincidan usaré el tipo nativo directo.
- En `stores/` obtendré la colección con lectura en primario mediante `Mongo::collection("<nombre>")?` en `new()` (o `Mongo::db()?` y variantes `_named` para sesiones o bases secundarias), persistiré entidades con `encode_entity` y `decode_entity` (que traducen `id` <-> `_id` y el formato BSON de `Cast` y `UtcDateTime`), paginaré con `engine::db::paginate` y convertiré `Cast` o `UtcDateTime` con `.to_bson()` (`BsonExt`) dentro de cualquier `doc!` manual para no comparar contra strings crudos:

```rust
// Ejemplo ilustrativo
let doc = self.col.find_one(doc! { "_id": id.to_bson()? }).await?;
doc.map(decode_entity).transpose()
```

- Gestionaré caché opcional con `Redis::remember(&["prefijo", id], ttl_secs, || async { ... })` y `Redis::invalidate(&["prefijo", id])`, y ajustaré timeouts HTTP externos distintos al default de `10s` con `.timeout(...)` en la petición o `Http::init_named_with_timeout` en `main.rs`.
- Mantendré la separación entre andamios de `engine::web::auth` (`JwksConfig`, `JwksVerifier::verify::<C>`, `AuthProvider`, `TokenAuthProvider<I>`, `Auth<I>`, `AuthGuard`, `RouterAuthExt`, `RouterGuardExt`) y reglas del microservicio:
  - Declararé mis tipos de identidad y permisos puros en `service/src/models/auth.rs` (sin dependencias de `engine::web`, reutilizables en `services/`), y mis structs de claims del IdP, implementaciones de `AuthProvider` y reglas `AuthGuard` en `service/src/http/auth.rs` (o `service/src/http/auth/` si hay múltiples conectores).
  - Inicializaré proveedores asíncronos (como `JwksVerifier::new(config).await?`) en `main.rs` o en un `routes::build` `async`, sin guardar proveedores de auth ni clientes HTTP en `AppContext` (`bootstrap.rs`).
- Cuando proteja rutas en `routes.rs`, aplicaré la extensión correspondiente sobre `Router<AppContext>` y extraeré en el handler únicamente lo que necesite:
  - Aplicaré `.with_bearer_auth(provider)` o `.with_header_auth(header, provider)` (con `AuthProvider` propio sobre `JwksVerifier` o `TokenAuthProvider`) para inyectar y extraer `Auth<MiIdentidad>`.
  - Aplicaré `.with_relay_auth(provider)` cuando además necesite extraer `DelegatedCredential` con el Bearer original para reenviarlo a otra API.
  - Aplicaré `.with_task_auth(secret)` en endpoints internos consumidos por colas o workers con Bearer estático (`Auth<TaskAuth>`), y `.require_header::<T>(header)` (`T: TryFrom<&str, Error = AppError>`) para extraer `Extension<T>`.
  - Aplicaré autorización de negocio mediante `RouterGuardExt`: `.guard(mi_guard)` (`AuthGuard` que recibe `&MiIdentidad` y `&RequestParts`) o `.require(|id: &MiIdentidad| ...)` para predicados en línea; si dos métodos HTTP en la misma ruta exigen guardas distintas, declararé cada verbo en su propio `Router` y los uniré con `.merge(...)` para que la capa de uno no afecte al otro.

## 3. Contratos HTTP, Errores y Verificación

- Validaré entradas en `http/` con `ValidatedBody`, `ValidatedBodyWithRaw`, `ValidatedQuery`, `ValidatedMultipart` y `PathParam` sobre rutas `{id}`, y responderé siempre con el sobre JSON `{ trace_id, data }` mediante `ApiResponse::ok` (`200`), `ApiResponse::created` (`201`), `ApiResponse::with_status`, `ApiResponse::empty` (sin `data`), `StatusCode::NO_CONTENT` (`204` sin cuerpo) o `FileResponse` (descarga binaria directa con `x-trace-id`):

```rust
// Ejemplo ilustrativo
#[tracing::instrument(skip_all)]
async fn create_item(
    State(items): State<ItemService>,
    ValidatedBody(req): ValidatedBody<CreateItemRequest>,
) -> AppResult<ApiResponse<Item>> {
    Ok(ApiResponse::created(items.create(req.name, req.code).await?))
}
```

- En `AppError` dejaré en `cause` y `details` solo mensajes seguros y accionables para el cliente, ocultaré errores internos de drivers o proveedores con `.with_internal(...)`, `AppError::internal` o `AppError::censored`, y añadiré contexto entre capas con `.trace(...)`.
- Anotaré toda función `async` en `stores/`, `clients/`, `services/` y handlers de `http/` con `#[tracing::instrument(skip_all)]` registrando solo identificadores seguros en `fields(...)`.
- No usaré `tokio::spawn` en `service/src/`, porque Cloud Run congela la CPU al terminar el request HTTP; ejecutaré el trabajo en línea o lo delegaré a colas externas hacia rutas con `.with_task_auth(secret)`.
- Nunca propondré ni generaré pruebas (`tests` unitarios o de integración) a menos que el usuario lo solicite de forma explícita.

Ejecutaré en orden estas compuertas obligatorias tras modificar código:

1. Ejecutaré `cargo fmt --all --check` para verificar el formato del workspace.
2. Ejecutaré `cargo clippy -p service -- -D warnings` cuando modifique únicamente `service/`; si modifiqué `engine/`, ejecutaré `cargo clippy --workspace --all-targets -- -D warnings` (sumando `-p engine --no-default-features` y `-p engine --all-features`) junto con `cargo test -p engine --all-features` y `cargo test -p engine --no-default-features`.
