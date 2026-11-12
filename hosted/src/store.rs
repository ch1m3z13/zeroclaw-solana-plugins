use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{auth::Identity, error::ApiError, keys, model::*};

#[derive(Clone)]
pub struct Store {
    pub(crate) pool: PgPool,
}

#[derive(Serialize)]
pub struct IssuedKey {
    #[serde(flatten)]
    pub key: ApiKeySummary,
    pub token: String,
}

impl Store {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn ready(&self) -> Result<(), ApiError> {
        sqlx::query(
            "SELECT 1 FROM merchants, receiving_wallets, wallet_challenges, invoices LIMIT 0",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// RLS does not protect against superusers or BYPASSRLS, even with FORCE.
    pub async fn check_runtime_role(&self) -> Result<(), String> {
        let privileged: bool = sqlx::query_scalar(
            "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|_| "Cannot inspect database role".to_owned())?;
        if privileged {
            return Err(
                "The runtime database role must not be a superuser or have BYPASSRLS".into(),
            );
        }
        Ok(())
    }

    pub(crate) async fn transaction(
        &self,
        identity: &Identity,
        merchant: Option<Uuid>,
        operator: bool,
    ) -> Result<(Transaction<'_, Postgres>, Uuid), ApiError> {
        let mut tx = self.pool.begin().await?;
        let user: Uuid = sqlx::query_scalar("INSERT INTO users (id,issuer,subject) VALUES ($1,$2,$3) ON CONFLICT (issuer,subject) DO UPDATE SET subject=EXCLUDED.subject RETURNING id")
            .bind(Uuid::new_v4()).bind(&identity.issuer).bind(&identity.subject).fetch_one(&mut *tx).await?;
        context(&mut tx, Some(user), merchant, operator).await?;
        Ok((tx, user))
    }

    pub async fn create_merchant(
        &self,
        identity: &Identity,
        name: &str,
    ) -> Result<Merchant, ApiError> {
        let name = validate_name(name, 120)?;
        let id = Uuid::new_v4();
        let (mut tx, user) = self.transaction(identity, Some(id), false).await?;
        let merchant = sqlx::query_as::<_, Merchant>(
            "INSERT INTO merchants (id,name,created_by) VALUES ($1,$2,$3) RETURNING *",
        )
        .bind(id)
        .bind(name)
        .bind(user)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO memberships (merchant_id,user_id,role) VALUES ($1,$2,'owner')")
            .bind(id)
            .bind(user)
            .execute(&mut *tx)
            .await?;
        audit(&mut tx, id, user, "merchant.created", json!({})).await?;
        tx.commit().await?;
        Ok(merchant)
    }

    pub async fn list_merchants(
        &self,
        identity: &Identity,
        after: Option<Uuid>,
    ) -> Result<Vec<MerchantMembership>, ApiError> {
        let (mut tx, user) = self.transaction(identity, None, false).await?;
        let merchants = sqlx::query_as::<_, MerchantMembership>("SELECT m.*, ms.role FROM merchants m JOIN memberships ms ON ms.merchant_id=m.id WHERE ms.user_id=$1 AND ($2::uuid IS NULL OR m.id>$2) ORDER BY m.id LIMIT 100")
            .bind(user).bind(after).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(merchants)
    }

    pub async fn merchant(&self, identity: &Identity, id: Uuid) -> Result<Merchant, ApiError> {
        let (mut tx, user) = self.transaction(identity, Some(id), false).await?;
        member(&mut tx, id, user).await?;
        let result = fetch(&mut tx, id).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn request_approval(
        &self,
        identity: &Identity,
        id: Uuid,
    ) -> Result<Merchant, ApiError> {
        let (mut tx, user) = self.transaction(identity, Some(id), false).await?;
        member(&mut tx, id, user).await?.require_owner()?;
        let current = lock(&mut tx, id).await?;
        let next = current.status.request_review()?;
        let result = sqlx::query_as::<_, Merchant>("UPDATE merchants SET status=$2,requested_at=now(),reviewed_at=NULL,reviewed_by=NULL,review_note=NULL,updated_at=now() WHERE id=$1 RETURNING *")
            .bind(id).bind(next).fetch_one(&mut *tx).await?;
        audit(&mut tx, id, user, "merchant.approval_requested", json!({})).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn review_queue(
        &self,
        identity: &Identity,
        after: Option<Uuid>,
    ) -> Result<Vec<Merchant>, ApiError> {
        if !identity.operator {
            return Err(ApiError::forbidden());
        }
        let (mut tx, _) = self.transaction(identity, None, true).await?;
        let result = sqlx::query_as::<_, Merchant>("SELECT * FROM merchants WHERE status='pending' AND ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 100")
            .bind(after).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn review(
        &self,
        identity: &Identity,
        id: Uuid,
        decision: ReviewDecision,
        note: &str,
    ) -> Result<Merchant, ApiError> {
        if !identity.operator {
            return Err(ApiError::forbidden());
        }
        let note = note.trim();
        if note.is_empty()
            || note.chars().count() > 2000
            || note.chars().any(|c| c.is_control() && c != '\n')
        {
            return Err(ApiError::invalid(
                "A review note of 1 to 2000 characters is required",
            ));
        }
        let (mut tx, user) = self.transaction(identity, Some(id), true).await?;
        let current = lock(&mut tx, id).await?;
        // Staff cannot review any business in which they hold a membership,
        // including businesses created by someone else and later joined.
        let involved: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE merchant_id=$1 AND user_id=$2) OR EXISTS(SELECT 1 FROM merchants WHERE id=$1 AND created_by=$2)")
            .bind(id).bind(user).fetch_one(&mut *tx).await?;
        if involved {
            return Err(ApiError::forbidden());
        }
        let next = current.status.review(decision)?;
        let result = sqlx::query_as::<_, Merchant>("UPDATE merchants SET status=$2,review_note=$3,reviewed_at=now(),reviewed_by=$4,updated_at=now() WHERE id=$1 RETURNING *")
            .bind(id).bind(next).bind(note).bind(user).fetch_one(&mut *tx).await?;
        audit(
            &mut tx,
            id,
            user,
            "merchant.reviewed",
            json!({"from":current.status,"to":next,"note":note}),
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn issue_key(
        &self,
        identity: &Identity,
        id: Uuid,
        name: &str,
        scope: KeyScope,
    ) -> Result<IssuedKey, ApiError> {
        let name = validate_name(name, 80)?;
        let (mut tx, user) = self.transaction(identity, Some(id), false).await?;
        member(&mut tx, id, user).await?.require_owner()?;
        let merchant = lock(&mut tx, id).await?;
        if merchant.status == ApprovalStatus::Suspended {
            return Err(ApiError::forbidden());
        }
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM api_keys WHERE merchant_id=$1 AND revoked_at IS NULL",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if active >= 20 {
            return Err(ApiError::conflict(
                "At most 20 active API keys are allowed per merchant",
            ));
        }
        let key = keys::issue(id);
        let summary = sqlx::query_as::<_, ApiKeySummary>("INSERT INTO api_keys (id,merchant_id,name,token_hash,scope,created_by) VALUES ($1,$2,$3,$4,$5,$6) RETURNING *")
            .bind(Uuid::new_v4()).bind(id).bind(name).bind(&key.hash).bind(scope).bind(user).fetch_one(&mut *tx).await?;
        audit(
            &mut tx,
            id,
            user,
            "api_key.created",
            json!({"key_id":summary.id,"scope":scope}),
        )
        .await?;
        tx.commit().await?;
        Ok(IssuedKey {
            key: summary,
            token: key.token,
        })
    }

    pub async fn list_keys(
        &self,
        identity: &Identity,
        id: Uuid,
        after: Option<Uuid>,
    ) -> Result<Vec<ApiKeySummary>, ApiError> {
        let (mut tx, user) = self.transaction(identity, Some(id), false).await?;
        member(&mut tx, id, user).await?.require_owner()?;
        let result = sqlx::query_as::<_, ApiKeySummary>("SELECT * FROM api_keys WHERE merchant_id=$1 AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT 100")
            .bind(id).bind(after).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn revoke_key(
        &self,
        identity: &Identity,
        id: Uuid,
        key: Uuid,
    ) -> Result<(), ApiError> {
        let (mut tx, user) = self.transaction(identity, Some(id), false).await?;
        member(&mut tx, id, user).await?.require_owner()?;
        let result = sqlx::query("UPDATE api_keys SET revoked_at=coalesce(revoked_at,now()) WHERE merchant_id=$1 AND id=$2")
            .bind(id).bind(key).execute(&mut *tx).await?;
        if result.rows_affected() == 0 {
            return Err(ApiError::not_found());
        }
        audit(&mut tx, id, user, "api_key.revoked", json!({"key_id":key})).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The embedded merchant ID selects an RLS context, but conveys no authority.
    /// Only a matching stored hash of the entire token authenticates the caller.
    pub async fn key_merchant(&self, token: &str) -> Result<(Merchant, KeyScope), ApiError> {
        let (id, hash) = keys::parse(token)?;
        let mut tx = self.pool.begin().await?;
        context(&mut tx, None, Some(id), false).await?;
        let scope = sqlx::query_scalar::<_, KeyScope>("SELECT scope FROM api_keys WHERE merchant_id=$1 AND token_hash=$2 AND revoked_at IS NULL")
            .bind(id).bind(hash).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::unauthorized)?;
        let merchant = fetch(&mut tx, id).await?;
        if merchant.status == ApprovalStatus::Suspended {
            return Err(ApiError::forbidden());
        }
        tx.commit().await?;
        Ok((merchant, scope))
    }
}

pub(crate) async fn context(
    tx: &mut Transaction<'_, Postgres>,
    user: Option<Uuid>,
    merchant: Option<Uuid>,
    operator: bool,
) -> Result<(), ApiError> {
    sqlx::query("SELECT set_config('app.user_id',$1,true),set_config('app.merchant_id',$2,true),set_config('app.operator',$3,true)")
        .bind(user.map(|id| id.to_string()).unwrap_or_default())
        .bind(merchant.map(|id| id.to_string()).unwrap_or_default())
        .bind(if operator {"true"} else {"false"}).execute(&mut **tx).await?;
    Ok(())
}

pub(crate) async fn member(
    tx: &mut Transaction<'_, Postgres>,
    merchant: Uuid,
    user: Uuid,
) -> Result<Role, ApiError> {
    sqlx::query_scalar("SELECT role FROM memberships WHERE merchant_id=$1 AND user_id=$2")
        .bind(merchant)
        .bind(user)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn fetch(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Merchant, ApiError> {
    sqlx::query_as("SELECT * FROM merchants WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Merchant, ApiError> {
    sqlx::query_as("SELECT * FROM merchants WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    merchant: Uuid,
    user: Uuid,
    action: &str,
    metadata: Value,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO audit_events (id,merchant_id,actor_user_id,action,metadata) VALUES ($1,$2,$3,$4,$5)")
        .bind(Uuid::new_v4()).bind(merchant).bind(user).bind(action).bind(metadata).execute(&mut **tx).await?;
    Ok(())
}
