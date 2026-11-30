use std::time::Duration;
use sqlx::postgres::PgConnectOptions;
use sqlx::postgres::PgPoolOptions;
use sqlx::Executor;

#[tokio::main]
async fn main() -> Result<(), String> {
    let url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL missing")?;
    let opts: PgConnectOptions = url
        .parse()
        .map_err(|e| format!("dsn parse failed: {e}"))?;
    let parsed_pw = opts.get_password().unwrap_or("<none>");
    println!("parsed pw len: {}", parsed_pw.len());
    println!("parsed pw: {parsed_pw}");
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect(opts)
        .await
        .map_err(|e| format!("connect failed: {e:#}"))?;
    let user: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&pool)
        .await
        .map_err(|e| format!("query failed: {e:#}"))?;
    println!("connected as {user}");
    Ok(())
}
