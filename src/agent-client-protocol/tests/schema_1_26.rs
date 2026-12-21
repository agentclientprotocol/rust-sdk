//! Schema 1.26 moves token counts into updates and limits rewind to v2.

#[cfg(feature = "unstable_protocol_v2")]
use agent_client_protocol::v2::schema as v2;
use agent_client_protocol::{ErrorCode, JsonRpcMessage, v1::schema as v1};
use serde_json::json;

#[test]
fn v1_rejects_rewind_requests_and_updates() {
    let request = json!({"sessionId": "s", "cursorId": "c"});
    let error = v1::ClientRequest::parse_message("session/rewind", &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::METHOD_NOT_FOUND);

    let update = json!({
        "sessionId": "s",
        "update": {"sessionUpdate": "session_rewound", "cursorId": "c"}
    });
    let error = v1::SessionNotification::parse_message("session/update", &update).unwrap_err();
    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
}

#[cfg(feature = "unstable_token_usage")]
#[test]
fn v1_negotiates_and_round_trips_token_usage() {
    let request = v1::InitializeRequest::new(agent_client_protocol::schema::ProtocolVersion::V1)
        .client_capabilities(v1::ClientCapabilities::new().session(
            v1::ClientSessionCapabilities::new().token_usage(v1::TokenUsageCapabilities::new()),
        ));
    let wire = request.to_untyped_message().unwrap();
    assert_eq!(
        wire.params()["clientCapabilities"]["session"]["tokenUsage"],
        json!({})
    );

    let usage = v1::Usage::new(12).input_tokens(10).output_tokens(2);
    for update in [
        v1::SessionUpdate::TokenUsage(v1::TokenUsage::new(usage.clone()).model("m".to_owned())),
        v1::SessionUpdate::UsageUpdate(
            v1::UsageUpdate::new(10, 100).cumulative_usage(v1::CumulativeUsage::new(usage)),
        ),
    ] {
        let notification = v1::SessionNotification::new("s", update);
        let wire = notification.to_untyped_message().unwrap();
        let parsed = v1::AgentNotification::parse_message("session/update", wire.params()).unwrap();
        let v1::AgentNotification::SessionNotification(parsed) = parsed else {
            panic!("expected session/update");
        };
        assert_eq!(parsed, notification);
    }
}

#[cfg(feature = "unstable_protocol_v2")]
#[test]
fn v2_round_trips_token_usage_as_a_known_or_unknown_update() {
    let params = json!({
        "sessionId": "s",
        "update": {"sessionUpdate": "token_usage", "model": "m", "usage": {"totalTokens": 12}}
    });
    let parsed = v2::UpdateSessionNotification::parse_message("session/update", &params).unwrap();
    assert_eq!(parsed.to_untyped_message().unwrap().params(), &params);
    #[cfg(feature = "unstable_token_usage")]
    assert!(matches!(parsed.update, v2::SessionUpdate::TokenUsage(_)));
    #[cfg(not(feature = "unstable_token_usage"))]
    assert!(matches!(parsed.update, v2::SessionUpdate::Other(_)));
}

#[cfg(all(feature = "unstable_protocol_v2", feature = "unstable_token_usage"))]
#[test]
fn v2_cumulative_usage_can_change_without_context_counts() {
    use agent_client_protocol::schema::MaybeUndefined;
    for value in [json!({"totalTokens": 0}), json!(null)] {
        let params = json!({
            "sessionId": "s",
            "update": {"sessionUpdate": "usage_update", "cumulativeUsage": value}
        });
        let parsed =
            v2::UpdateSessionNotification::parse_message("session/update", &params).unwrap();
        assert_eq!(parsed.to_untyped_message().unwrap().params(), &params);
        let v2::SessionUpdate::UsageUpdate(update) = parsed.update else {
            panic!("expected usage_update");
        };
        assert_eq!(update.used, MaybeUndefined::Undefined);
        assert_eq!(update.cumulative_usage.is_null(), value.is_null());
        let error = v1::SessionNotification::parse_message("session/update", &params).unwrap_err();
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    }
}
