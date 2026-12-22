use std::{convert::Infallible, error::Error as _, sync::Arc, time::Duration};

use agent_client_protocol::{
    RawJsonRpcId, RawJsonRpcMessage, RawJsonRpcResponse as RpcResponse, TransportFrame,
};
use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    response::{IntoResponse, Response, Sse, sse::Event},
};
use tracing::{error, info};

use crate::{
    connection::{Connection, ConnectionRegistry, ResponseRoute, SessionStreamUnavailable},
    protocol::{
        EVENT_STREAM_MIME_TYPE, HEADER_CONNECTION_ID, HEADER_SESSION_ID, JSON_MIME_TYPE,
        apply_session_header_to_message, is_initialize_request, method_for_message,
        method_requires_session_header, session_id_from_message,
    },
};

const MAX_POST_BODY_BYTES: usize = 16 * 1024 * 1024;

pub(crate) async fn handle_post(
    State(registry): State<Arc<ConnectionRegistry>>,
    request: Request<Body>,
) -> Response {
    if !request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with(JSON_MIME_TYPE))
    {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
        )
            .into_response();
    }

    let connection_id = header_value(request.headers(), HEADER_CONNECTION_ID);
    let session_id = header_value(request.headers(), HEADER_SESSION_ID);
    if content_length_exceeds_limit(request.headers()) {
        return post_body_too_large_response();
    }

    let body = match axum::body::to_bytes(request.into_body(), MAX_POST_BODY_BYTES).await {
        Ok(body) => body,
        Err(e) => {
            error!("Failed to read request body");
            if is_body_limit_error(&e) {
                return post_body_too_large_response();
            }
            return StatusCode::BAD_REQUEST.into_response();
        }
    };

    let body = match std::str::from_utf8(&body) {
        Ok(body) => body,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Invalid JSON-RPC: {error}"),
            )
                .into_response();
        }
    };
    let mut frame = TransportFrame::parse_json(body);
    crate::diagnostics::inbound(&frame, body.len(), "HTTP POST");

    // JSON-RPC batches are not supported. Answer an array with one invalid
    // request error and forward none of its entries.
    if let Some(response) = batch_rejection(&frame) {
        return response;
    }

    // An `initialize` with a connection ID is a repeat, so it goes to that
    // connection's agent like any other request.
    if connection_id.is_none()
        && let Some(initialize_id) = initial_initialize_request(&frame).cloned()
    {
        let (connection_id, connection) = registry.create_connection().await;
        let initialize_cleanup =
            InitializeCleanup::new(registry.clone(), connection_id.clone(), connection.clone());
        if connection.send_frame_to_agent(frame).is_err() {
            initialize_cleanup.cleanup().await;
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }

        let (init_response_frame, initialize_failed) = loop {
            let Some(frame) = connection.recv_initial().await else {
                initialize_cleanup.cleanup().await;
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "agent closed before initialize response",
                )
                    .into_response();
            };
            if let Some(initialize_failed) = initialize_response_failed(&frame, &initialize_id) {
                break (frame, initialize_failed);
            }

            // The agent may emit a callback or notification before it answers
            // initialize. Buffer that side traffic for the SSE stream instead
            // of mistaking it for the initialize response.
            if let Err(error) = connection.route_outbound(frame).await {
                initialize_cleanup.cleanup().await;
                return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response();
            }
        };
        let Ok(init_response) = init_response_frame.to_json() else {
            initialize_cleanup.cleanup().await;
            error!("failed to serialize initialize response");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        if initialize_failed {
            initialize_cleanup.cleanup().await;
            info!(connection_id = %connection_id, "Initialize rejected");
            return json_response(init_response);
        }

        connection.start_router().await;
        initialize_cleanup.disarm();
        info!(connection_id = %connection_id, "Initialize complete");
        return with_connection_header(json_response(init_response), &connection_id);
    }

    let Some(connection_id) = connection_id else {
        return (StatusCode::BAD_REQUEST, "Acp-Connection-Id header required").into_response();
    };
    let Some(connection) = registry.get(&connection_id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };

    // Malformed and any other non-message frames carry no routes. A POST
    // naming a session does not make it known: only the agent does that, so a
    // client cannot allocate session streams for made-up session IDs.
    if let TransportFrame::Single(message) = &mut frame {
        let route = match prepare_message_route(message, session_id.as_deref()) {
            Ok(route) => route,
            Err(error) => return (StatusCode::BAD_REQUEST, error).into_response(),
        };
        if let (RawJsonRpcMessage::Request(request), Some(route)) = (&*message, route) {
            connection
                .record_pending_route(request.id.clone(), route, request.method.as_ref())
                .await;
        }
    }

    if connection.send_frame_to_agent(frame).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    StatusCode::ACCEPTED.into_response()
}

