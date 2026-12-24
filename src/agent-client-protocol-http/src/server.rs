use std::{num::NonZeroUsize, sync::Arc};

use agent_client_protocol::{Client, ConnectTo};
use axum::{
    Router,
    extract::{State, WebSocketUpgrade, ws::rejection::WebSocketUpgradeRejection},
    http::{HeaderName, HeaderValue, Method, StatusCode, header, header::InvalidHeaderValue},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::connection::ConnectionRegistry;

/// Configuration for an [`AcpHttpServer`].
///
/// Start with [`ServerOptions::default`] and use the setters or update the
/// public fields directly. Pass the result to [`AcpHttpServer::with_options`].
///
/// # Examples
///
/// ```
/// use agent_client_protocol_http::{CorsOptions, ServerOptions};
///
/// let options = ServerOptions::default()
///     .with_path("/agent")
///     .with_cors(CorsOptions::allow_origins(["https://example.com"])?)
///     .with_health_endpoint(false);
/// assert_eq!(options.path, "/agent");
/// assert!(!options.health_endpoint);
/// # Ok::<(), agent_client_protocol_http::InvalidOriginError>(())
/// ```
///
/// This struct is non-exhaustive, so other crates cannot construct it with a
/// struct literal, even with `..ServerOptions::default()`.
///
/// ```compile_fail
/// use agent_client_protocol_http::ServerOptions;
///
/// let options = ServerOptions {
///     path: "/agent".into(),
///     ..ServerOptions::default()
/// };
/// ```
///
/// # Incoming WebSocket size limits
///
/// A client can split a message across several frames. The server checks
/// each frame's payload size and the total size of the message. If either
/// exceeds its limit, the server disconnects the client without forwarding
/// the message to the agent. The connection can end without a close frame.
///
/// This example allows messages up to 4 MiB in frames of at most 1 MiB each.
///
/// ```
/// use std::num::NonZeroUsize;
///
/// use agent_client_protocol::Agent;
/// use agent_client_protocol_http::{AcpHttpServer, ServerOptions};
///
/// const MIB: usize = 1024 * 1024;
///
/// let options = ServerOptions::default()
///     .with_max_websocket_message_size(NonZeroUsize::new(4 * MIB).unwrap())
///     .with_max_websocket_frame_size(NonZeroUsize::new(MIB).unwrap());
///
/// let app = AcpHttpServer::new(|| Agent.v1())
///     .with_options(options)
///     .into_router();
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ServerOptions {
    /// ACP endpoint path. Defaults to `/acp`.
    pub path: String,
    /// Browser origin policy. Defaults to [`CorsOptions::disabled`].
    pub cors: CorsOptions,
    /// Whether to expose `GET /health`. Defaults to `true`.
    pub health_endpoint: bool,
    /// Maximum size in bytes of a complete incoming WebSocket message.
    /// Defaults to `None`, which uses axum's current limit of 64 MiB.
    pub max_websocket_message_size: Option<NonZeroUsize>,
    /// Maximum payload size in bytes of one incoming WebSocket frame.
    /// Defaults to `None`, which uses axum's current limit of 16 MiB.
    pub max_websocket_frame_size: Option<NonZeroUsize>,
}

impl ServerOptions {
    /// Set the ACP endpoint path.
    #[must_use]
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Set the browser origin policy.
    ///
    /// CORS does not authenticate requests. The built-in CORS layer does not
    /// allow the `Authorization` request header or enable credentialed CORS.
    /// Authentication and custom credential policies belong to the host router.
    #[must_use]
    pub fn with_cors(mut self, cors: CorsOptions) -> Self {
        self.cors = cors;
        self
    }

    /// Enable or disable the `GET /health` endpoint.
    #[must_use]
    pub fn with_health_endpoint(mut self, enabled: bool) -> Self {
        self.health_endpoint = enabled;
        self
    }

    /// Set the maximum size of an incoming WebSocket message in bytes.
    ///
    /// The server disconnects the client if the combined payload of all
    /// frames in a message exceeds this limit. To limit individual frames,
    /// use [`Self::with_max_websocket_frame_size`].
    #[must_use]
    pub fn with_max_websocket_message_size(mut self, bytes: NonZeroUsize) -> Self {
        self.max_websocket_message_size = Some(bytes);
        self
    }

    /// Set the maximum payload size of one incoming WebSocket frame in bytes.
    ///
    /// The server checks the length in the frame header and disconnects the
    /// client if it exceeds this limit. To limit buffering, set this value
    /// at or below the [message limit](Self::max_websocket_message_size).
    #[must_use]
    pub fn with_max_websocket_frame_size(mut self, bytes: NonZeroUsize) -> Self {
        self.max_websocket_frame_size = Some(bytes);
        self
    }
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            path: "/acp".to_string(),
            cors: CorsOptions::default(),
            health_endpoint: true,
            max_websocket_message_size: None,
            max_websocket_frame_size: None,
        }
    }
}

