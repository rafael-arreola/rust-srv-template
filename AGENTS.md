## 1. Arquitectura, Fronteras y Escala en `service/src/`

Mantendré `engine/` intacto como motor reutilizable salvo solicitud explícita para modificarlo, y desarrollaré el microservicio únicamente dentro de `service/`. Trataré el código inicial de `service/` como un ejemplo descartable del molde por capas y lo sustituiré por los dominios reales del servicio.

```text
service/src/
├── main.rs        # engine::boot, envs::init, Telemetry, singletons y ServerLauncher
├── envs.rs        # Struct Env en OnceLock<Env> + envs::init() / envs::get()?
├── bootstrap.rs   # Inicialización de índices, ensamblaje DI, seeds y engine::provide!(AppContext => ...)
├── routes.rs      # Mapa único de rutas, reinos de autenticación y cabeceras requeridas
├── models/        # Entidades persistidas, alias *Id, objetos de valor, identidades de auth e invariantes
├── stores/        # Opcional: *Store o *Repository cerrados sobre MongoDB
├── clients/       # Opcional: *Client hacia APIs externas sobre HttpClient o SDK oficial
├── services/      # *Service con reglas de negocio, comandos/resultados propios y orquestación por DI
├── seeds/         # Opcional: datos estáticos para siembra idempotente invocada desde bootstrap.rs
└── http/          # Controladores, *Request/*Query, *Resource cuando aplique y auth.rs (claims/providers/guards)
```

- **`main.rs`, `envs.rs`, `bootstrap.rs`, `routes.rs`**
  - Cargaré configuración en `envs.rs`, iniciaré singletons en `main.rs`, ensamblaré DI y siembra inicial idempotente en `bootstrap.rs`, y montaré rutas y middlewares en `routes.rs`.
  - No leeré `std::env::var` fuera de `engine::env`, no expondré stores, clientes ni proveedores de auth en `AppContext` y dejaré los fallbacks `404`/`405` a `ServerLauncher`.

- **`models/`**
  - Definiré entidades persistidas en singular, alias `*Id`, objetos de valor, identidades/permisos de auth e invariantes usando solo `serde` y tipos puros de `engine` (`Cast`, `UtcDateTime`, `AppError`).
  - No importaré `stores/`, `clients/`, `services/`, `http/`, `bootstrap`, `routes`, `engine::db`, `engine::stores`, `engine::web` ni `validator`.
  - No declararé DTO HTTP (`*Request`, `*Resource`), tipos de ingesta cruda (`Raw*`) ni filtros de consulta (`*Filter`).

- **`stores/`**
  - Encapsularé consultas, filtros tipados (`*Filter`), proyecciones privadas (`#[derive(Deserialize)]`) e índices (`init_indexes`) sobre `crate::models::*`, `Mongo` y `engine::db`, alojando utilidades `pub(crate)` compartidas sobre Mongo en `stores/mod.rs`.
  - No importaré `services/`, `http/`, `clients/`, `engine::web` ni otro módulo hermano de `stores/`.
  - No expondré tipos BSON ni `Collection` en firmas `pub`.

- **`clients/`**
  - Adaptaré proveedores externos usando `Http::get()?` o su SDK oficial con tipos de `crate::models::*`, timeouts explícitos, structs del protocolo remoto privados y errores censurados vía `AppError::censored`.
  - No importaré `stores/`, `services/`, `http/`, `engine::db`, `engine::web` ni otro cliente hermano.
  - No construiré `reqwest::Client` crudo.

- **`services/`**
  - Implementaré reglas de negocio, agregaciones y orquestación en structs `<Nombre>Service` `#[derive(Clone)]` ensamblados vía `new(...)`, junto con sus propios structs de comando o resultado no persistido cuando aporten claridad.
  - No importaré `http/`, `bootstrap`, `routes`, `engine::web` ni `engine::db`, no usaré tipos HTTP (`*Request`, `*Resource`, `*Dto`) y no llamaré `*Store::new(`.

- **`http/`**
  - Declararé `*Request`/`*Query` (`Deserialize + Validate`), `*Resource` cuando el contrato difiera de la entidad, adaptadores de auth (`http/auth.rs` o `http/auth/`) y rutas sobre `Router<AppContext>`.
  - No importaré `stores/`, `clients/`, `engine::db` ni `Mongo::`, no instanciaré servicios sin `State<*Service>` y no usaré `Query<T>`/`Path<T>` crudos ni rutas `:id`.

