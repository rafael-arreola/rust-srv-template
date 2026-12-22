## 1. Arquitectura, Fronteras y Orden en `service/src/`

Mantendré `engine/` intacto como motor reutilizable salvo solicitud explícita para modificarlo, y desarrollaré el microservicio únicamente dentro de `service/`. Trataré el código inicial de `service/` como un ejemplo descartable del molde por capas y lo sustituiré por los dominios reales del servicio.

```text
service/src/
├── main.rs        # engine::boot, envs::init, Telemetry, conexiones (MongoDb/HttpClient/RedisProvider) y ServerLauncher
├── envs.rs        # Struct Env en OnceLock<Env>, constante USER_AGENT y envs::init() / envs::get()?
├── bootstrap.rs   # Inicialización de índices, ensamblaje DI, seeds y engine::provide!(AppContext => ...)
├── routes.rs      # Mapa único de rutas, reinos de autenticación y cabeceras requeridas
├── models/        # Entidades persistidas, newtypes *Id, objetos de valor, identidades de auth e invariantes
├── stores/        # Opcional: *Store o *Repository sobre Collection<T> nativo del driver
├── clients/       # Opcional: *Client hacia APIs externas sobre HttpClient o SDK oficial
├── services/      # *Service con reglas de negocio, comandos/resultados propios y orquestación por DI
├── seeds/         # Opcional: datos estáticos para siembra idempotente invocada desde bootstrap.rs
└── http/          # Controladores, *Request/*Query, *Resource cuando aplique y auth.rs (claims/providers/guards)
```

- **`main.rs`, `envs.rs`, `bootstrap.rs`, `routes.rs`**
  - Cargaré configuración y validaciones fail-fast en `envs.rs`, construiré conexiones y clientes en `main.rs`, ensamblaré DI y siembra inicial idempotente en `bootstrap.rs`, y montaré rutas y middlewares en `routes.rs`.
  - No leeré `std::env::var` fuera de `engine::env`, no expondré stores, clientes ni proveedores de auth en `AppContext`, y dejaré `/healthz` y fallbacks `404`/`405` a `ServerLauncher`.

- **`models/`**
  - Definiré entidades persistidas en singular, newtypes `*Id`, objetos de valor, identidades/permisos de auth e invariantes usando solo `serde`, `time` cuando necesite aritmética de calendario o duraciones, y tipos puros de `engine` (`Cast`, `UtcDateTime`, `AppError`).
  - No importaré `stores/`, `clients/`, `services/`, `http/`, `bootstrap`, `routes`, `engine::db`, `engine::stores`, `engine::web` ni `validator`.
  - No declararé DTO HTTP (`*Request`, `*Resource`), tipos de ingesta cruda (`Raw*`), vistas compuestas de consulta ni filtros (`*Filter`).

- **`stores/`**
  - Encapsularé consultas, pipelines de agregación (`$lookup`), filtros tipados (`*Filter`), proyecciones privadas (`#[derive(Deserialize)]`) e índices (`init_indexes`) sobre `crate::models::*`, `MongoDb` y `engine::db`, alojando utilidades `pub(crate)` compartidas en `stores/mod.rs`.
  - No importaré `services/`, `http/`, `clients/`, `engine::web` ni otro módulo hermano de `stores/`.
  - No expondré tipos BSON ni `Collection` en firmas `pub`, ni alojaré caché en memoria dentro de un store.

- **`clients/`**
  - Adaptaré proveedores externos usando `HttpClient` o su SDK oficial con tipos de `crate::models::*`, timeouts explícitos, structs del protocolo remoto privados y errores censurados vía `engine::net::map_client_error` y `AppError::censored`.
  - No importaré `stores/`, `services/`, `http/`, `engine::db`, `engine::web` ni otro cliente hermano.
  - No construiré `reqwest::Client` crudo.