/// An origin passed to [`CorsOptions::allow_origins`] is not a valid HTTP
/// header value.
///
/// [`std::error::Error::source`] returns the underlying header error.
#[derive(Debug)]
pub struct InvalidOriginError {
    origin: String,
    source: InvalidHeaderValue,
}

impl InvalidOriginError {
    /// The rejected origin.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }
}

impl std::fmt::Display for InvalidOriginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid CORS origin {:?}", self.origin)
    }
}

impl std::error::Error for InvalidOriginError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Browser origin policy for HTTP CORS and WebSocket upgrades.
///
/// This is not authentication: requests without an `Origin` header are accepted
/// by the origin check. Enforce authentication in the host router.
///
/// Build a policy with [`Self::disabled`] (the default),
/// [`Self::allow_origins`], or [`Self::allow_any_origin`]. Policies compare
/// with `==`:
///
/// ```
/// use agent_client_protocol_http::CorsOptions;
///
/// assert_eq!(CorsOptions::default(), CorsOptions::disabled());
/// assert_ne!(CorsOptions::allow_any_origin(), CorsOptions::disabled());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CorsOptions {
    policy: CorsPolicy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum CorsPolicy {
    #[default]
    Disabled,
    AllowOrigins(Vec<HeaderValue>),
    AllowAnyOrigin,
}

impl CorsOptions {
    /// Disable cross-origin HTTP access and reject WebSocket browser origins.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            policy: CorsPolicy::Disabled,
        }
    }

    /// Allow any browser origin, without enabling credentialed CORS.
    #[must_use]
    pub fn allow_any_origin() -> Self {
        Self {
            policy: CorsPolicy::AllowAnyOrigin,
        }
    }

    /// Allow only the given browser origins.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidOriginError`] if an origin is not a valid HTTP header
    /// value.
    pub fn allow_origins<I, S>(origins: I) -> Result<Self, InvalidOriginError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let origins = origins
            .into_iter()
            .map(|origin| {
                let origin = origin.as_ref();
                HeaderValue::from_str(origin).map_err(|source| InvalidOriginError {
                    origin: origin.to_owned(),
                    source,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            policy: CorsPolicy::AllowOrigins(origins),
        })
    }

    fn allow_origin_layer(&self) -> Option<AllowOrigin> {
        match &self.policy {
            CorsPolicy::Disabled => None,
            CorsPolicy::AllowOrigins(origins) => Some(AllowOrigin::list(origins.clone())),
            CorsPolicy::AllowAnyOrigin => Some(AllowOrigin::any()),
        }
    }

    fn allows_origin(&self, origin: Option<&HeaderValue>) -> bool {
        let Some(origin) = origin else {
            return true;
        };
        match &self.policy {
            CorsPolicy::Disabled => false,
            CorsPolicy::AllowOrigins(origins) => origins.iter().any(|allowed| allowed == origin),
            CorsPolicy::AllowAnyOrigin => true,
        }
    }
}

