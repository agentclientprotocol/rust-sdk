use agent_client_protocol::{RawJsonRpcMessage, RawJsonRpcParams};

pub(crate) const HEADER_CONNECTION_ID: &str = "acp-connection-id";
pub(crate) const HEADER_SESSION_ID: &str = "acp-session-id";
#[cfg(feature = "server")]
pub(crate) const EVENT_STREAM_MIME_TYPE: &str = "text/event-stream";
#[cfg(feature = "server")]
pub(crate) const JSON_MIME_TYPE: &str = "application/json";

/// Returns whether `method` needs a session ID, sent as the `Acp-Session-Id`
/// header or as `params.sessionId`.
///
/// These are the agent methods whose params require `sessionId` in v1 or v2.
/// `session/options` is not one of them, because its `sessionId` is optional.
pub(crate) fn method_requires_session_header(method: &str) -> bool {
    matches!(
        method,
        "session/archive"
            | "session/cancel"
            | "session/close"
            | "session/delete"
            | "session/fork"
            | "session/load"
            | "session/prompt"
            | "session/resume"
            | "session/rewind"
            | "session/set_config_option"
            | "session/set_mode"
            | "session/set_title"
            | "session/status"
            | "session/unarchive"
            | "terminal/cancel"
            | "tool_call/cancel"
    )
}

pub(crate) fn is_initialize_request(msg: &RawJsonRpcMessage) -> bool {
    matches!(msg, RawJsonRpcMessage::Request(req) if req.method.as_ref() == "initialize")
}

/// The serialized JSON-RPC error answering an unsupported batch array.
///
/// JSON-RPC batches are not supported. The core SDK parses a JSON array as a
/// malformed frame with an invalid-request (`-32600`) error; the transport
/// answers it with that error and `id: null` and forwards none of its entries.
#[cfg(feature = "server")]
pub(crate) fn batch_rejection(frame: &agent_client_protocol::TransportFrame) -> Option<String> {
    let agent_client_protocol::TransportFrame::Malformed { raw, error } = frame else {
        return None;
    };
    if error.code != agent_client_protocol::ErrorCode::INVALID_REQUEST
        || !raw.trim_start().starts_with('[')
    {
        return None;
    }
    serde_json::to_string(&RawJsonRpcMessage::response(
        agent_client_protocol::RawJsonRpcId::Null,
        Err(error.clone()),
    ))
    .ok()
}

#[cfg(feature = "client")]
pub(crate) fn is_response_only_shape(value: &serde_json::Value) -> bool {
    value.as_object().is_some_and(|object| {
        !object.contains_key("method")
            && (object.contains_key("result") || object.contains_key("error"))
    })
}

pub(crate) fn method_for_message(msg: &RawJsonRpcMessage) -> Option<&str> {
    match msg {
        RawJsonRpcMessage::Request(req) => Some(req.method.as_ref()),
        RawJsonRpcMessage::Notification(notification) => Some(notification.method.as_ref()),
        RawJsonRpcMessage::Response(_) => None,
    }
}

pub(crate) fn is_connection_scoped_protocol_message(msg: &RawJsonRpcMessage) -> bool {
    method_for_message(msg).is_some_and(|method| method.starts_with("$/"))
        || is_cancel_request_message(msg)
}

fn is_cancel_request_message(msg: &RawJsonRpcMessage) -> bool {
    let RawJsonRpcMessage::Notification(notification) = msg else {
        return false;
    };
    let params = notification
        .params
        .clone()
        .map_or(serde_json::Value::Null, RawJsonRpcParams::into_value);
    let Ok(notification) =
        agent_client_protocol::UntypedMessage::new(notification.method.as_ref(), params)
    else {
        return false;
    };
    agent_client_protocol::is_cancel_request_notification(&notification)
}

pub(crate) fn session_id_from_params(params: &RawJsonRpcParams) -> Option<String> {
    match params {
        RawJsonRpcParams::Object(map) => map
            .get("sessionId")
            .and_then(|v| v.as_str())
            .map(String::from),
        RawJsonRpcParams::Array(_) => None,
    }
}

pub(crate) fn session_id_from_message(msg: &RawJsonRpcMessage) -> Option<String> {
    if is_connection_scoped_protocol_message(msg) {
        return None;
    }

    match msg {
        RawJsonRpcMessage::Request(req) => req.params.as_ref().and_then(session_id_from_params),
        RawJsonRpcMessage::Notification(notification) => notification
            .params
            .as_ref()
            .and_then(session_id_from_params),
        RawJsonRpcMessage::Response(_) => None,
    }
}