- **`services/`**
  - Implementaré reglas de negocio, agregaciones, caché local y orquestación en structs `<Nombre>Service` `#[derive(Clone)]` ensamblados vía `new(...)`, junto con sus propios structs de comando o resultado no persistido cuando aporten claridad.
  - No importaré `http/`, `bootstrap`, `routes`, `engine::web` ni `engine::db`, no usaré tipos HTTP (`*Request`, `*Resource`, `*Dto`) y no llamaré `*Store::new(`.

- **`http/`**
  - Declararé `*Request`/`*Query` (`Deserialize + Validate`), `*Resource` cuando el contrato difiera de la entidad, adaptadores de auth (`http/auth.rs` o `http/auth/`) y rutas sobre `Router<AppContext>`.
  - No importaré `stores/`, `clients/`, `engine::db` ni `MongoDb`, no instanciaré servicios sin `State<*Service>` y no usaré `Query<T>`/`Path<T>` crudos ni rutas `:id`.

Escalaré la estructura de `service/src/` solo cuando el volumen real lo justifique, manteniendo un orden interno predecible de arriba hacia abajo:

- Mantendré cada dominio como un archivo plano (`<dominio>.rs`) por defecto y reexportaré en el `mod.rs` de la capa solo los símbolos que consuman otras capas.
- Dividiré un dominio en carpeta `<dominio>/` solo cuando el archivo supere ~300 líneas o agrupe dos o más sub-flujos independientes, nunca fragmentando un mismo agregado en micro-archivos.
- En `http/<dominio>/` separaré roles en `mod.rs` (solo montaje de `routes()`), `requests.rs`, `resources.rs` y `handlers.rs` (con visibilidad `pub(super)`), añadiendo un archivo extra solo cuando exista un parser de formato aislado; en `services/<dominio>/` o `stores/<dominio>/` agruparé por etapa, operación o familia de consultas/mutaciones.
- Cuando el servicio exponga varias superficies con distinta autenticación o audiencia (por ejemplo, panel interno, API pública y workers), agruparé los controladores por reino dentro de `http/` (`http/ui/`, `http/v1/`, `http/tasks/`), dejando `http/auth.rs` (o `http/auth/`) en la raíz de `http/`.
- Si dos o más controladores comparten proyecciones embebidas o helpers de parseo HTTP, los extraeré a `http/shared.rs` en lugar de duplicarlos.
- Seguiré un orden descendente uniforme dentro de cada archivo:
  - En `models/`: constantes, newtypes `*Id`, enums y tipos anidados, entidad principal e `impl`.
  - En `stores/`: `const COL`, proyecciones privadas y `*Filter`, struct `*Store`, `new(db)`, `init_indexes()`, lecturas, escrituras y helpers privados.
  - En `services/`: structs de comando/resultado propios, struct `*Service`, `new(...)`, métodos `pub async` y helpers privados.
  - En `http/`: `*Query`/`*Request` privados, `*Resource` (solo `Serialize`) si aplica, `pub fn routes()` y handlers privados.

## 2. Flujo de Implementación y Diseño Pragmático