/// Serves ACP agents over HTTP/SSE and WebSocket as an [`axum::Router`].
///
/// [`Self::new`] takes a factory that builds one agent component per
/// connection. The server calls it once for each WebSocket upgrade and for each
/// `initialize` POST without an `Acp-Connection-Id` header. If the Agent
/// rejects that POST, the server returns the JSON-RPC error and closes the
/// connection. This includes errors with `id: null` for invalid request IDs.
/// Otherwise the component runs until the client sends `DELETE` or disconnects.
/// If the component ends first, the server closes the WebSocket with code
/// `1000`, or `1011` if the component returned an error.
///
/// Use [`Self::with_options`] to configure the endpoint path, browser origins,
/// the `/health` route, and
/// [incoming WebSocket size limits](ServerOptions#incoming-websocket-size-limits).
///
/// A session-scoped SSE `GET` (with `Acp-Session-Id`) opens the stream of a
/// session the agent has named on that connection: in a `session/new` or
/// `session/fork` result, in a result for a request scoped to the session, or
/// in a request or notification it sent. A client may also open up to 16
/// streams for sessions not named yet, such as one it is about to
/// `session/load`. Those streams are dropped when the client closes them
/// before the agent names the session. Any other session ID gets
/// `404 Not Found`. A successful `session/close` or `session/delete` forgets
/// the session.
///
/// The transport forwards JSON-RPC messages unchanged, so the component decides
/// which protocol versions it speaks. To serve ACP v1 and v2 on one endpoint,
/// return an `AgentProtocolRouter`
/// from the factory (requires the core `unstable_protocol_v2` feature):
///
/// ```no_run
/// use agent_client_protocol::{v1, v2};
/// use agent_client_protocol::{Agent, Client, ConnectTo, on_receive_request};
/// use agent_client_protocol_http::AcpHttpServer;
///
/// fn v1_agent() -> impl ConnectTo<Client> {
///     Agent.v1().on_receive_request(
///         async |init: v1::schema::InitializeRequest, responder, _cx| {
///             responder.respond(v1::schema::InitializeResponse::new(init.protocol_version))
///         },
///         on_receive_request!(),
///     )
/// }
///
/// fn v2_agent() -> impl ConnectTo<Client> {
///     Agent.v2().on_receive_request(
///         async |init: v2::schema::InitializeRequest, responder, _cx| {
///             responder.respond(v2::schema::InitializeResponse::new(
///                 init.protocol_version,
///                 v2::schema::Implementation::new("example", "0.1.0"),
///             ))
///         },
///         on_receive_request!(),
///     )
/// }
///
/// # async fn serve() -> Result<(), Box<dyn std::error::Error>> {
/// let app = AcpHttpServer::new(|| {
///     Agent
///         .protocol_router()
///         .with_v1(v1_agent())
///         .with_v2(v2_agent())
/// })
/// .into_router();
///
/// let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
/// axum::serve(listener, app).await?;
/// # Ok(())
/// # }
/// ```
pub struct AcpHttpServer {
    registry: Arc<ConnectionRegistry>,
    options: ServerOptions,
}