/// A `400 Bad Request` carrying the JSON-RPC error for a batch array.
fn batch_rejection(frame: &TransportFrame) -> Option<Response> {
    let body = crate::protocol::batch_rejection(frame)?;
    Some(
        (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, JSON_MIME_TYPE)],
            body,
        )
            .into_response(),
    )
}

fn initial_initialize_request(frame: &TransportFrame) -> Option<&RawJsonRpcId> {
    let TransportFrame::Single(message) = frame else {
        return None;
    };
    if !is_initialize_request(message) {
        return None;
    }
    let RawJsonRpcMessage::Request(request) = message else {
        unreachable!("initialize messages are requests");
    };
    Some(&request.id)
}

fn initialize_response_failed(
    frame: &TransportFrame,
    initialize_id: &RawJsonRpcId,
) -> Option<bool> {
    fn response_failed(message: &RawJsonRpcMessage, initialize_id: &RawJsonRpcId) -> Option<bool> {
        match message {
            RawJsonRpcMessage::Response(RpcResponse::Result { id, .. }) if id == initialize_id => {
                Some(false)
            }
            RawJsonRpcMessage::Response(RpcResponse::Error { id, .. }) if id == initialize_id => {
                Some(true)
            }
            RawJsonRpcMessage::Request(_)
            | RawJsonRpcMessage::Notification(_)
            | RawJsonRpcMessage::Response(_) => None,
        }
    }

    match frame {
        TransportFrame::Single(message) => response_failed(message, initialize_id),
        // Malformed and any other non-message frames are not responses.
        _ => None,
    }
}

fn prepare_message_route(
    message: &mut RawJsonRpcMessage,
    session_id: Option<&str>,
) -> Result<Option<ResponseRoute>, &'static str> {
    if let Some(session_id) = session_id
        && method_for_message(message).is_some()
    {
        apply_session_header_to_message(message, session_id)?;
    }

    Ok(match method_for_message(message) {
        Some(method) => match session_id_from_message(message) {
            Some(session_id) => Some(ResponseRoute::Session(session_id)),
            None if method_requires_session_header(method) => {
                return Err("Acp-Session-Id header required");
            }
            None => Some(ResponseRoute::Connection),
        },
        None => None,
    })
}

struct InitializeCleanup {
    registry: Option<Arc<ConnectionRegistry>>,
    connection_id: String,
    connection: Arc<Connection>,
}

impl InitializeCleanup {
    fn new(
        registry: Arc<ConnectionRegistry>,
        connection_id: String,
        connection: Arc<Connection>,
    ) -> Self {
        Self {
            registry: Some(registry),
            connection_id,
            connection,
        }
    }

    async fn cleanup(mut self) {
        self.cleanup_inner().await;
    }

    fn disarm(mut self) {
        self.registry.take();
    }

    async fn cleanup_inner(&mut self) {
        let Some(registry) = self.registry.take() else {
            return;
        };
        registry.remove(&self.connection_id).await;
        self.connection.shutdown().await;
    }
}

impl Drop for InitializeCleanup {
    fn drop(&mut self) {
        let Some(registry) = self.registry.take() else {
            return;
        };
        let connection_id = self.connection_id.clone();
        let connection = self.connection.clone();
        tokio::spawn(async move {
            registry.remove(&connection_id).await;
            connection.shutdown().await;
        });
    }
}