- Construiré cada funcionalidad de adentro hacia afuera para fijar tipos antes de cablear bordes: primero `models/` (IDs, entidades e invariantes), luego `stores/` y `clients/` (consultas, índices y adaptadores), después `services/` (reglas y orquestación) y al final `http/`, `bootstrap.rs` y `routes.rs`.
- Escribiré flujo plano y lineal con guardas tempranas (`let ... else` y `?`), validando todas las precondiciones antes de ejecutar cualquier escritura.
- Preferiré tablas o mapeos declarativos antes que cadenas largas de `if/else` o `match` repetitivos.
- Evitaré código especulativo: no crearé traits para una sola implementación ni endpoints, métodos, variantes de `enum` o structs puente sin un consumidor real.
- Extraeré helpers privados únicamente cuando reduzcan complejidad cognitiva real o eliminen duplicación efectiva.
- Aprovecharé el modelo único por defecto devolviendo la entidad directa en `ApiResponse<Entidad>` o `ApiResponse<QueryResult<Entidad>>` cuando su forma JSON coincida con el contrato público y no exponga campos sensibles.
- Crearé un `*Resource` (con `Serialize`, sin `Deserialize`) únicamente cuando deba ocultar o enmascarar secretos/PII, adaptar la estructura para el cliente o combinar datos de varias fuentes.
- En `*Request` y `*Query` usaré tipos de dominio (`*Id`, `Cast`, enums, objetos de valor) para entradas estrictas, reservando `String` crudo para entradas que requieran normalización tolerante o validación especial antes de construir el modelo.
- En `validator`, derivaré también `Serialize` en los elementos de cualquier `Vec<T>` que use `#[validate(length(...))]`, porque `ValidationError::add_param` lo exige al compilar.
- Cuando un listado combine paginación y filtros propios, extraeré `ValidatedQuery(pagination): ValidatedQuery<PaginationQuery>` junto con `ValidatedQuery(filter): ValidatedQuery<MiFiltroQuery>` en el mismo handler; no redeclararé `page`/`limit`/`skip` ni usaré `#[serde(flatten)]` sobre `PaginationQuery`, porque `serde_urlencoded` falla al deserializar campos numéricos aplanados.
- Mantendré `http/` como un adaptador delgado que extrae, valida sintaxis, delega al `*Service` y proyecta la respuesta; toda agregación, conteo, cruce de colecciones o regla de negocio vivirá en `services/`.
- Inyectaré el reloj (`UtcDateTime::now()`) desde `services/` hacia los constructores y mutadores de `models/` para mantener el dominio puro y determinista.
- Declararé structs de comando o resultado dentro del propio módulo de `services/` cuando un método necesite muchos parámetros cohesivos o devuelva una vista agregada no persistida, sin contaminar `models/`.
- Antes de paralelizar llamadas en un bucle, deduplicaré y agruparé claves para resolver con una consulta batch (`$in`, `$lookup` o llamada masiva al proveedor).
- Cuando requiera concurrencia dentro de un mismo request, usaré `tokio::try_join!` para llamadas fijas o `futures::stream::iter(...).map(...).buffered(n)` / `.try_buffered(n)` para concurrencia acotada (esperada en la misma tarea antes de responder).
- Tengo prohibido usar `tokio::spawn` en `service/src/`, porque Cloud Run congela la CPU al terminar el request HTTP; delegaré trabajo diferido o masivo hacia colas externas que invoquen rutas con `.with_task_auth(secret)`.
- En operaciones por lotes, usaré `.try_buffered(n)` cuando el fallo de un elemento deba abortar el lote y `.buffered(n)` devolviendo resultados estructurados por ítem cuando el contrato permita fallos parciales.

## 3. Contratos con `engine`, Datos y Seguridad