Escalaré la organización de `service/src/http/` y `service/src/services/` según la complejidad real del microservicio:

- Mantendré cada dominio como un archivo plano (`<dominio>.rs`) por defecto. En `http/<dominio>.rs` seguiré siempre el mismo orden de arriba hacia abajo: `*Query`/`*Request` privados, `*Resource` (solo `Serialize`) si aplica, `pub fn routes()` y handlers privados al final.
- Dividiré un dominio en carpeta `<dominio>/` únicamente cuando acumule suficientes rutas, DTOs o sub-flujos como para perder legibilidad en un solo archivo. En `http/<dominio>/` separaré roles en `mod.rs` (solo montaje de `routes()`), `requests.rs`, `resources.rs` y `handlers.rs` (con visibilidad `pub(super)`), añadiendo un archivo extra solo cuando exista un parser de formato aislado.
- Cuando el microservicio exponga varias superficies con distinta autenticación o audiencia (por ejemplo, panel interno, API pública y workers), agruparé los controladores por reino dentro de `http/` (`http/ui/`, `http/v1/`, `http/tasks/`), dejando `http/auth.rs` (o `http/auth/`) en la raíz de `http/`. Si dos o más controladores comparten proyecciones embebidas o helpers de parseo HTTP, los extraeré a `http/shared.rs` en lugar de duplicarlos.

## 2. Criterios de Diseño entre `models/`, `services/` y `http/`

- Aprovecharé el modelo único del template por defecto: devolveré la entidad directamente en `ApiResponse<Entidad>` o `ApiResponse<QueryResult<Entidad>>` siempre que su forma JSON coincida con el contrato público y no exponga campos sensibles. Crearé un `*Resource` (con `Serialize`, sin `Deserialize`) únicamente cuando deba ocultar o enmascarar secretos, adaptar la estructura para el cliente o combinar datos de varias fuentes.
- En `*Request` y `*Query` usaré directamente tipos de dominio (`*Id`, `Cast`, enums, objetos de valor) cuando el cliente deba enviar valores estrictos, reservando `String` crudo únicamente para entradas que necesiten normalización tolerante o validación especial antes de construir el modelo.
- Cuando un endpoint de listado combine paginación y filtros propios, extraeré `ValidatedQuery(pagination): ValidatedQuery<PaginationQuery>` junto con `ValidatedQuery(filter): ValidatedQuery<MiFiltroQuery>` en el mismo handler. No redeclararé `page`/`limit`/`skip` a mano ni usaré `#[serde(flatten)]` sobre `PaginationQuery`, porque `serde_urlencoded` falla al deserializar campos numéricos aplanados.
- Mantendré `http/` como un adaptador delgado: extraerá parámetros, validará sintaxis, delegará al `*Service` y proyectará la respuesta. Toda agregación, conteo, cruce de colecciones o regla condicional de negocio vivirá en `services/`.
- Cuando un método de `services/` necesite un grupo cohesivo de parámetros que haga larga la firma o devuelva una vista agregada no persistida, declararé un struct de comando o de resultado en el propio módulo de `services/` en lugar de contaminar `models/` o silenciar `clippy::too_many_arguments`.

## 3. Contratos de Integración con `engine`

