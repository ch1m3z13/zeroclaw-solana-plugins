//! PostgreSQL integration tests. From hosted/, run:
//! DATABASE_URL=postgres://... cargo test --test schema -- --ignored
//! SQLx must be able to create databases; the RLS test also needs CREATE ROLE
//! and permission to SET ROLE. All fixture data and the temporary role roll back.

use sqlx::{Executor, PgConnection, PgPool};

async fn context(
    connection: &mut PgConnection,
    merchant: &str,
    user: &str,
    operator: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT set_config('app.merchant_id', $1, true), \
         set_config('app.user_id', $2, true), set_config('app.operator', $3, true)",
    )
    .bind(merchant)
    .bind(user)
    .bind(operator)
    .execute(connection)
    .await?;
    Ok(())
}

const USER_ONE: &str = "00000000-0000-0000-0000-000000000001";
const MERCHANT_ONE: &str = "00000000-0000-0000-0000-000000000011";
const MERCHANT_TWO: &str = "00000000-0000-0000-0000-000000000012";

async fn fixtures(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    context(connection, "", "", "true").await?;
    for statement in [
        "INSERT INTO users (id, issuer, subject) VALUES
         ('00000000-0000-0000-0000-000000000001', 'issuer', 'one'),
         ('00000000-0000-0000-0000-000000000002', 'issuer', 'two')",
        "INSERT INTO merchants (id, name, created_by) VALUES
         ('00000000-0000-0000-0000-000000000011', 'One', '00000000-0000-0000-0000-000000000001'),
         ('00000000-0000-0000-0000-000000000012', 'Two', '00000000-0000-0000-0000-000000000002')",
        "INSERT INTO memberships (merchant_id, user_id, role) VALUES
         ('00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-000000000001', 'owner'),
         ('00000000-0000-0000-0000-000000000012', '00000000-0000-0000-0000-000000000002', 'viewer')",
        "INSERT INTO api_keys (id, merchant_id, name, token_hash, scope, created_by) VALUES
         ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-000000000011',
          'One key', repeat('a', 64), 'read', '00000000-0000-0000-0000-000000000001'),
         ('00000000-0000-0000-0000-000000000022', '00000000-0000-0000-0000-000000000012',
          'Two key', repeat('B', 64), 'write', '00000000-0000-0000-0000-000000000002')",
        "INSERT INTO audit_events (id, merchant_id, action) VALUES
         ('00000000-0000-0000-0000-000000000031', '00000000-0000-0000-0000-000000000011', 'merchant.created'),
         ('00000000-0000-0000-0000-000000000032', '00000000-0000-0000-0000-000000000012', 'merchant.created')",
    ] {
        connection.execute(statement).await?;
    }
    Ok(())
}