#[cfg(feature = "server")]
pub(crate) fn apply_session_header_to_message(
    msg: &mut RawJsonRpcMessage,
    session_id: &str,
) -> Result<(), &'static str> {
    if is_connection_scoped_protocol_message(msg) {
        return Ok(());
    }

    match msg {
        RawJsonRpcMessage::Request(req) => {
            apply_session_header_to_params(&mut req.params, session_id)
        }
        RawJsonRpcMessage::Notification(notification) => {
            apply_session_header_to_params(&mut notification.params, session_id)
        }
        RawJsonRpcMessage::Response(_) => Ok(()),
    }
}

#[cfg(feature = "server")]
fn apply_session_header_to_params(
    params: &mut Option<RawJsonRpcParams>,
    session_id: &str,
) -> Result<(), &'static str> {
    match params {
        Some(RawJsonRpcParams::Object(map)) => {
            match map.get("sessionId") {
                Some(serde_json::Value::String(existing)) if existing == session_id => {}
                Some(serde_json::Value::String(_)) => {
                    return Err("Acp-Session-Id header does not match params.sessionId");
                }
                Some(_) => return Err("params.sessionId must be a string"),
                None => {
                    map.insert(
                        "sessionId".to_string(),
                        serde_json::Value::String(session_id.to_string()),
                    );
                }
            }
            Ok(())
        }
        Some(RawJsonRpcParams::Array(_)) => Err("Acp-Session-Id header requires object params"),
        None => {
            let mut map = serde_json::Map::new();
            map.insert(
                "sessionId".to_string(),
                serde_json::Value::String(session_id.to_string()),
            );
            *params = Some(RawJsonRpcParams::Object(map));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "server")]
    use agent_client_protocol::RawJsonRpcId;
    use axum::http::{HeaderMap, HeaderValue};
    #[cfg(feature = "server")]
    use serde_json::json;

    use super::*;

    #[test]
    fn custom_response_headers_are_valid_static_header_names() {
        let mut headers = HeaderMap::new();

        headers.insert(HEADER_CONNECTION_ID, HeaderValue::from_static("conn-1"));
        headers.insert(HEADER_SESSION_ID, HeaderValue::from_static("session-1"));

        assert_eq!(headers[HEADER_CONNECTION_ID], "conn-1");
        assert_eq!(headers[HEADER_SESSION_ID], "session-1");
    }

    #[cfg(feature = "server")]
    #[test]
    fn session_header_is_inserted_into_object_params() {
        let mut message = RawJsonRpcMessage::request(
            "session/prompt".to_string(),
            json!({ "prompt": [] }),
            RawJsonRpcId::Number(1),
        )
        .unwrap();

        apply_session_header_to_message(&mut message, "session-1").unwrap();

        assert_eq!(
            session_id_from_message(&message).as_deref(),
            Some("session-1")
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn session_header_conflict_is_rejected() {
        let mut message = RawJsonRpcMessage::request(
            "session/prompt".to_string(),
            json!({ "sessionId": "session-1" }),
            RawJsonRpcId::Number(1),
        )
        .unwrap();

        let error = apply_session_header_to_message(&mut message, "session-2").unwrap_err();

        assert_eq!(
            error,
            "Acp-Session-Id header does not match params.sessionId"
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn protocol_level_message_ignores_session_header() {
        let mut message = RawJsonRpcMessage::notification(
            "$/cancel_request".to_string(),
            json!({ "requestId": 1 }),
        )
        .unwrap();

        apply_session_header_to_message(&mut message, "session-1").unwrap();

        assert_eq!(session_id_from_message(&message), None);
        let value = serde_json::to_value(message).unwrap();
        assert!(value["params"].get("sessionId").is_none());
    }

    #[cfg(feature = "server")]
    #[test]
    fn successor_wrapped_cancel_request_ignores_session_header() {
        let mut message = RawJsonRpcMessage::notification(
            "proxy/successor".to_string(),
            json!({
                "method": "$/cancel_request",
                "params": { "requestId": 1 }
            }),
        )
        .unwrap();

        apply_session_header_to_message(&mut message, "session-1").unwrap();

        assert_eq!(session_id_from_message(&message), None);
        let value = serde_json::to_value(message).unwrap();
        assert!(value["params"].get("sessionId").is_none());
    }

    #[test]
    fn only_session_scoped_methods_require_a_session_id() {
        for method in [
            "session/archive",
            "session/cancel",
            "session/close",
            "session/delete",
            "session/fork",
            "session/load",
            "session/prompt",
            "session/resume",
            "session/rewind",
            "session/set_config_option",
            "session/set_mode",
            "session/set_title",
            "session/status",
            "session/unarchive",
            "terminal/cancel",
            "tool_call/cancel",
        ] {
            assert!(
                method_requires_session_header(method),
                "{method} should require Acp-Session-Id or params.sessionId"
            );
        }
        for method in [
            "initialize",
            "session/new",
            "session/list",
            "session/options",
        ] {
            assert!(
                !method_requires_session_header(method),
                "{method} should not require a session ID"
            );
        }
    }
}
