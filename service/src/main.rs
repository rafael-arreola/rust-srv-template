pub mod bootstrap;
pub mod clients;
pub mod envs;
pub mod http;
pub mod models;
pub mod routes;
pub mod services;
pub mod stores;

use std::process::ExitCode;

use engine::{AppResult, Http, Mongo, Redis, ServerLauncher, Telemetry};

#[tokio::main]
async fn main() -> ExitCode {
    engine::boot(run()).await
}

async fn run() -> AppResult<()> {
    let env = envs::init()?;
    let _telemetry = Telemetry::new(&env.service_name)
        .env(&env.service_env)
        .project_id(&env.project_id)
        .level(&env.debug_level)
        .init()
        .await?;

    tracing::info!("Starting {} (env: {})", env.service_name, env.service_env);

    Mongo::connect(&env.mongo_url, &env.mongo_db).await?;
    Redis::connect(&env.redis_url, &env.redis_prefix).await?;
    Http::init(&env.service_name)?;

    let state = bootstrap::AppContext::init().await?;

    ServerLauncher::new(routes::build(state))
        .with_port(env.port)
        .with_cors_origins(&env.cors_origins)
        .run()
        .await
}
