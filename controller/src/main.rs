mod config;
mod gcp;
mod hopper;
mod routes;

use std::sync::Arc;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let cfg = match config::Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration error: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!(workload = %cfg.workload, zones = ?cfg.candidate_zones, paused = cfg.paused, "starting");

    let client = gcp::GceClient::new(&cfg);
    let hopper = Arc::new(hopper::Hopper::new(
        client,
        cfg.workload.clone(),
        cfg.candidate_zones.clone(),
        cfg.paused,
    ));
    let app = routes::router(hopper);

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", cfg.port))
        .await
        .expect("bind");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await
        .expect("serve");
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("sigterm");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