impl std::fmt::Debug for AcpHttpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpHttpServer")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl AcpHttpServer {
    /// Create a server that calls `factory` once per ACP connection.
    ///
    /// The server starts with [`ServerOptions::default`].
    pub fn new<F, C>(factory: F) -> Self
    where
        F: Fn() -> C + Send + Sync + 'static,
        C: ConnectTo<Client>,
    {
        Self {
            registry: Arc::new(ConnectionRegistry::new(Arc::new(factory))),
            options: ServerOptions::default(),
        }
    }

    /// Replace the server's [configuration](ServerOptions).
    #[must_use]
    pub fn with_options(mut self, options: ServerOptions) -> Self {
        self.options = options;
        self
    }

    /// Build the axum router.
    ///
    /// The router serves `POST`, `GET`, and `DELETE` on
    /// [`ServerOptions::path`] and, unless disabled, `GET /health`. Nest or
    /// merge it into a larger router to add authentication or other routes.
    ///
    /// # Panics
    ///
    /// Panics if [`ServerOptions::path`] is empty or does not start with `/`,
    /// or if it is `/health` while [`ServerOptions::health_endpoint`] is
    /// enabled. These are the conditions under which [`Router::route`] panics.
    pub fn into_router(self) -> Router {
        let server = Arc::new(self);
        let options = &server.options;
        let mut router = Router::new()
            .route(
                &options.path,
                post(crate::http_server::handle_post)
                    .delete(crate::http_server::handle_delete)
                    .with_state(server.registry.clone()),
            )
            .route(&options.path, get(handle_get).with_state(server.clone()));

        if options.health_endpoint {
            router = router.route("/health", get(health));
        }

        if let Some(allow_origin) = options.cors.allow_origin_layer() {
            router = router.layer(default_cors(allow_origin));
        }

        router
    }
}

async fn health() -> &'static str {
    "ok"
}

fn default_cors(allow_origin: AllowOrigin) -> CorsLayer {
    CorsLayer::new()
        .allow_origin(allow_origin)
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers([
            header::CONTENT_TYPE,
            header::ACCEPT,
            HeaderName::from_static("acp-connection-id"),
            HeaderName::from_static("acp-session-id"),
            header::SEC_WEBSOCKET_VERSION,
            header::SEC_WEBSOCKET_KEY,
            header::CONNECTION,
            header::UPGRADE,
        ])
        .expose_headers([
            HeaderName::from_static("acp-connection-id"),
            HeaderName::from_static("acp-session-id"),
        ])
}