pub(crate) async fn handle_get(
    registry: Arc<ConnectionRegistry>,
    request: Request<Body>,
) -> Response {
    if !request
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains(EVENT_STREAM_MIME_TYPE))
    {
        return (
            StatusCode::NOT_ACCEPTABLE,
            "client must accept text/event-stream",
        )
            .into_response();
    }

    let Some(connection_id) = header_value(request.headers(), HEADER_CONNECTION_ID) else {
        return (StatusCode::BAD_REQUEST, "Acp-Connection-Id header required").into_response();
    };
    let Some(connection) = registry.get(&connection_id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let session_id = header_value(request.headers(), HEADER_SESSION_ID);
    let receiver = match session_id.as_deref() {
        Some(session_id) => connection.subscribe_session_stream(session_id),
        None => connection
            .subscribe_connection_stream()
            .ok_or(SessionStreamUnavailable::Busy),
    };
    let mut receiver = match receiver {
        Ok(receiver) => receiver,
        Err(SessionStreamUnavailable::Busy) => {
            return (
                StatusCode::CONFLICT,
                "outbound stream already has a subscriber",
            )
                .into_response();
        }
        Err(SessionStreamUnavailable::Unknown | SessionStreamUnavailable::NotHttp) => {
            return (StatusCode::NOT_FOUND, "unknown Acp-Session-Id").into_response();
        }
    };
    let mut closed = connection.subscribe_closed();
    let stream = async_stream::stream! {
        loop {
            while let Ok(msg) = receiver.try_recv() {
                crate::diagnostics::outbound(msg.len(), "SSE");
                yield Ok::<_, Infallible>(Event::default().data(msg));
            }
            if *closed.borrow() {
                while let Ok(msg) = receiver.try_recv() {
                    crate::diagnostics::outbound(msg.len(), "SSE");
                    yield Ok(Event::default().data(msg));
                }
                break;
            }
            tokio::select! {
                biased;
                recv = receiver.recv() => match recv {
                    Some(msg) => {
                        crate::diagnostics::outbound(msg.len(), "SSE");
                        yield Ok(Event::default().data(msg));
                    }
                    None => break,
                },
                changed = closed.changed() => {
                    if changed.is_err() || *closed.borrow() {
                        while let Ok(msg) = receiver.try_recv() {
                            crate::diagnostics::outbound(msg.len(), "SSE");
                            yield Ok(Event::default().data(msg));
                        }
                        break;
                    }
                }
            }
        }
    };

    let mut response = with_connection_header(
        Sse::new(stream)
            .keep_alive(
                axum::response::sse::KeepAlive::new()
                    .interval(Duration::from_secs(15))
                    .text(""),
            )
            .into_response(),
        &connection_id,
    );
    if let Some(session_id) = session_id
        && let Ok(value) = HeaderValue::from_str(&session_id)
    {
        response.headers_mut().insert(HEADER_SESSION_ID, value);
    }
    response
}

pub(crate) async fn handle_delete(
    State(registry): State<Arc<ConnectionRegistry>>,
    request: Request<Body>,
) -> Response {
    let Some(connection_id) = header_value(request.headers(), HEADER_CONNECTION_ID) else {
        return (StatusCode::BAD_REQUEST, "Acp-Connection-Id header required").into_response();
    };
    let Some(connection) = registry.remove(&connection_id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    connection.shutdown().await;
    info!(connection_id = %connection_id, "Connection terminated via DELETE");
    StatusCode::ACCEPTED.into_response()
}

fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(String::from)
}

fn with_connection_header(mut response: Response, connection_id: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(connection_id) {
        response.headers_mut().insert(HEADER_CONNECTION_ID, value);
    }
    response
}

fn json_response(body: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, JSON_MIME_TYPE)],
        body,
    )
        .into_response()
}

fn content_length_exceeds_limit(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|length| length > MAX_POST_BODY_BYTES)
}

fn is_body_limit_error(error: &axum::Error) -> bool {
    let mut source = error.source();
    while let Some(error) = source {
        if error.to_string() == "length limit exceeded" {
            return true;
        }
        source = error.source();
    }
    false
}

