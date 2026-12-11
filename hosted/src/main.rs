use std::{future::Future, process::ExitCode, time::Duration};

use solana_payments_hosted::{
    auth::Authenticator,
    config::Config,
    http::{router, AppState},
    store::Store,
    MIGRATOR,
};
use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "solana_payments_hosted=info".into()),
        )
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            tracing::error!("{message}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["migrate"] {
        let database_url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL is required")?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(10))
            .connect(&database_url)
            .await
            .map_err(|_| "Cannot connect to PostgreSQL")?;
        MIGRATOR
            .run(&pool)
            .await
            .map_err(|_| "Database migration failed; check schema and migration privileges")?;
        tracing::info!("database migrations applied");
        pool.close().await;
        return Ok(());
    }
    if args == ["worker"] {
        return run_worker().await;
    }
    if !args.is_empty() && args != ["serve"] {
        return Err("Usage: solana-payments-hosted [serve|migrate|worker]".into());
    }
    let config = Config::from_env()?;
    // A dependency that is briefly unavailable at boot must not take the whole
    // container down: it also serves the static app, and a crash loop leaves the
    // edge returning 502 with no way back. Retry with backoff instead.
    let database_url = config.database_url.clone();
    let pool = retrying("PostgreSQL", move || {
        let url = database_url.clone();
        async move {
            PgPoolOptions::new()
                .max_connections(20)
                .acquire_timeout(Duration::from_secs(10))
                .connect(&url)
                .await
        }
    })
    .await
    .map_err(|_| "Cannot connect to PostgreSQL")?;
    let store = Store::new(pool.clone());
    store.check_runtime_role().await?;
    store
        .ready()
        .await
        .map_err(|_| "Database schema is unavailable; apply migrations first")?;
    let auth_config = config.clone();
    let auth = retrying("OIDC signing keys", move || {
        let cfg = auth_config.clone();
        async move { Authenticator::new(&cfg).await }
    })
    .await?;
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(|_| "Cannot bind HTTP listener")?;
    tracing::info!(address = %config.bind, network = config.network.as_str(), "merchant server listening; reconciliation requires the separate worker");
    let result = axum::serve(
        listener,
        router(AppState {
            store,
            auth,
            frontend_origin: config.frontend_origin,
            network: config.network,
        }),
    )
    .with_graceful_shutdown(shutdown())
    .await
    .map_err(|_| "HTTP server stopped unexpectedly".to_owned());
    pool.close().await;
    result
}

/// Retry a boot-time dependency with backoff (roughly three minutes in total),
/// then surface the error. Long enough to ride out a restart or a brief network
/// partition; short enough that a genuinely broken config still fails loudly.
async fn retrying<T, E, F, Fut>(what: &str, mut op: F) -> Result<T, E>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    let mut delay = Duration::from_secs(1);
    for attempt in 1..=12u32 {
        match op().await {
            Ok(value) => return Ok(value),
            Err(error) => {
                if attempt == 12 {
                    tracing::error!(%error, "{} unavailable after {attempt} attempts", what);
                    return Err(error);
                }
                tracing::warn!(%error, "{} unavailable (attempt {attempt}); retrying in {delay:?}", what);
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(20));
            }
        }
    }
    unreachable!("the loop returns on the last attempt")
}

async fn run_worker() -> Result<(), String> {
    use solana_payments_hosted::{
        chain::HttpRpc, reconciliation_store::ReconciliationStore, worker::Reconciler,
        worker_config::WorkerConfig,
    };
    let config = WorkerConfig::from_env()?;
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&config.database_url)
        .await
        .map_err(|_| "Cannot connect to worker PostgreSQL database")?;
    let store = ReconciliationStore::new(pool.clone());
    store.check_runtime_role().await?;
    let rpc = HttpRpc::new(&config.rpc_url)
        .map_err(|_| "Invalid or unavailable Solana RPC configuration")?;
    let worker = Reconciler::new(store, rpc, config.network);
    worker
        .check_network()
        .await
        .map_err(|_| "RPC is unavailable or does not match SOLANA_NETWORK")?;
    tracing::info!(
        network = config.network.as_str(),
        "Solana reconciliation worker started; finalized transfers only"
    );
    let shutdown = shutdown();
    tokio::pin!(shutdown);
    loop {
        let result = tokio::select! {
            _ = &mut shutdown => break,
            result = worker.run_once() => result,
        };
        let delay = match result {
            Ok(true) => Duration::ZERO,
            Ok(false) => config.poll_interval,
            Err(error) => {
                tracing::warn!(error=?error, "reconciliation attempt failed; retrying without advancing the scan");
                Duration::from_secs(10)
            }
        };
        tokio::select! {
            _ = &mut shutdown => break,
            _ = tokio::time::sleep(delay) => {},
        }
    }
    // A canceled attempt leaves a fenced lease that another worker can reclaim.
    pool.close().await;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