- Ajustaré las features de `engine` en `service/Cargo.toml` a lo que realmente use el servicio: `default = ["auth", "mongo"]` deja `redis`, `uuid` (`Cast<Uuid>` con `new_v7()`) y `multipart` (`ValidatedMultipart<T>`, añadiendo `axum_typed_multipart` en `service/Cargo.toml` cuando derive `TryFromMultipart`) como opt-in.
- Consumiré directamente en `service/` los crates core del ecosistema Rust mediante `.workspace = true` (`tokio`, `futures`, `serde`, `serde_json`, `time`, `bytes`, `tracing`, `validator`, `uuid`) en lugar de reimplementar sus primitivas.
- Tengo prohibido añadir en `service/Cargo.toml` crates de infraestructura gobernados por `engine` (`axum`, `tower`, `tower-http`, `mongodb`, `bson`, `reqwest`, `reqwest-middleware`, `reqwest-tracing`, `redis`, `jsonwebtoken`, `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-gcloud-trace`, `tracing-opentelemetry`, `tracing-subscriber`, `dotenvy`); los consumiré únicamente a través de `engine`.
- Añadiré crates de dominio o SDKs externos solo ante una necesidad real y encapsularé los SDKs dentro de `clients/`; para Google Cloud consultaré la referencia oficial de Rust (`https://docs.cloud.google.com/rust/docs/reference?hl=es-419`) y usaré los crates oficiales `google-cloud-*` en lugar de wrappers de terceros.
- Cargaré `OnceLock<Env>` en `envs::init()` con `engine::env::{load_dotenv, required, or, optional}` y lo consultaré con `envs::get()?`, dejando `CORS_ORIGINS` en `*` permisivo por defecto para restringirlo por variable de entorno cuando el servicio lo requiera; los parsers sin signo (`u16`, `u32`, `u64`, `usize`) exigen valores mayores a `0` y `Vec<String>` separa por comas sin elementos vacíos.
- Declararé en `envs.rs` la constante `USER_AGENT` y la pasaré a `HttpClient::with_user_agent`, `HttpClient::with_timeout` o `HttpClient::with_timeout_no_redirect` para toda petición saliente.
- Usaré `Cast<Db>` (`ObjectId`, `FlexibleId`, `Uuid`, `i64`) únicamente cuando la representación JSON (`String`) difiera del tipo nativo en BD; cuando coincidan usaré el tipo nativo o un newtype propio en `models/`.
- Declararé cada identificador de dominio con `engine::define_id!(pub MiId => ...)` para tipos generables (`ObjectId`, `Uuid`) o `engine::define_id!(pub MiId => ..., manual)` para tipos no generables (`FlexibleId`, `i64`), nunca con `type` aliases, para impedir mezclar IDs distintos en compilación.
- En `models/` aplicaré `#[serde(default, skip_serializing_if = "Option::is_none")]` en campos opcionales de entidades para no persistir `null` innecesarios en MongoDB y tolerar campos ausentes; cuando exista borrado lógico incluiré `deleted_at: Option<UtcDateTime>` filtrando `"deleted_at": null` en lecturas activas.
- En entidades de MongoDB usaré `#[serde(rename = "_id")]` en el campo identificador para mantener `_id` uniforme en BSON y JSON, aprovechando la adaptación automática de `Cast` y `UtcDateTime` vía `serde::is_human_readable()`.
- Tengo prohibido usar `#[serde(skip_serializing)]` en campos sensibles que deban persistirse en MongoDB, porque `Collection<T>` depende de `Serialize` y los omitiría al guardar; ocultaré secretos y PII en HTTP mediante un `*Resource` e implementaré `fmt::Debug` manual redactando credenciales en `Env`, configuraciones de clientes y entidades con secretos.
- En `stores/` usaré `Collection<T>` nativo del driver recibiendo `&MongoDb` en `new(db: &MongoDb)` (infalible) mediante `db.collection::<T>("<nombre>")` (lectura en primario) o `db.secondary_collection::<T>("<nombre>")` (consistencia eventual), conectando en `main.rs` con `MongoDb::connect(&env.mongo_url, &env.mongo_db, &env.service_name)` y usando `db.start_session()` para transacciones.
- Para proyecciones y agregaciones usaré `.clone_with_type::<P>()` o `.aggregate(pipeline).with_type::<P>()` y nunca `bson::serialize_to_document` / `deserialize_from_document` sobre entidades con `Cast` o `UtcDateTime`, porque en `bson 3` reportan `is_human_readable() == true` por defecto.
- En `doc!` manuales convertiré siempre `Cast` o `UtcDateTime` con `.to_bson()` (`BsonExt`) para no comparar contra strings crudos.
- En `stores/` reutilizaré los helpers puros de `engine::db` (`paginate(&col, ...)`, `drop_index_if_exists`, `drop_mismatched_index`, `escape_regex`, `is_duplicate_key`) sin envolver el driver.
- Nombraré explícitamente cada índice en `init_indexes()` (omitiendo índices en colecciones estrictamente append-only sin consultas), incluiré `_id` como desempate en ordenamientos paginados, acotaré lecturas evitando `.try_collect()` sin límite en conjuntos grandes y traduciré violaciones de unicidad con `is_duplicate_key(&err)` a un error o resultado idempotente de dominio.
- Gestionaré caché opcional con `RedisProvider::connect(&url, &prefix)` al activar la feature `redis`, pasándolo explícitamente al `*Service` responsable para usar `.remember(&["prefijo", id], ttl_secs, || async { ... })` y `.del_parts(&["prefijo", id])`; sin `redis`, encapsularé la caché local dentro del `*Service` con capacidad acotada y TTL estricto.
- Aprovecharé los defaults de `HttpClient` (`10s` de timeout y `connect_timeout`, `30s` de `pool_idle_timeout` y `tcp_keepalive`, y sanitización de URL vía `without_url`), clasificaré errores de transporte con `engine::net::map_client_error` (`504` timeout y `502` red/servicio) y usaré `HttpClient::with_timeout_no_redirect` (bloqueando además rangos privados) cuando una URL externa sea dinámica para mitigar SSRF.
- Ajustaré límites distintos a los defaults de `ServerLauncher` (`30s` de timeout, `2 MiB` de cuerpo, `8s` de drain y `GET /healthz` activo) con `.with_request_timeout(...)`, `.with_body_limit(...)`, `.with_drain_timeout(...)` y `.with_health_check(...)`.
- Mantendré separados los andamios de `engine::web::auth` (`JwksConfig`, `JwksVerifier::verify::<C>`, `AuthProvider`, `TokenAuthProvider<I>`, `Auth<I>`, `AuthGuard`, `RouterAuthExt`, `RouterGuardExt`) de las reglas del servicio:
  - Declararé identidades y permisos puros en `service/src/models/auth.rs`, y los claims del IdP, implementaciones de `AuthProvider` y reglas `AuthGuard` en `service/src/http/auth.rs` (o `service/src/http/auth/`).
  - Al validar allowlists de clientes en JWT, exigiré una lista no vacía y nunca haré fallback a `sub` para resolver `client_id`.
  - Inicializaré proveedores asíncronos (`JwksVerifier::new(config, http.clone()).await?`) en `main.rs` o `routes::build`, nunca dentro de `AppContext`.
  - En `routes.rs` aplicaré `.with_bearer_auth`, `.with_header_auth`, `.with_relay_auth` (cuando requiera `DelegatedCredential`), `.with_task_auth`, `.require_header::<T>` (`Extension<T>`) y `.guard(...)`/`.require(...)`, separando en `Router` distintos unidos con `.merge(...)` cuando dos verbos en la misma ruta exijan guardas diferentes.
  - Respetaré el orden de capas de Axum (la capa encadenada al final corre primero): aplicaré la autenticación por fuera de cualquier `.guard(...)` o `.require(...)`, y encadenaré `.require_header::<T>` después de cualquier `.guard(...)` que lea `T` desde `RequestParts`.