- Ajustaré las features de `engine` en `service/Cargo.toml` a las capacidades que realmente use el servicio: aprovecharé `default = ["auth", "mongo", "redis"]`, usaré `default-features = false` para elegir un subconjunto, y activaré `uuid` (`Cast<String, Uuid>` con `new_v7()`) o `multipart` (`ValidatedMultipart<T>`, añadiendo `axum_typed_multipart` en `service/Cargo.toml` cuando derive `TryFromMultipart`) solo si lo requiero.
- Cargaré `OnceLock<Env>` en `envs::init()` con `engine::env::{load_dotenv, required, or, optional}` y lo consultaré con `envs::get()?` (`AppResult<&'static Env>`), teniendo en cuenta que los parsers sin signo (`u16`, `u32`, `u64`, `usize`) exigen valores mayores a `0` y `Vec<String>` separa por comas sin elementos vacíos.
- Usaré `Cast<String, Db>` (`ObjectId`, `FlexibleId`, `Uuid`, `i64`, `i32`, `u64`) únicamente cuando la representación JSON (`String`) difiera del tipo nativo en base de datos; cuando coincidan usaré el tipo nativo directo.
- En `models/` aplicaré `#[serde(default, skip_serializing_if = "Option::is_none")]` en campos opcionales de entidades para no persistir valores `null` innecesarios en MongoDB y tolerar campos ausentes al leer.
- Tengo prohibido usar `#[serde(skip_serializing)]` en campos sensibles que deban persistirse en MongoDB, porque `encode_entity` depende de `Serialize` y los omitiría al guardar. Excluiré o enmascararé esos campos en la respuesta HTTP mediante un `*Resource` en `http/`, e implementaré `fmt::Debug` manual redactando secretos en `Env`, configuraciones de clientes y entidades con credenciales.
- En `stores/` abriré la colección con lectura en primario mediante `Mongo::collection("<nombre>")?` en `new()`, usaré `Mongo::db()?` cuando necesite sesiones/transacciones (`start_session()`) y usaré las variantes `_named` cuando existan múltiples bases. Si una ruta de lectura tolera consistencia eventual, abriré la colección con `ReadPreference::SecondaryPreferred` desde `Mongo::db()?` mediante un helper `pub(crate)` en `stores/mod.rs`.
- Persistiré entidades con `encode_entity` y `decode_entity` (que traducen `id` <-> `_id` y el formato BSON de `Cast` y `UtcDateTime`), paginaré con `engine::db::paginate` y convertiré `Cast` o `UtcDateTime` con `.to_bson()` (`BsonExt`) dentro de cualquier `doc!` manual para no comparar contra strings crudos. En toda proyección parcial decodificada con `decode_entity` declararé el identificador como `id` sin `#[serde(rename = "_id")]`, porque `decode_entity` renombra `_id` a `id` antes de deserializar:

```rust
// Ejemplo ilustrativo
let doc = self.col.find_one(doc! { "_id": id.to_bson()? }).await?;
doc.map(decode_entity).transpose()
```

- En `stores/` escaparé cualquier término dinámico para `$regex` con `engine::db::escape_regex`, traduciré violaciones de unicidad con `engine::db::is_duplicate_key` a un `AppError::already_exists` de dominio, e ignoraré los errores de MongoDB `26` (`NamespaceNotFound`) y `27` (`IndexNotFound`) al retirar índices obsoletos en `init_indexes()`.
- Gestionaré caché opcional con `Redis::remember(&["prefijo", id], ttl_secs, || async { ... })` y `Redis::invalidate(&["prefijo", id])`; si desactivo la feature `redis` y el servicio requiere caché local, la encapsularé dentro del `*Service` responsable con capacidad acotada y TTL estricto.
- Ajustaré timeouts HTTP externos distintos al default de `10s` con `.timeout(...)` en la petición o `Http::init_named_with_timeout` en `main.rs`, y ajustaré límites globales distintos a los defaults de `ServerLauncher` (`30s` de timeout y `32 MiB` de cuerpo) con `.with_request_timeout(...)` y `.with_body_limit(...)`.
- Mantendré la separación entre los andamios de `engine::web::auth` (`JwksConfig`, `JwksVerifier::verify::<C>`, `AuthProvider`, `TokenAuthProvider<I>`, `Auth<I>`, `AuthGuard`, `RouterAuthExt`, `RouterGuardExt`) y las reglas del microservicio:
  - Declararé mis tipos de identidad y permisos puros en `service/src/models/auth.rs` (sin dependencias de `engine::web`, reutilizables en `services/`), y mis structs de claims del IdP, implementaciones de `AuthProvider` y reglas `AuthGuard` en `service/src/http/auth.rs` (o `service/src/http/auth/` si existen múltiples conectores).
  - Inicializaré proveedores asíncronos (como `JwksVerifier::new(config).await?`) en `main.rs` o en un `routes::build` `async`, sin guardar proveedores de auth ni clientes HTTP en `AppContext` (`bootstrap.rs`).
