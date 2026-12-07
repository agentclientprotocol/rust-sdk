use crate::v1::schema::CompleteElicitationNotification;
use crate::v1::schema::SessionNotification;

impl_jsonrpc_notification!(SessionNotification, "session/update");
impl_jsonrpc_notification!(CompleteElicitationNotification, "elicitation/complete");

impl_jsonrpc_notification!(
    crate::v1::schema::AuthStatusUpdateNotification,
    "auth/status_update"
);

#[cfg(feature = "unstable_quota")]
impl_jsonrpc_notification!(
    crate::v1::schema::QuotaStatusUpdateNotification,
    "quota/status_update"
);
