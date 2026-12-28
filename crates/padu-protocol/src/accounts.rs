//! Extra provider accounts, owned by the daemon.

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::model::ProviderKind;

/// One login a provider can run under.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccount {
    /// `None` is the provider's own default config directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub provider: ProviderKind,
    /// New and resumed sessions of this provider run under this account.
    pub active: bool,
    pub signed_in: bool,
    /// Identity from the local credential, when it exposes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Shell command that signs this account in on the daemon host.
    pub sign_in_command: String,
}

/// Every operation answers with the refreshed account list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ProviderAccountOperation {
    List,
    Add {
        provider: ProviderKind,
    },
    Activate {
        provider: ProviderKind,
        account_id: Option<Uuid>,
    },
    /// Runs the provider CLI's browser sign-in and returns once it exits.
    SignIn {
        provider: ProviderKind,
        account_id: Option<Uuid>,
    },
    /// Forgets the account and deletes its credentials.
    Remove {
        account_id: Uuid,
    },
}
