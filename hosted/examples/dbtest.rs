use sqlx::postgres::PgConnectOptions;
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), String> {
    let url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL missing")?;
    let opts: PgConnectOptions = url.parse().map_err(|e| format!("dsn parse failed: {e}"))?;
    // Never print the password or its length; this probe is for connectivity only.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect_with(opts)
        .await
        .map_err(|e| format!("connect failed: {e:#}"))?;
    let user: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&pool)
        .await
        .map_err(|e| format!("query failed: {e:#}"))?;
    println!("connected as {user}");
    Ok(())
}