- Cuando proteja rutas en `routes.rs`, aplicaré la extensión correspondiente sobre `Router<AppContext>` y extraeré en el handler únicamente lo que necesite:
  - Aplicaré `.with_bearer_auth(provider)` o `.with_header_auth(header, provider)` (con `AuthProvider` propio sobre `JwksVerifier` o `TokenAuthProvider`) para inyectar y extraer `Auth<MiIdentidad>`.
  - Aplicaré `.with_relay_auth(provider)` cuando además necesite extraer `DelegatedCredential` con el Bearer original para reenviarlo a otra API.
  - Aplicaré `.with_task_auth(secret)` en endpoints internos consumidos por colas o workers con Bearer estático (`Auth<TaskAuth>`), y `.require_header::<T>(header)` (`T: TryFrom<&str, Error = AppError>`) para extraer `Extension<T>`.
  - Aplicaré autorización de negocio mediante `RouterGuardExt`: `.guard(mi_guard)` (`AuthGuard` que recibe `&MiIdentidad` y `&RequestParts`) o `.require(|id: &MiIdentidad| ...)` para predicados en línea; si dos métodos HTTP en la misma ruta exigen guardas distintas, declararé cada verbo en su propio `Router` y los uniré con `.merge(...)` para que la capa de uno no afecte al otro.
  - Respetaré el orden de ejecución de capas de Axum (la capa encadenada al final corre primero): aplicaré `.with_bearer_auth`, `.with_header_auth`, `.with_relay_auth` o `.with_task_auth` por fuera de cualquier `.guard(...)` o `.require(...)`, y encadenaré `.require_header::<T>` después de cualquier `.guard(...)` que lea `T` desde `RequestParts`.

## 4. Contratos HTTP, Errores, Concurrencia y Verificación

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

- Mantendré una semántica consistente en `AppError`: usaré `invalid` o `bad_request` (`400`) para entradas mal formadas, `not_found` (`404`) para recursos ausentes, `already_exists` (`409`) para colisiones o unicidad, `business_rule` (`422`) para invariantes de dominio, `unauthorized`/`forbidden` (`401`/`403`) para identidad y permisos, y `external_service`/`timeout`/`censored`/`internal` para fallos técnicos o de proveedores. Dejaré en `cause` y `details` solo mensajes seguros y accionables para el cliente, ocultaré detalles internos con `.with_internal(...)` y registraré contexto entre capas con `.trace(...)` o `.trace_here()`.
- Anotaré toda función `async` en `stores/`, `clients/`, `services/` y handlers de `http/` con `#[tracing::instrument(skip_all)]`, registrando solo identificadores seguros en `fields(...)`.
- Documentaré en español con Rustdoc estándar (`///`, encima de cualquier atributo como `#[tracing::instrument]`) toda función pública en `stores/`, `clients/` y `services/`, así como cada handler en `http/`. Abriré cada bloque con una oración breve de resumen seguida de las secciones `# Parámetros` (cuando reciba argumentos distintos a `&self`, listando cada parámetro entre backticks), `# Retorno` (indicando el valor devuelto o el estatus y respuesta HTTP en handlers) y `# Errores` (cuando retorne `AppResult<T>` con fallos relevantes):

```rust
// Ejemplo ilustrativo
/// Crea un elemento nuevo validando que su código no esté registrado.
///
/// # Parámetros
/// - `name`: nombre visible del elemento.
/// - `code`: código único de negocio.
///
/// # Retorno
/// Devuelve la entidad `Item` persistida.
///
/// # Errores
/// Retorna `AppError::already_exists` si `code` ya existe o `AppError::invalid` si incumple invariantes.
```
- Respetaré los lints estrictos de `[workspace.lints]` en `Cargo.toml` usando `.get()`/`.first()`, `From`/`TryFrom`, aritmética `checked_*`/`saturating_*` y propagación con `?`. Tengo prohibido añadir `#[allow(...)]` o `#[expect(...)]` para evadir lints del workspace.
- No usaré `tokio::spawn` en `service/src/`, porque Cloud Run congela la CPU al terminar el request HTTP. Para trabajo concurrente acotado dentro del mismo request usaré `tokio::try_join!` o ejecución en la misma tarea esperada antes de responder, y delegaré trabajo diferido a colas externas hacia rutas con `.with_task_auth(secret)`.
- Nunca propondré ni generaré pruebas (`tests` unitarios o de integración) a menos que el usuario lo solicite de forma explícita.

Ejecutaré en orden estas compuertas obligatorias tras modificar código:

1. Ejecutaré `cargo fmt --all --check` para verificar el formato del workspace.
2. Ejecutaré `cargo clippy -p service -- -D warnings` cuando modifique únicamente `service/`; si modifiqué `engine/`, ejecutaré `cargo clippy --workspace --all-targets -- -D warnings` (sumando `-p engine --no-default-features` y `-p engine --all-features`) junto con `cargo test -p engine --all-features` y `cargo test -p engine --no-default-features`.