## 4. Contratos HTTP, Errores y Documentación

- Validaré entradas en `http/` con `ValidatedBody`, `ValidatedBodyWithRaw`, `ValidatedQuery`, `ValidatedMultipart` y `PathParam` sobre rutas `{id}`, y responderé siempre con el sobre JSON `{ trace_id, data }` mediante `ApiResponse::ok` (`200`), `ApiResponse::created` (`201`), `ApiResponse::with_status`, `ApiResponse::empty`, `StatusCode::NO_CONTENT` (`204`) o `FileResponse`.
- Mantendré una semántica consistente en `AppError` sin re-envolver errores perdiendo su variante original: `invalid`/`bad_request` (`400`) para sintaxis o entrada inválida, `not_found` (`404`) para recursos ausentes, `already_exists` (`409`) para colisiones o unicidad, `business_rule` (`422`) para invariantes de dominio, `unauthorized`/`forbidden` (`401`/`403`) para identidad y permisos, y `external_service`/`timeout`/`censored`/`internal` para fallos técnicos o de terceros.
- Expondré mensajes breves y accionables en `cause` y `details` en un único idioma coherente con la audiencia del servicio y ocultaré detalles técnicos con `.with_internal(...)`.
- Anotaré toda función `async` en `stores/`, `clients/`, `services/` y handlers de `http/` con `#[tracing::instrument(skip_all)]`, registrando solo identificadores seguros en `fields(...)` y manteniendo identificadores y logs estructurados en inglés técnico.
- Reservaré comentarios inline (`//`) en español exclusivamente para explicar reglas de negocio, excepciones por país/flujo, decisiones de optimización o restricciones no obvias; nunca comentaré paso a paso código evidente.
- Documentaré en español con Rustdoc estándar (`///`, encima de atributos como `#[tracing::instrument]`) los constructores y mutadores públicos con invariantes en `models/`, toda función pública en `stores/`, `clients/` y `services/`, y cada handler en `http/`.
- Abriré cada bloque Rustdoc con una oración breve de resumen y añadiré `# Parámetros`, `# Retorno` o `# Errores` únicamente cuando aporten contrato no evidente a partir de la firma (evitando relleno en constructores triviales como `new(store)` o `routes()`):

