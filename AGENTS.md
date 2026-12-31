## 1. Alcance y Compuerta Determinista

- Mantendré `engine/` intacto salvo solicitud explícita y desarrollaré únicamente dentro de `service/`, tratando el dominio `users` inicial como ejemplo descartable.
- Ejecutaré `make check` tras modificar código (o `make check-full` si modifico `engine/` o `ast-grep/`) y corregiré todo error o advertencia siguiendo sus notas de remediación.
- Si `make check` reporta que falta `ast-grep`, me detendré y mostraré la guía de instalación impresa; no instalaré la herramienta por mi cuenta ni omitiré la auditoría.
- Tengo prohibido evadir reglas con `ast-grep-ignore`, `#[allow]`/`#[expect]` o alterando `ast-grep/` sin autorización; ante un conflicto con una regla, me detendré y lo expondré antes de parchear.

## 2. Estructura y Diseño en `service/src/`

```text
service/src/
├── main.rs    # engine::boot, Env::load, Telemetry, conexiones y ServerLauncher
├── envs.rs    # Struct Env con fmt::Debug redactado y Env::load()
├── app.rs     # AppContext, índices, engine::provide! y router() de negocio
├── models/    # Entidades en singular, define_id!, invariantes e identidades auth
├── stores/    # *Store/*Repository sobre Collection<T> e init_indexes()
├── clients/   # Opcional: adaptadores externos sobre HttpClient o SDK oficial
├── services/  # *Service con reglas de negocio, comandos/resultados y orquestación
└── http/      # Controladores, payloads/queries, *Resource opcional y auth.rs
```

- Construiré cada funcionalidad de adentro hacia afuera (`models/` → `stores/`/`clients/` → `services/` → `http/`/`app.rs`), con flujo plano, guardas tempranas (`let ... else`, `?`) y precondiciones validadas antes de escribir.
- Evitaré código especulativo: no crearé traits de una sola implementación ni tipos o métodos puente sin consumidor real, y preferiré mapeos declarativos frente a cadenas largas de `if/else`.
- Mantendré un archivo plano por dominio y solo dividiré en carpeta `<dominio>/` si supera ~300 líneas o agrupa sub-flujos independientes; con múltiples audiencias agruparé `http/` por reino dejando `http/auth.rs` en raíz.

## 3. Datos, Concurrencia y Seguridad

- Devolveré la entidad directa en `ApiResponse` cuando coincida con el contrato público sin exponer PII ni secretos; crearé `*Resource` únicamente para ocultar campos sensibles, adaptar forma o combinar fuentes.
- Usaré `#[serde(rename = "_id")]` en entidades raíz MongoDB, `deleted_at: Option<UtcDateTime>` filtrando `"deleted_at": null` en borrado lógico, `engine::define_id!(pub *Id)` pasando `*Id` y `UtcDateTime` directo en `doc!`, y `.clone_with_type::<P>()` / `.aggregate(pipeline).with_type::<P>()` en proyecciones.
- Declararé un índice con `engine::db::named_index` en `init_indexes()` para cada consulta o filtro nuevo (salvo colecciones pequeñas o estrictamente append-only), acotaré lecturas evitando `.try_collect()` sin límite en conjuntos grandes y traduciré colisiones con `is_duplicate_key(&err)`.
- Ajustaré las features de `engine` en `service/Cargo.toml` (`default = ["mongo"]`; `auth` y `gcp-trace` opt-in), consumiré crates core con `.workspace = true` y encapsularé SDKs oficiales en `clients/` (para Google Cloud usaré `google-cloud-*` según `https://docs.cloud.google.com/rust/docs/reference?hl=es-419`).
- Deduplicaré claves para resolver en batch (`$in`, `$lookup` o llamada masiva) antes de paralelizar; usaré `tokio::try_join!` o `futures::stream::iter(...).map(...).buffered(n)` / `.try_buffered(n)` inline y delegaré trabajo diferido a colas externas protegidas con `.with_task_auth(secret)`.
- Instanciaré clientes HTTP con `HttpClient::new(&env.service_name)` (o constante propia), clasificaré fallos con `engine::net::map_client_error` (`504`/`502`), y ante URLs dinámicas usaré `HttpClient::with_timeout_no_redirect` bloqueando rangos privados para mitigar SSRF.

## 4. Auth, HTTP, Estilo y Pruebas

- Cuando active la feature `auth`, declararé identidades y permisos puros en `models/auth.rs` y claims, `AuthProvider` y `AuthGuard` en `http/auth.rs`; exigiré allowlist JWT no vacía sin fallback a `sub`, inicializaré `JwksVerifier::new` en `main.rs` o `app.rs` y separaré `Router` con `.merge(...)` si dos verbos en la misma ruta exigen guardas distintas.
- Mantendré semántica consistente en `AppError` sin perder la variante original (`400` sintaxis, `404` ausente, `409` unicidad, `422` regla de negocio, `401`/`403` auth, `502`/`504`/`500` censurados con `.with_internal(...)`), con mensajes breves en un único idioma coherente con la audiencia.
- Derivaré `Serialize` en elementos de todo `Vec<T>` con `#[validate(length(...))]` (exigencia de `ValidationError::add_param`), usaré `String` crudo solo cuando la entrada requiera normalización tolerante y ajustaré `ServerLauncher` (`.with_request_timeout`, `.with_body_limit`, `.with_drain_timeout`, `.with_health_check`) solo cuando difieran los defaults (`30s`, `2 MiB`, `8s`, `/healthz`).
- Mantendré identificadores y logs estructurados en inglés técnico (sin PII ni secretos en `fields(...)`), y escribiré en español solo comentarios que aclaren intención, excepciones o restricciones no obvias, evitando documentación de relleno.
- Nunca propondré ni crearé pruebas (`tests` unitarios o de integración) a menos que el usuario lo solicite explícitamente.
