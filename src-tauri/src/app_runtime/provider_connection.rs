//! Local website continuation only. A provider-issued authenticated callback is
//! not supported by the ordinary website route; no provider token, account,
//! title credential or player authority can appear in this response.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ManualConnectionPhase {
    WebsiteSessionUnverified,
    Cancelled,
    Expired,
    Unavailable,
    ManualReturnConfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum ManualAccountStatus {
    Unavailable,
    Unverified,
}

/// Renderer-safe local status. A ticket is an opaque, short-lived local task
/// identifier only. There is deliberately no verified-account or Ready state.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManualConnectionView {
    pub phase: ManualConnectionPhase,
    account_status: ManualAccountStatus,
    title_ready: bool,
    ticket: Option<String>,
    remaining_ms: Option<u64>,
}

impl ManualConnectionView {
    pub(crate) fn pending(ticket: String, remaining_ms: u64) -> Self {
        Self {
            phase: ManualConnectionPhase::WebsiteSessionUnverified,
            account_status: ManualAccountStatus::Unverified,
            title_ready: false,
            ticket: Some(ticket),
            remaining_ms: Some(remaining_ms),
        }
    }

    pub(crate) fn cancelled() -> Self {
        Self::inactive(ManualConnectionPhase::Cancelled)
    }
    pub(crate) fn expired() -> Self {
        Self::inactive(ManualConnectionPhase::Expired)
    }
    pub(crate) fn unavailable() -> Self {
        Self::inactive(ManualConnectionPhase::Unavailable)
    }
    pub(crate) fn confirmed() -> Self {
        Self {
            phase: ManualConnectionPhase::ManualReturnConfirmed,
            account_status: ManualAccountStatus::Unverified,
            title_ready: false,
            ticket: None,
            remaining_ms: None,
        }
    }
    fn inactive(phase: ManualConnectionPhase) -> Self {
        Self {
            phase,
            account_status: ManualAccountStatus::Unavailable,
            title_ready: false,
            ticket: None,
            remaining_ms: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_connection_never_serializes_an_account_title_or_playback_authority() {
        let pending =
            serde_json::to_value(ManualConnectionView::pending("opaque".into(), 123)).unwrap();
        assert_eq!(
            pending,
            serde_json::json!({"phase":"websiteSessionUnverified", "accountStatus":"unverified", "titleReady":false,"ticket":"opaque","remainingMs":123})
        );
        let done = serde_json::to_value(ManualConnectionView::confirmed()).unwrap();
        assert_eq!(
            done,
            serde_json::json!({"phase":"manualReturnConfirmed", "accountStatus":"unverified", "titleReady":false,"ticket":null,"remainingMs":null})
        );
        for view in [
            ManualConnectionView::cancelled(),
            ManualConnectionView::expired(),
            ManualConnectionView::unavailable(),
        ] {
            let value = serde_json::to_value(view).unwrap();
            assert_eq!(value["accountStatus"], "unavailable");
            assert_eq!(value["titleReady"], false);
            assert!(value["ticket"].is_null());
            assert!(value["remainingMs"].is_null());
        }
    }
}