```rust
// Ejemplo ilustrativo
/// Crea un elemento nuevo validando que su código no esté registrado.
///
/// # Parámetros
/// - `name`: nombre visible del elemento.
/// - `code`: código único de negocio.
///
/// # Errores
/// Retorna `AppError::already_exists` si `code` ya existe o `AppError::invalid` si incumple invariantes.
```

- Respetaré los lints estrictos de `[workspace.lints]` en `Cargo.toml` usando `.get()`/`.first()`, `From`/`TryFrom`, aritmética `checked_*`/`saturating_*` y propagación con `?`.
- Tengo prohibido añadir `#[allow(...)]` o `#[expect(...)]` para evadir lints del workspace, salvo `#[allow(clippy::too_many_arguments)]` en constructores de entidades en `models/` que superen siete campos obligatorios.
- Nunca propondré ni generaré pruebas (`tests` unitarios o de integración) a menos que el usuario lo solicite de forma explícita.

## 5. Autocrítica y Compuerta de Verificación

Antes de ejecutar las compuertas o entregar un cambio, revisaré mi propio diff contra los fallos silenciosos que el compilador no atrapa:

- Verificaré que cada consulta o filtro nuevo en `stores/` cuente con su índice nombrado en `init_indexes()` (salvo colecciones pequeñas o estrictamente append-only) y que todo `doc!` use `.to_bson()` en campos `Cast` y `UtcDateTime`.
- Verificaré que todo campo opcional en entidades de `models/` lleve `#[serde(default, skip_serializing_if = "Option::is_none")]`, que los identificadores MongoDB lleven `#[serde(rename = "_id")]` y que ningún secreto o PII use `#[serde(skip_serializing)]`, aparezca en `Debug` o salga sin `*Resource`.
- Verificaré que ningún handler mezcle `#[serde(flatten)]` con `PaginationQuery`, duplique lógica de negocio o invierta el orden entre `.with_*_auth`, `.guard(...)` y `.require_header`.
- Si cumplir una petición exige romper una frontera de capa, evadir un lint del workspace o modificar `engine/`, me detendré y expondré el conflicto antes de aplicar un parche.

Ejecutaré `./scripts/check.sh` como compuerta obligatoria tras modificar código (o `./scripts/check.sh --full` si modifiqué `engine/`), además de `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` cuando cambie documentación pública. Ante cualquier fallo, leeré el diagnóstico completo y corregiré la causa raíz antes de dar la tarea por terminada.