fn post_body_too_large_response() -> Response {
    (StatusCode::PAYLOAD_TOO_LARGE, "POST body too large").into_response()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use agent_client_protocol::{
        Channel, ConnectionDriver, RawJsonRpcId, RawJsonRpcMessage, TransportFrame,
    };
    use futures::StreamExt;
    use serde_json::json;
    use tokio::{
        sync::mpsc,
        time::{Duration, sleep, timeout},
    };

    use super::*;
    use crate::connection::AgentFactory;

    const ISSUE_288_BURST: usize = 1_025;

    struct CapturingAgentFactory {
        forwarded: mpsc::UnboundedSender<RawJsonRpcMessage>,
    }

    impl AgentFactory for CapturingAgentFactory {
        fn spawn_agent(&self) -> (Channel, Option<ConnectionDriver>) {
            let (agent, transport) = Channel::duplex();
            let forwarded = self.forwarded.clone();
            let future = ConnectionDriver::new(async move {
                let Channel {
                    rx: mut incoming, ..
                } = agent;
                while let Some(frame) = incoming.next().await {
                    let TransportFrame::Single(message) = frame else {
                        panic!("expected a single JSON-RPC frame");
                    };
                    if forwarded.send(message).is_err() {
                        break;
                    }
                }
                Ok(())
            });

            (transport, Some(future))
        }
    }

    struct RejectingInitializeAgentFactory;

    impl AgentFactory for RejectingInitializeAgentFactory {
        fn spawn_agent(&self) -> (Channel, Option<ConnectionDriver>) {
            let (mut agent, transport) = Channel::duplex();
            let future = ConnectionDriver::new(async move {
                if let Some(TransportFrame::Single(RawJsonRpcMessage::Request(request))) =
                    agent.rx.next().await
                {
                    agent
                        .tx
                        .unbounded_send(TransportFrame::Single(RawJsonRpcMessage::response(
                            request.id,
                            Err(agent_client_protocol::Error::invalid_request()
                                .data("initialize rejected")),
                        )))
                        .unwrap();
                }
                std::future::pending::<agent_client_protocol::Result<()>>().await
            });

            (transport, Some(future))
        }
    }

    struct PendingInitializeAgentFactory;

    impl AgentFactory for PendingInitializeAgentFactory {
        fn spawn_agent(&self) -> (Channel, Option<ConnectionDriver>) {
            let (agent, transport) = Channel::duplex();
            let future = ConnectionDriver::new(async move {
                let Channel {
                    rx: mut incoming,
                    tx: _outgoing,
                    ..
                } = agent;
                drop(incoming.next().await);
                std::future::pending::<agent_client_protocol::Result<()>>().await
            });

            (transport, Some(future))
        }
    }

    #[tokio::test]
    async fn post_rejects_declared_body_larger_than_limit() {
        let (forwarded_tx, _forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let request = Request::builder()
            .method("POST")
            .uri("/acp")
            .header(header::CONTENT_TYPE, JSON_MIME_TYPE)
            .header(
                header::CONTENT_LENGTH,
                (MAX_POST_BODY_BYTES + 1).to_string(),
            )
            .body(Body::from("{}"))
            .unwrap();

        let response = handle_post(State(registry), request).await;

        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn post_rejects_batches_with_one_invalid_request_error() {
        let (forwarded_tx, mut forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
        let request = json!({ "jsonrpc": "2.0", "id": 2, "method": "custom/valid", "params": {} });

        for (body, connection_header) in [
            (json!([initialize]), None),
            (json!([]), None),
            (json!([request]), Some(connection_id.as_str())),
            (json!([1, 2]), Some(connection_id.as_str())),
        ] {
            let mut builder = Request::builder()
                .method("POST")
                .uri("/acp")
                .header(header::CONTENT_TYPE, JSON_MIME_TYPE);
            if let Some(connection_id) = connection_header {
                builder = builder.header(HEADER_CONNECTION_ID, connection_id);
            }
            let request = builder.body(Body::from(body.to_string())).unwrap();
            let registered = registry.len().await;

            let response = handle_post(State(registry.clone()), request).await;

            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
            assert!(response.headers().get(HEADER_CONNECTION_ID).is_none());
            let response = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let response = serde_json::from_slice::<serde_json::Value>(&response).unwrap();
            assert_eq!(response["id"], serde_json::Value::Null, "{body}");
            assert_eq!(response["error"]["code"], -32600, "{body}");
            assert_eq!(registry.len().await, registered, "{body}");
        }
        assert!(forwarded_rx.try_recv().is_err());
        connection.shutdown().await;
    }

    #[tokio::test]
    async fn initialize_error_response_rejects_connection() {
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(
            RejectingInitializeAgentFactory,
        )));
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        })
        .to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/acp")
            .header(header::CONTENT_TYPE, JSON_MIME_TYPE)
            .body(Body::from(body))
            .unwrap();

        let response = handle_post(State(registry.clone()), request).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(HEADER_CONNECTION_ID).is_none());
        assert_eq!(registry.len().await, 0);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let message = serde_json::from_slice::<RawJsonRpcMessage>(&body).unwrap();
        assert!(matches!(
            message,
            RawJsonRpcMessage::Response(RpcResponse::Error {
                id: RawJsonRpcId::Number(1),
                ..
            })
        ));
    }

    #[tokio::test]
    async fn cancelled_initialize_cleans_up_connection() {
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(
            PendingInitializeAgentFactory,
        )));
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        })
        .to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/acp")
            .header(header::CONTENT_TYPE, JSON_MIME_TYPE)
            .body(Body::from(body))
            .unwrap();

        {
            let initialize = handle_post(State(registry.clone()), request);
            tokio::pin!(initialize);
            timeout(Duration::from_secs(1), async {
                loop {
                    tokio::select! {
                        response = &mut initialize => {
                            panic!(
                                "initialize completed unexpectedly with {}",
                                response.status()
                            );
                        }
                        () = sleep(Duration::from_millis(10)) => {
                            if registry.len().await == 1 {
                                break;
                            }
                        }
                    }
                }
            })
            .await
            .unwrap();
        }

        timeout(Duration::from_secs(1), async {
            loop {
                if registry.len().await == 0 {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn sse_buffers_burst_without_polling_slow_subscriber() {
        let (forwarded_tx, _forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        let request = Request::builder()
            .method("GET")
            .uri("/acp")
            .header(header::ACCEPT, EVENT_STREAM_MIME_TYPE)
            .header(HEADER_CONNECTION_ID, connection_id.as_str())
            .body(Body::empty())
            .unwrap();
        let response = handle_get(registry, request).await;
        assert_eq!(response.status(), StatusCode::OK);

        timeout(Duration::from_secs(1), async {
            for index in 0..ISSUE_288_BURST {
                connection
                    .push_connection_stream_for_test(format!("message-{index}"))
                    .unwrap();
            }
        })
        .await
        .expect("enqueueing must not wait for the SSE body to be polled");
        connection.shutdown().await;

        let body = timeout(
            Duration::from_secs(1),
            axum::body::to_bytes(response.into_body(), 1024 * 1024),
        )
        .await
        .expect("SSE body should close after shutdown")
        .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        let messages = body
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .collect::<Vec<_>>();
        let expected = (0..ISSUE_288_BURST)
            .map(|index| format!("message-{index}"))
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn sse_allows_one_active_subscriber_per_logical_stream() {
        let (forwarded_tx, _forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        let request = |session_id: Option<&str>| {
            let mut request = Request::builder()
                .method("GET")
                .uri("/acp")
                .header(header::ACCEPT, EVENT_STREAM_MIME_TYPE)
                .header(HEADER_CONNECTION_ID, connection_id.as_str());
            if let Some(session_id) = session_id {
                request = request.header(HEADER_SESSION_ID, session_id);
            }
            request.body(Body::empty()).unwrap()
        };

        let connection_stream = handle_get(registry.clone(), request(None)).await;
        assert_eq!(connection_stream.status(), StatusCode::OK);
        let duplicate_connection_stream = handle_get(registry.clone(), request(None)).await;
        assert_eq!(duplicate_connection_stream.status(), StatusCode::CONFLICT);

        let session_one = handle_get(registry.clone(), request(Some("session-1"))).await;
        assert_eq!(session_one.status(), StatusCode::OK);
        let duplicate_session_one = handle_get(registry.clone(), request(Some("session-1"))).await;
        assert_eq!(duplicate_session_one.status(), StatusCode::CONFLICT);
        let session_two = handle_get(registry.clone(), request(Some("session-2"))).await;
        assert_eq!(session_two.status(), StatusCode::OK);

        for message in [
            "already-read",
            "queued-before-drop-1",
            "queued-before-drop-2",
        ] {
            connection
                .push_connection_stream_for_test(message.to_string())
                .unwrap();
        }
        let mut connection_body = connection_stream.into_body().into_data_stream();
        let first_event = timeout(Duration::from_secs(1), connection_body.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            String::from_utf8(first_event.to_vec()).unwrap(),
            "data: already-read\n\n"
        );
        drop(connection_body);

        connection
            .push_connection_stream_for_test("queued-after-drop".to_string())
            .unwrap();
        let resumed_connection_stream = handle_get(registry.clone(), request(None)).await;
        assert_eq!(resumed_connection_stream.status(), StatusCode::OK);

        connection.shutdown().await;
        let body = timeout(
            Duration::from_secs(1),
            axum::body::to_bytes(resumed_connection_stream.into_body(), 1024),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            String::from_utf8(body.to_vec()).unwrap(),
            concat!(
                "data: queued-before-drop-1\n\n",
                "data: queued-before-drop-2\n\n",
                "data: queued-after-drop\n\n",
            )
        );
    }

    #[tokio::test]
    async fn sse_drains_queued_message_before_connection_close() {
        let (forwarded_tx, _forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        let request = Request::builder()
            .method("GET")
            .uri("/acp")
            .header(header::ACCEPT, EVENT_STREAM_MIME_TYPE)
            .header(HEADER_CONNECTION_ID, connection_id)
            .body(Body::empty())
            .unwrap();
        let response = handle_get(registry, request).await;
        assert_eq!(response.status(), StatusCode::OK);

        connection
            .push_connection_stream_for_test("final-message".to_string())
            .unwrap();
        connection.shutdown().await;

        let body = timeout(
            Duration::from_secs(1),
            axum::body::to_bytes(response.into_body(), 1024),
        )
        .await
        .expect("SSE body should close without hanging")
        .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("data: final-message"));
    }

    #[tokio::test]
    async fn sse_subscribed_after_connection_close_drains_queued_frames() {
        let (forwarded_tx, _forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        connection
            .push_connection_stream_for_test("queued-before-subscribe".to_string())
            .unwrap();
        connection.shutdown().await;

        let request = Request::builder()
            .method("GET")
            .uri("/acp")
            .header(header::ACCEPT, EVENT_STREAM_MIME_TYPE)
            .header(HEADER_CONNECTION_ID, connection_id)
            .body(Body::empty())
            .unwrap();
        let response = handle_get(registry, request).await;
        assert_eq!(response.status(), StatusCode::OK);

        let body = timeout(
            Duration::from_secs(1),
            axum::body::to_bytes(response.into_body(), 1024),
        )
        .await
        .expect("an already-closed SSE stream should end without hanging")
        .unwrap();
        assert_eq!(
            String::from_utf8(body.to_vec()).unwrap(),
            "data: queued-before-subscribe\n\n"
        );
    }

    #[tokio::test]
    async fn post_forwards_header_session_id_to_agent_params() {
        let (forwarded_tx, mut forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/prompt",
            "params": { "prompt": [] }
        })
        .to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/acp")
            .header(header::CONTENT_TYPE, JSON_MIME_TYPE)
            .header(HEADER_CONNECTION_ID, connection_id.as_str())
            .header(HEADER_SESSION_ID, "session-1")
            .body(Body::from(body))
            .unwrap();

        let response = handle_post(State(registry), request).await;

        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let forwarded = timeout(Duration::from_secs(1), forwarded_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            session_id_from_message(&forwarded).as_deref(),
            Some("session-1")
        );
        connection.shutdown().await;
    }

    #[tokio::test]
    async fn post_does_not_apply_session_header_to_cancel_request() {
        let (forwarded_tx, mut forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        let body = json!({
            "jsonrpc": "2.0",
            "method": "$/cancel_request",
            "params": { "requestId": 1 }
        })
        .to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/acp")
            .header(header::CONTENT_TYPE, JSON_MIME_TYPE)
            .header(HEADER_CONNECTION_ID, connection_id.as_str())
            .header(HEADER_SESSION_ID, "session-1")
            .body(Body::from(body))
            .unwrap();

        let response = handle_post(State(registry), request).await;

        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let forwarded = timeout(Duration::from_secs(1), forwarded_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session_id_from_message(&forwarded), None);
        let value = serde_json::to_value(forwarded).unwrap();
        assert_eq!(value["params"], json!({ "requestId": 1 }));
        connection.shutdown().await;
    }

    #[tokio::test]
    async fn post_rejects_session_scoped_method_without_session_id() {
        let (forwarded_tx, mut forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;

        for method in ["session/delete", "session/fork"] {
            let body = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": {}
            })
            .to_string();
            let request = Request::builder()
                .method("POST")
                .uri("/acp")
                .header(header::CONTENT_TYPE, JSON_MIME_TYPE)
                .header(HEADER_CONNECTION_ID, connection_id.as_str())
                .body(Body::from(body))
                .unwrap();

            let response = handle_post(State(registry.clone()), request).await;

            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{method}");
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(body.as_ref(), b"Acp-Session-Id header required", "{method}");
            assert!(forwarded_rx.try_recv().is_err(), "{method}");
        }
        connection.shutdown().await;
    }

    #[tokio::test]
    async fn get_for_unknown_session_returns_not_found_once_unconfirmed_slots_are_used() {
        let (forwarded_tx, _forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;
        let request = |session_id: &str| {
            Request::builder()
                .method("GET")
                .uri("/acp")
                .header(header::ACCEPT, EVENT_STREAM_MIME_TYPE)
                .header(HEADER_CONNECTION_ID, connection_id.as_str())
                .header(HEADER_SESSION_ID, session_id)
                .body(Body::empty())
                .unwrap()
        };

        let mut open = Vec::new();
        for index in 0..crate::connection::MAX_UNCONFIRMED_SESSION_STREAMS {
            let response = handle_get(registry.clone(), request(&format!("made-up-{index}"))).await;
            assert_eq!(response.status(), StatusCode::OK);
            open.push(response);
        }
        for index in 0..100 {
            let response = handle_get(registry.clone(), request(&format!("extra-{index}"))).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        assert_eq!(
            connection.session_stream_count_for_test(),
            crate::connection::MAX_UNCONFIRMED_SESSION_STREAMS
        );

        // Closing the streams forgets the sessions nobody confirmed.
        drop(open);
        assert_eq!(connection.session_stream_count_for_test(), 0);
        connection.shutdown().await;
    }

    #[tokio::test]
    async fn post_with_unknown_session_does_not_allocate_session_stream() {
        let (forwarded_tx, mut forwarded_rx) = mpsc::unbounded_channel();
        let registry = Arc::new(ConnectionRegistry::new(Arc::new(CapturingAgentFactory {
            forwarded: forwarded_tx,
        })));
        let (connection_id, connection) = registry.create_connection().await;

        for index in 0..100 {
            let body = json!({
                "jsonrpc": "2.0",
                "id": index,
                "method": "session/prompt",
                "params": { "prompt": [] }
            })
            .to_string();
            let request = Request::builder()
                .method("POST")
                .uri("/acp")
                .header(header::CONTENT_TYPE, JSON_MIME_TYPE)
                .header(HEADER_CONNECTION_ID, connection_id.as_str())
                .header(HEADER_SESSION_ID, format!("made-up-{index}"))
                .body(Body::from(body))
                .unwrap();
            let response = handle_post(State(registry.clone()), request).await;
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            timeout(Duration::from_secs(1), forwarded_rx.recv())
                .await
                .unwrap()
                .unwrap();
        }

        assert_eq!(connection.session_stream_count_for_test(), 0);
        connection.shutdown().await;
    }
}
