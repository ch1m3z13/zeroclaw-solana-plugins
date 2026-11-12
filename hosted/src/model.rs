use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ApprovalStatus {
    Draft,
    Pending,
    Approved,
    Rejected,
    Suspended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approve,
    Reject,
    Suspend,
}

impl ApprovalStatus {
    pub fn request_review(self) -> Result<Self, ApiError> {
        match self {
            Self::Draft | Self::Rejected => Ok(Self::Pending),
            _ => Err(ApiError::conflict(
                "Only draft or rejected merchants may request review",
            )),
        }
    }

    pub fn review(self, decision: ReviewDecision) -> Result<Self, ApiError> {
        match (self, decision) {
            (Self::Pending, ReviewDecision::Approve) => Ok(Self::Approved),
            (Self::Pending, ReviewDecision::Reject) => Ok(Self::Rejected),
            (Self::Approved, ReviewDecision::Suspend) => Ok(Self::Suspended),
            // A suspension cannot be undone by a merchant resubmitting itself.
            (Self::Suspended, ReviewDecision::Approve) => Ok(Self::Approved),
            _ => Err(ApiError::conflict(
                "This review decision is not valid for the current merchant status",
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Merchant {
    pub id: Uuid,
    pub name: String,
    pub status: ApprovalStatus,
    pub requested_at: Option<DateTime<Utc>>,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub review_note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Role {
    Owner,
    Admin,
    Viewer,
}

impl Role {
    pub fn require_owner(self) -> Result<(), ApiError> {
        if self == Self::Owner {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct MerchantMembership {
    #[sqlx(flatten)]
    pub merchant: Merchant,
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum KeyScope {
    Read,
    Write,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct ApiKeySummary {
    pub id: Uuid,
    pub name: String,
    pub scope: KeyScope,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

pub fn validate_name(value: &str, max: usize) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "Name is empty, too long, or contains control characters",
        ));
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merchants_cannot_self_approve_or_unsuspend() {
        for status in [
            ApprovalStatus::Pending,
            ApprovalStatus::Approved,
            ApprovalStatus::Suspended,
        ] {
            assert!(status.request_review().is_err());
        }
        assert_eq!(
            ApprovalStatus::Draft.request_review().unwrap(),
            ApprovalStatus::Pending
        );
        assert_eq!(
            ApprovalStatus::Rejected.request_review().unwrap(),
            ApprovalStatus::Pending
        );
    }

    #[test]
    fn review_requires_correct_state() {
        use ApprovalStatus::*;
        use ReviewDecision::*;
        assert_eq!(Pending.review(Approve).unwrap(), Approved);
        assert_eq!(Pending.review(Reject).unwrap(), Rejected);
        assert_eq!(Approved.review(Suspend).unwrap(), Suspended);
        assert_eq!(Suspended.review(Approve).unwrap(), Approved);
        assert!(Draft.review(Approve).is_err());
        assert!(Rejected.review(Approve).is_err());
        assert!(Pending.review(Suspend).is_err());
    }

    #[test]
    fn only_owners_manage_approval_and_credentials() {
        assert!(Role::Owner.require_owner().is_ok());
        assert!(Role::Admin.require_owner().is_err());
        assert!(Role::Viewer.require_owner().is_err());
        assert!(validate_name("\n", 80).is_err());
        assert!(validate_name("a\nb", 80).is_err());
        assert!(validate_name("abcd", 3).is_err());
        assert_eq!(validate_name(" Cafe ", 80).unwrap(), "Cafe");
    }
}