// PostgreSQL aborts a transaction after an error; isolate expected failures so
// later assertions still exercise real queries in the same role and context.
async fn rejected(
    connection: &mut PgConnection,
    statement: &str,
    sqlstate: &str,
) -> Result<(), sqlx::Error> {
    connection.execute("SAVEPOINT expected_failure").await?;
    let result = connection.execute(statement).await;
    connection
        .execute("ROLLBACK TO SAVEPOINT expected_failure")
        .await?;
    connection
        .execute("RELEASE SAVEPOINT expected_failure")
        .await?;
    let error = result.expect_err(statement);
    assert_eq!(
        error
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some(sqlstate),
        "{statement}: {error}"
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires DATABASE_URL with PostgreSQL database creation privileges"]
async fn schema_constraints_and_defaults(pool: PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    fixtures(&mut tx).await?;

    let defaults: bool = sqlx::query_scalar(
        "SELECT
         (SELECT bool_and(created_at IS NOT NULL) FROM users)
         AND (SELECT bool_and(status = 'draft' AND review_note IS NULL
             AND requested_at IS NULL AND reviewed_at IS NULL AND reviewed_by IS NULL
             AND created_at IS NOT NULL AND updated_at IS NOT NULL) FROM merchants)
         AND (SELECT bool_and(created_at IS NOT NULL) FROM memberships)
         AND (SELECT bool_and(created_at IS NOT NULL AND revoked_at IS NULL) FROM api_keys)
         AND (SELECT bool_and(created_at IS NOT NULL AND metadata = '{}'::jsonb
             AND actor_user_id IS NULL) FROM audit_events)",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert!(defaults);

    // Identity is unique per issuer, not globally by subject.
    tx.execute(
        "INSERT INTO users (id, issuer, subject) VALUES
         ('00000000-0000-0000-0000-000000000003', 'other-issuer', 'one')",
    )
    .await?;
    for statement in [
        "INSERT INTO users (id, issuer, subject) VALUES
         ('00000000-0000-0000-0000-000000000004', 'issuer', 'one')",
        "INSERT INTO memberships (merchant_id, user_id, role)
         SELECT merchant_id, user_id, role FROM memberships LIMIT 1",
        "UPDATE api_keys SET token_hash = repeat('a', 64)
         WHERE id = '00000000-0000-0000-0000-000000000022'",
        "UPDATE api_keys SET id = '00000000-0000-0000-0000-000000000021'
         WHERE id = '00000000-0000-0000-0000-000000000022'",
    ] {
        rejected(&mut tx, statement, "23505").await?;
    }

    for statement in [
        "UPDATE merchants SET status = 'unknown'",
        "UPDATE merchants SET name = ''",
        "UPDATE merchants SET name = '   '",
        "UPDATE merchants SET name = repeat('x', 121)",
        "UPDATE merchants SET review_note = repeat('x', 2001)",
        "UPDATE memberships SET role = 'operator'",
        "UPDATE api_keys SET name = ''",
        "UPDATE api_keys SET name = '   '",
        "UPDATE api_keys SET name = repeat('x', 81)",
        "UPDATE api_keys SET scope = 'admin'",
        "UPDATE api_keys SET token_hash = repeat('g', 64)",
        "UPDATE api_keys SET token_hash = repeat('a', 63)",
        "UPDATE api_keys SET token_hash = repeat('a', 65)",
    ] {
        rejected(&mut tx, statement, "23514").await?;
    }
    for statement in [
        "UPDATE merchants SET created_by = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        "UPDATE merchants SET reviewed_by = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        "UPDATE memberships SET merchant_id = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        "UPDATE memberships SET user_id = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        "UPDATE api_keys SET merchant_id = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        "UPDATE api_keys SET created_by = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        "UPDATE audit_events SET merchant_id = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        "UPDATE audit_events SET actor_user_id = 'ffffffff-ffff-ffff-ffff-ffffffffffff'",
    ] {
        rejected(&mut tx, statement, "23503").await?;
    }
    for statement in [
        "UPDATE users SET issuer = NULL",
        "UPDATE merchants SET status = NULL",
        "UPDATE merchants SET name = NULL",
        "UPDATE memberships SET role = NULL",
        "UPDATE api_keys SET token_hash = NULL",
        "UPDATE audit_events SET metadata = NULL",
    ] {
        rejected(&mut tx, statement, "23502").await?;
    }

    // Inclusive text limits and each allowed status/role/scope must succeed.
    tx.execute("UPDATE merchants SET name = repeat('x', 120), review_note = repeat('x', 2000)")
        .await?;
    tx.execute("UPDATE api_keys SET name = repeat('x', 80)")
        .await?;
    for status in ["draft", "pending", "approved", "rejected", "suspended"] {
        sqlx::query("UPDATE merchants SET status = $1")
            .bind(status)
            .execute(&mut *tx)
            .await?;
    }
    for role in ["owner", "admin", "viewer"] {
        sqlx::query("UPDATE memberships SET role = $1")
            .bind(role)
            .execute(&mut *tx)
            .await?;
    }
    // Confirm the tenant/key composite key can be used as a foreign-key target.
    tx.execute(
        "CREATE TABLE key_reference (
         merchant_id uuid, key_id uuid,
         FOREIGN KEY (merchant_id, key_id) REFERENCES api_keys (merchant_id, id))",
    )
    .await?;
    tx.execute("INSERT INTO key_reference SELECT merchant_id, id FROM api_keys")
        .await?;
    rejected(
        &mut tx,
        "INSERT INTO key_reference VALUES
         ('00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-000000000022')",
        "23503",
    )
    .await?;
    tx.rollback().await
}

async fn visible_counts(connection: &mut PgConnection) -> Result<[i64; 4], sqlx::Error> {
    let mut counts = [0; 4];
    for (index, table) in ["merchants", "memberships", "api_keys", "audit_events"]
        .iter()
        .enumerate()
    {
        counts[index] = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&mut *connection)
            .await?;
    }
    Ok(counts)
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires DATABASE_URL with PostgreSQL database creation, CREATE ROLE and SET ROLE privileges"]
async fn rls_isolates_tenants_and_allows_user_enumeration(pool: PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    fixtures(&mut tx).await?;
    let protected: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public'
         AND c.relname IN ('merchants', 'memberships', 'api_keys', 'audit_events')
         AND c.relrowsecurity AND c.relforcerowsecurity",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(protected, 4);
    let users_unrestricted: bool = sqlx::query_scalar(
        "SELECT NOT relrowsecurity AND NOT relforcerowsecurity
         FROM pg_class WHERE oid = 'public.users'::regclass",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert!(users_unrestricted);

    // Roles are cluster-global: use a unique name and transactional DDL so
    // parallel SQLx databases cannot collide and no role survives rollback.
    let role: String = sqlx::query_scalar(
        "SELECT 'onboarding_test_' || md5(current_database() || random()::text)",
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.execute(
        format!(
            "CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOINHERIT"
        )
        .as_str(),
    )
    .await?;
    tx.execute(format!("GRANT {role} TO CURRENT_USER").as_str())
        .await?;
    tx.execute(format!("GRANT USAGE ON SCHEMA public TO {role}").as_str())
        .await?;
    tx.execute(
        format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE ON
             users, merchants, memberships, api_keys, audit_events TO {role}"
        )
        .as_str(),
    )
    .await?;
    tx.execute(format!("SET LOCAL ROLE {role}").as_str())
        .await?;
    let bypass: bool = sqlx::query_scalar(
        "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert!(!bypass);

    context(&mut tx, "", "", "").await?;
    assert_eq!(visible_counts(&mut tx).await?, [0, 0, 0, 0]);
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(users, 2);

    context(&mut tx, "", USER_ONE, "").await?;
    assert_eq!(visible_counts(&mut tx).await?, [1, 1, 0, 0]);
    let own_merchants: Vec<String> = sqlx::query_scalar(
        "SELECT m.id::text FROM memberships ms JOIN merchants m ON m.id = ms.merchant_id
         WHERE ms.user_id = nullif(current_setting('app.user_id', true), '')::uuid",
    )
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(own_merchants, vec![MERCHANT_ONE.to_owned()]);
    assert_eq!(
        tx.execute("UPDATE merchants SET name = 'Unauthorized'")
            .await?
            .rows_affected(),
        0
    );
    assert_eq!(
        tx.execute("UPDATE memberships SET role = 'admin'")
            .await?
            .rows_affected(),
        0
    );

    // Tenant context alone exposes only that tenant for token-hash lookup.
    context(&mut tx, MERCHANT_ONE, "", "").await?;
    assert_eq!(visible_counts(&mut tx).await?, [1, 1, 1, 1]);
    let wrong_tenant_key: i64 =
        sqlx::query_scalar("SELECT count(*) FROM api_keys WHERE token_hash = repeat('B', 64)")
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(wrong_tenant_key, 0);
    for (table, tenant_column) in [
        ("merchants", "id"),
        ("memberships", "merchant_id"),
        ("api_keys", "merchant_id"),
        ("audit_events", "merchant_id"),
    ] {
        let update = match table {
            "merchants" => "name = 'Forbidden'",
            "memberships" => "role = 'admin'",
            "api_keys" => "name = 'Forbidden'",
            _ => "action = 'forbidden'",
        };
        let result = tx
            .execute(
                format!("UPDATE {table} SET {update} WHERE {tenant_column} = '{MERCHANT_TWO}'")
                    .as_str(),
            )
            .await?;
        assert_eq!(result.rows_affected(), 0, "cross-tenant UPDATE {table}");
        let result = tx
            .execute(
                format!("DELETE FROM {table} WHERE {tenant_column} = '{MERCHANT_TWO}'").as_str(),
            )
            .await?;
        assert_eq!(result.rows_affected(), 0, "cross-tenant DELETE {table}");
    }
    for statement in [
        "INSERT INTO merchants (id, name, created_by) VALUES
         ('00000000-0000-0000-0000-000000000013', 'Forbidden', '00000000-0000-0000-0000-000000000001')",
        "INSERT INTO memberships (merchant_id, user_id, role) VALUES
         ('00000000-0000-0000-0000-000000000012', '00000000-0000-0000-0000-000000000001', 'owner')",
        "INSERT INTO api_keys (id, merchant_id, name, token_hash, scope, created_by) VALUES
         ('00000000-0000-0000-0000-000000000023', '00000000-0000-0000-0000-000000000012',
          'Forbidden', repeat('c', 64), 'read', '00000000-0000-0000-0000-000000000001')",
        "INSERT INTO audit_events (id, merchant_id, action) VALUES
         ('00000000-0000-0000-0000-000000000033', '00000000-0000-0000-0000-000000000012', 'forbidden')",
        "UPDATE api_keys SET merchant_id = '00000000-0000-0000-0000-000000000012'",
        "UPDATE memberships SET merchant_id = '00000000-0000-0000-0000-000000000012'",
        "UPDATE audit_events SET merchant_id = '00000000-0000-0000-0000-000000000012'",
    ] {
        rejected(&mut tx, statement, "42501").await?;
    }
    assert_eq!(
        tx.execute("UPDATE api_keys SET revoked_at = now()")
            .await?
            .rows_affected(),
        1
    );

    // Merchant creation works before its first membership exists, with new-id context.
    context(
        &mut tx,
        "00000000-0000-0000-0000-000000000013",
        USER_ONE,
        "",
    )
    .await?;
    tx.execute(
        "INSERT INTO merchants (id, name, created_by) VALUES
         ('00000000-0000-0000-0000-000000000013', 'New', '00000000-0000-0000-0000-000000000001')",
    )
    .await?;
    tx.execute(
        "INSERT INTO memberships (merchant_id, user_id, role) VALUES
         ('00000000-0000-0000-0000-000000000013', '00000000-0000-0000-0000-000000000001', 'owner')",
    )
    .await?;

    context(&mut tx, "", "", "true").await?;
    assert_eq!(visible_counts(&mut tx).await?, [3, 3, 2, 2]);
    assert_eq!(
        tx.execute("UPDATE merchants SET status = 'pending'")
            .await?
            .rows_affected(),
        3
    );
    let pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM merchants WHERE status = 'pending'")
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(pending, 3);
    context(&mut tx, "", "", "").await?;
    assert_eq!(visible_counts(&mut tx).await?, [0, 0, 0, 0]);
    tx.rollback().await
}
