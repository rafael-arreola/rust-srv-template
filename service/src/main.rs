mod app;
mod envs;
mod http;
mod models;
mod services;
mod stores;

use std::process::ExitCode;

use engine::{AppResult, MongoDb, ServerLauncher, Telemetry};

#[tokio::main]
async fn main() -> ExitCode {
    engine::boot(run()).await
}

async fn run() -> AppResult<()> {
    let env = envs::Env::load()?;
    let _telemetry = Telemetry::new(&env.service_name)
        .version(env!("CARGO_PKG_VERSION"))
        .env(&env.service_env)
        .project_id(&env.project_id)
        .level(&env.debug_level)
        .init()
        .await?;

    tracing::info!("Starting {} (env: {})", env.service_name, env.service_env);

    let db = MongoDb::connect(&env.mongo_url, &env.mongo_db, &env.service_name).await?;
    let state = app::AppContext::init(&db).await?;

    ServerLauncher::new(app::router(state))
        .with_port(env.port)
        .with_cors_origins(&env.cors_origins)
        .run()
        .await
}