async fn handle_get(
    ws_upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    State(server): State<Arc<AcpHttpServer>>,
    request: axum::http::Request<axum::body::Body>,
) -> Response {
    let registry = server.registry.clone();
    let Ok(mut upgrade) = ws_upgrade else {
        return crate::http_server::handle_get(registry, request).await;
    };

    let options = &server.options;
    if !options
        .cors
        .allows_origin(request.headers().get(header::ORIGIN))
    {
        return (StatusCode::FORBIDDEN, "WebSocket origin not allowed").into_response();
    }
    if let Some(limit) = options.max_websocket_message_size {
        upgrade = upgrade.max_message_size(limit.get());
    }
    if let Some(limit) = options.max_websocket_frame_size {
        upgrade = upgrade.max_frame_size(limit.get());
    }
    crate::websocket_server::handle_ws_upgrade(registry, upgrade)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::{Agent, Channel, Error, RawJsonRpcMessage, TransportFrame};
    use async_tungstenite::{
        WebSocketStream,
        tokio::{ConnectStream, connect_async},
        tungstenite::{
            Message,
            protocol::frame::{
                CloseFrame, Frame,
                coding::{CloseCode, Data, OpCode},
            },
        },
    };
    use axum::body::Body;
    use futures::StreamExt as _;
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tower::{Layer as _, ServiceExt as _, service_fn};

    #[test]
    fn invalid_origin_reports_the_origin_and_header_error() {
        let error = CorsOptions::allow_origins(["https://ok.example", "bad\norigin"])
            .expect_err("a newline is not a valid header value");
        assert_eq!(error.origin(), "bad\norigin");
        assert_eq!(error.to_string(), "invalid CORS origin \"bad\\norigin\"");
        assert!(std::error::Error::source(&error).is_some());
    }

    fn build_router(options: ServerOptions) {
        drop(
            AcpHttpServer::new(|| agent_client_protocol::Agent.v1())
                .with_options(options)
                .into_router(),
        );
    }

    #[test]
    #[should_panic(expected = "Paths must start with a `/`")]
    fn into_router_panics_on_a_path_without_a_leading_slash() {
        build_router(ServerOptions::default().with_path("acp"));
    }

    #[test]
    #[should_panic(expected = "Paths must start with a `/`")]
    fn into_router_panics_on_an_empty_path() {
        build_router(ServerOptions::default().with_path(""));
    }

    #[test]
    #[should_panic(expected = "Overlapping method route")]
    fn into_router_panics_when_the_path_is_the_health_route() {
        build_router(ServerOptions::default().with_path("/health"));
    }

    #[test]
    fn into_router_accepts_the_health_path_without_the_health_route() {
        build_router(
            ServerOptions::default()
                .with_path("/health")
                .with_health_endpoint(false),
        );
    }

    async fn send_notification(client: &mut WebSocketStream<ConnectStream>, frame_sizes: &[usize]) {
        const PING: &str = r#"{"jsonrpc":"2.0","method":"_test/ping","params":{}}"#;
        // Trailing spaces count toward the byte limits without changing the JSON.
        let message_size = frame_sizes.iter().sum::<usize>();
        let text = format!("{PING:<message_size$}");
        let mut remaining = text.as_bytes();
        let mut opcode = Data::Text;
        for &size in frame_sizes {
            let (payload, rest) = remaining.split_at(size);
            let frame = Frame::message(payload.to_vec(), OpCode::Data(opcode), rest.is_empty());
            client.send(Message::Frame(frame)).await.unwrap();
            remaining = rest;
            opcode = Data::Continue;
        }
    }

    // Each slice lists the frame payload sizes in bytes for one notification.
    async fn check_websocket_limits(
        options: ServerOptions,
        accepted_frame_sizes: &[usize],
        rejected_frame_sizes: Option<&[usize]>,
    ) {
        let (agents_tx, mut agents_rx) = mpsc::unbounded_channel();
        let server = AcpHttpServer::new(move || {
            let (agent, transport) = Channel::duplex();
            agents_tx.send(agent).unwrap();
            transport
        })
        .with_options(options);
        let registry = server.registry.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = server.into_router();
        let server_task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        timeout(Duration::from_secs(5), async {
            let (mut client, _) = connect_async(format!("ws://{addr}/acp")).await.unwrap();
            let mut agent = agents_rx.recv().await.unwrap();
            send_notification(&mut client, accepted_frame_sizes).await;
            assert!(matches!(
                agent.rx.next().await,
                Some(TransportFrame::Single(RawJsonRpcMessage::Notification(notification)))
                    if notification.method.as_ref() == "_test/ping"
            ));
            assert_eq!(registry.len().await, 1);

            if let Some(frame_sizes) = rejected_frame_sizes {
                send_notification(&mut client, frame_sizes).await;
                // A receive error can drop the socket without a close handshake.
                assert!(matches!(
                    client.next().await,
                    None | Some(Err(_) | Ok(Message::Close(_)))
                ));
            } else {
                client.close(None).await.unwrap();
            }
            assert!(
                agent.rx.next().await.is_none(),
                "unexpected message reached the agent"
            );
            assert_eq!(registry.len().await, 0);
        })
        .await
        .expect("WebSocket delivery and cleanup timed out");
        server_task.abort();
    }

    #[tokio::test]
    async fn websocket_defaults_allow_messages_above_custom_limits() {
        check_websocket_limits(ServerOptions::default(), &[257], None).await;
    }

    #[tokio::test]
    async fn websocket_message_limit_is_inclusive() {
        let options = ServerOptions::default()
            .with_max_websocket_message_size(NonZeroUsize::new(256).unwrap());
        check_websocket_limits(options, &[256], Some(&[257])).await;
    }

    #[tokio::test]
    async fn websocket_frame_limit_allows_larger_fragmented_messages() {
        let options =
            ServerOptions::default().with_max_websocket_frame_size(NonZeroUsize::new(128).unwrap());
        check_websocket_limits(options, &[128, 128], Some(&[129])).await;
    }

    #[tokio::test]
    async fn websocket_limits_apply_to_each_frame_and_the_whole_message() {
        let options = ServerOptions::default()
            .with_max_websocket_message_size(NonZeroUsize::new(256).unwrap())
            .with_max_websocket_frame_size(NonZeroUsize::new(128).unwrap());
        check_websocket_limits(options.clone(), &[128], Some(&[129])).await;
        check_websocket_limits(options, &[128, 128], Some(&[128, 128, 1])).await;
    }

    struct ExitingAgent(Result<(), Error>);

    impl ConnectTo<Client> for ExitingAgent {
        fn connect_to(
            self,
            _client: impl ConnectTo<Agent>,
        ) -> impl Future<Output = Result<(), Error>> {
            std::future::ready(self.0)
        }
    }

    #[tokio::test]
    async fn websocket_close_frame_tells_whether_the_agent_failed() {
        for (result, code, reason) in [
            (Ok(()), CloseCode::Normal, "agent exited"),
            (
                Err(Error::internal_error()),
                CloseCode::Error,
                "agent failed",
            ),
        ] {
            let server = AcpHttpServer::new(move || ExitingAgent(result.clone()));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let router = server.into_router();
            let server_task =
                tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

            let (mut client, _) = connect_async(format!("ws://{addr}/acp")).await.unwrap();
            let message = timeout(Duration::from_secs(5), client.next())
                .await
                .expect("the server should close the WebSocket");

            let expected = CloseFrame {
                code,
                reason: reason.into(),
            };
            assert_eq!(message.unwrap().unwrap(), Message::Close(Some(expected)));
            server_task.abort();
        }
    }

    #[test]
    fn cors_is_disabled_by_default() {
        assert_eq!(ServerOptions::default().cors, CorsOptions::disabled());
    }

    #[test]
    fn disabled_cors_rejects_browser_origin_for_websockets() {
        let origin = HeaderValue::from_static("http://localhost:5173");

        assert!(CorsOptions::disabled().allows_origin(None));
        assert!(!CorsOptions::disabled().allows_origin(Some(&origin)));
    }

    #[test]
    fn cors_allowlist_matches_configured_origins() {
        let allowed = HeaderValue::from_static("http://localhost:5173");
        let denied = HeaderValue::from_static("http://localhost:3000");
        let cors = CorsOptions::allow_origins(["http://localhost:5173"]).unwrap();

        assert!(cors.allows_origin(None));
        assert!(cors.allows_origin(Some(&allowed)));
        assert!(!cors.allows_origin(Some(&denied)));
    }

    #[test]
    fn explicit_allow_any_origin_accepts_browser_origins() {
        let origin = HeaderValue::from_static("https://example.com");

        assert!(CorsOptions::allow_any_origin().allows_origin(Some(&origin)));
    }

    #[tokio::test]
    async fn allow_any_origin_uses_wildcard_cors_header() {
        let response = default_cors(
            CorsOptions::allow_any_origin()
                .allow_origin_layer()
                .expect("CORS layer"),
        )
        .layer(service_fn(|_: axum::http::Request<Body>| async {
            Ok::<_, std::convert::Infallible>(Response::new(Body::empty()))
        }))
        .oneshot(
            axum::http::Request::builder()
                .header(header::ORIGIN, "https://example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("*"))
        );
        assert!(response.headers().get(header::VARY).is_none());
    }

    #[tokio::test]
    async fn allowlisted_origins_vary_by_origin() {
        let response = default_cors(
            CorsOptions::allow_origins(["https://example.com"])
                .unwrap()
                .allow_origin_layer()
                .expect("CORS layer"),
        )
        .layer(service_fn(|_: axum::http::Request<Body>| async {
            Ok::<_, std::convert::Infallible>(Response::new(Body::empty()))
        }))
        .oneshot(
            axum::http::Request::builder()
                .header(header::ORIGIN, "https://example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("https://example.com"))
        );
        assert_eq!(
            response.headers().get(header::VARY),
            Some(&HeaderValue::from_static("origin"))
        );
    }
}
