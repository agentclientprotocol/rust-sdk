//! Exercises version negotiation and session setup through a conductor chain with v2 proxies and agents.

#![cfg(feature = "unstable_protocol_v2")]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use agent_client_protocol::{
    Agent, Builder, ByteStreams, Client, Conductor, ConnectTo, ConnectionTo, DynConnectTo, Error,
    JsonRpcRequest, JsonRpcResponse, Proxy, UntypedMessage,
};
use agent_client_protocol::{schema::ProtocolVersion, v1::schema as v1, v2::schema as v2};
use agent_client_protocol_conductor::{
    ConductorImpl, InstantiateProxies, InstantiateProxiesAndAgent, InstantiatedChain,
    InstantiatedProxies, ProxiesAndAgent, SelectedInitializeRequest,
};
use futures::{StreamExt as _, channel::mpsc};
use serde::{Deserialize, Serialize};
use tokio::io::duplex;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "initialize", response = v2::InitializeResponse)]
struct ExtendedInitializeRequest {
    #[serde(flatten)]
    initialize: v2::InitializeRequest,
    #[serde(
        rename = "_futureInitializeField",
        skip_serializing_if = "Option::is_none"
    )]
    future_initialize_field: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "initialize", response = ExtendedInitializeResponse)]
struct ResponseExtensionInitializeRequest {
    #[serde(flatten)]
    initialize: v2::InitializeRequest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonRpcResponse)]
struct ExtendedInitializeResponse {
    #[serde(flatten)]
    initialize: v2::InitializeResponse,
    #[serde(rename = "_futureInitializeResponseField")]
    future_initialize_response_field: serde_json::Value,
}

fn meta(key: &str, value: &str) -> v2::Meta {
    let mut meta = v2::Meta::new();
    meta.insert(key.to_owned(), serde_json::Value::String(value.to_owned()));
    meta
}

fn initialize_request() -> v2::InitializeRequest {
    let info = v2::Implementation::new("v2-test-client", "1.2.3")
        .title("V2 Test Client")
        .meta(meta("implementation", "client"));
    let capabilities = v2::ClientCapabilities::new().meta(meta("capability", "client-capability"));

    v2::InitializeRequest::new(ProtocolVersion::V2, info)
        .capabilities(capabilities)
        .meta(meta("request", "client-request"))
}

fn initialize_response() -> v2::InitializeResponse {
    let info = v2::Implementation::new("v2-test-agent", "4.5.6")
        .title("V2 Test Agent")
        .meta(meta("implementation", "agent"));
    let session = v2::SessionCapabilities::new().meta(meta("capability", "session-capability"));
    let capabilities = v2::AgentCapabilities::new()
        .session(session)
        .meta(meta("capability", "agent-capability"));
    let auth_method = v2::AuthMethod::Agent(
        v2::AuthMethodAgent::new("agent-auth", "Agent authentication")
            .description("Authenticate through the agent")
            .meta(meta("auth", "agent-auth-method")),
    );

    v2::InitializeResponse::new(ProtocolVersion::V2, info)
        .capabilities(capabilities)
        .auth_methods(vec![auth_method])
        .meta(meta("response", "agent-response"))
}

fn recording_agent(
    expected_request: v2::InitializeRequest,
    response: v2::InitializeResponse,
    sequence: Arc<AtomicUsize>,
    expected_sequence: usize,
) -> impl ConnectTo<Client> {
    Agent.v2().on_receive_request(
        async move |request: v2::InitializeRequest, responder, _cx| {
            assert_eq!(
                sequence.fetch_add(1, Ordering::SeqCst),
                expected_sequence,
                "v2 agent initialized out of order"
            );
            assert_eq!(request, expected_request);
            responder.respond(response.clone())
        },
        agent_client_protocol::on_receive_request!(),
    )
}

enum InitializeMutation {
    ProtocolVersion,
    Metadata,
}

struct MutatingInstantiator {
    agent: DynConnectTo<Client>,
    mutation: InitializeMutation,
}

impl InstantiateProxiesAndAgent for MutatingInstantiator {
    fn instantiate_proxies_and_agent(
        self: Box<Self>,
        request: SelectedInitializeRequest,
    ) -> futures::future::BoxFuture<'static, Result<InstantiatedChain, Error>> {
        let SelectedInitializeRequest::V2(mut request) = request else {
            return Box::pin(async {
                Err(Error::internal_error()
                    .data("v1 initialization unexpectedly selected in v2 test"))
            });
        };
        match self.mutation {
            InitializeMutation::ProtocolVersion => {
                request.protocol_version = ProtocolVersion::from(3_u16);
            }
            InitializeMutation::Metadata => {
                request = request.meta(meta("instantiator", "modified"));
            }
        }
        let agent = self.agent;
        Box::pin(async move { Ok(InstantiatedChain::new(request, Vec::new(), agent)) })
    }
}

struct VersionMutatingProxyInstantiator;

impl InstantiateProxies for VersionMutatingProxyInstantiator {
    fn instantiate_proxies(
        self: Box<Self>,
        request: SelectedInitializeRequest,
    ) -> futures::future::BoxFuture<'static, Result<InstantiatedProxies, Error>> {
        let SelectedInitializeRequest::V2(mut request) = request else {
            return Box::pin(async {
                Err(Error::internal_error()
                    .data("v1 proxy initialization unexpectedly selected in v2 test"))
            });
        };
        request.protocol_version = ProtocolVersion::from(3_u16);
        Box::pin(async move { Ok(InstantiatedProxies::new(request, Vec::new())) })
    }
}

struct RecordingPassthroughProxy {
    expected_request: v2::InitializeRequest,
    sequence: Arc<AtomicUsize>,
}

impl ConnectTo<Conductor> for RecordingPassthroughProxy {
    async fn connect_to(
        self,
        client: impl ConnectTo<Proxy>,
    ) -> Result<(), agent_client_protocol::Error> {
        let expected_request = self.expected_request;
        let sequence = self.sequence;

        Proxy
            .v2()
            .name("v2-passthrough-proxy")
            .on_receive_request_from(
                Client,
                async move |request: v2::InitializeProxyRequest,
                            responder,
                            cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
                    assert_eq!(
                        sequence.fetch_add(1, Ordering::SeqCst),
                        0,
                        "v2 proxy must initialize before the agent"
                    );
                    assert_eq!(request.initialize, expected_request);

                    cx.send_request_to(Agent, request.initialize)
                        .map(|response| Ok(response.into()))
                        .forward_response_to(responder)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request_from(
                Client,
                async move |request: v2::NewSessionRequest,
                            responder,
                            cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
                    cx.send_request_to(Agent, request)
                        .forward_response_to(responder)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_to(client)
            .await
    }
}

async fn run_with_conductor(
    components: impl InstantiateProxiesAndAgent + 'static,
    editor_task: impl AsyncFnOnce(agent_client_protocol::v2::ConnectionTo<Agent>) -> Result<(), Error>,
) -> Result<(), Error> {
    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());

    Client
        .v2()
        .name("v2-editor")
        .with_spawned(|_cx| async move {
            ConductorImpl::new_agent("v2-conductor", components)
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
        })
        .connect_with(transport, editor_task)
        .await
}

async fn run_raw_client_with_conductor(
    components: impl InstantiateProxiesAndAgent + 'static,
    editor_task: impl AsyncFnOnce(ConnectionTo<Agent>) -> Result<(), Error>,
) -> Result<(), Error> {
    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());

    Builder::new(Client)
        .name("raw-v2-editor")
        .with_spawned(|_cx| async move {
            ConductorImpl::new_agent("v2-conductor", components)
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
        })
        .connect_with(transport, editor_task)
        .await
}

async fn assert_invalid_final_agent_initialize_response(
    response: serde_json::Value,
) -> Result<(), Error> {
    let agent = Builder::new(Agent).on_receive_request(
        async move |request: UntypedMessage, responder, _cx| {
            assert_eq!(request.method(), "initialize");
            assert_eq!(
                request.params().get("protocolVersion"),
                Some(&serde_json::json!(2))
            );
            responder.respond(response.clone())
        },
        agent_client_protocol::on_receive_request!(),
    );

    run_with_conductor(ProxiesAndAgent::new(agent), async move |cx| {
        let error = cx
            .send_request(initialize_request())
            .block_task()
            .await
            .expect_err("the conductor must reject an invalid final-agent response");
        assert!(
            error.to_string().contains("protocol version")
                || error.to_string().contains("protocolVersion"),
            "unexpected initialize response validation error: {error:?}"
        );
        Ok(())
    })
    .await
}

async fn assert_raw_initialize_rejected(
    params: serde_json::Value,
    expected_error: &str,
    expected_code: i32,
) -> Result<(), Error> {
    run_raw_client_with_conductor(ProxiesAndAgent::new(Agent.v2()), async move |cx| {
        let request = UntypedMessage {
            method: "initialize".to_string(),
            params,
        };
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            cx.send_request(request).block_task(),
        )
        .await
        .expect("invalid initialize request should not hang")
        .expect_err("invalid initialize request must be rejected");
        assert_eq!(i32::from(error.code), expected_code);
        assert!(
            error.to_string().contains(expected_error),
            "unexpected initialize rejection: {error:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn v2_initialize_preserves_request_and_response_through_conductor() -> Result<(), Error> {
    let request = initialize_request();
    let response = initialize_response();
    let sequence = Arc::new(AtomicUsize::new(0));
    let agent = recording_agent(request.clone(), response.clone(), Arc::clone(&sequence), 0);

    run_with_conductor(ProxiesAndAgent::new(agent), async move |cx| {
        let received = cx.send_request(request).block_task().await?;
        assert_eq!(received, response);
        Ok(())
    })
    .await?;

    assert_eq!(sequence.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn v2_initialize_preserves_unknown_response_fields() -> Result<(), Error> {
    let request = ResponseExtensionInitializeRequest {
        initialize: initialize_request(),
    };
    let response = ExtendedInitializeResponse {
        initialize: initialize_response(),
        future_initialize_response_field: serde_json::json!({
            "preserved": true,
        }),
    };
    let expected_request = request.clone();
    let expected_response = response.clone();
    let agent = Agent.v2().on_receive_request(
        async move |request: ResponseExtensionInitializeRequest, responder, _cx| {
            assert_eq!(request, expected_request);
            responder.respond(expected_response.clone())
        },
        agent_client_protocol::on_receive_request!(),
    );

    run_with_conductor(ProxiesAndAgent::new(agent), async move |cx| {
        let received = cx.send_request(request).block_task().await?;
        assert_eq!(received, response);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn v2_instantiator_cannot_change_selected_protocol_version() -> Result<(), Error> {
    let request = initialize_request();
    let response = initialize_response();
    let sequence = Arc::new(AtomicUsize::new(0));
    let agent = recording_agent(request.clone(), response.clone(), Arc::clone(&sequence), 0);
    let instantiator = MutatingInstantiator {
        agent: DynConnectTo::new(agent),
        mutation: InitializeMutation::ProtocolVersion,
    };

    run_with_conductor(instantiator, async move |cx| {
        let received = cx.send_request(request).block_task().await?;
        assert_eq!(received, response);
        Ok(())
    })
    .await?;

    assert_eq!(sequence.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn v2_modified_typed_request_becomes_authoritative() -> Result<(), Error> {
    let initialize = initialize_request();
    let request = ExtendedInitializeRequest {
        initialize: initialize.clone(),
        future_initialize_field: Some(serde_json::json!({
            "preserved-only-while-unchanged": true,
        })),
    };
    let mut expected_initialize = initialize.meta(meta("instantiator", "modified"));
    expected_initialize.protocol_version = ProtocolVersion::V2;
    let expected_request = ExtendedInitializeRequest {
        initialize: expected_initialize,
        future_initialize_field: None,
    };
    let response = initialize_response();
    let expected_response = response.clone();
    let agent = Agent.v2().on_receive_request(
        async move |request: ExtendedInitializeRequest, responder, _cx| {
            assert_eq!(request, expected_request);
            responder.respond(expected_response.clone())
        },
        agent_client_protocol::on_receive_request!(),
    );
    let instantiator = MutatingInstantiator {
        agent: DynConnectTo::new(agent),
        mutation: InitializeMutation::Metadata,
    };

    run_with_conductor(instantiator, async move |cx| {
        let received = cx.send_request(request).block_task().await?;
        assert_eq!(received, response);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn v2_final_agent_initialize_response_requires_protocol_version() -> Result<(), Error> {
    let mut response =
        serde_json::to_value(initialize_response()).map_err(Error::into_internal_error)?;
    response
        .as_object_mut()
        .expect("initialize response should serialize as an object")
        .remove("protocolVersion");
    assert_invalid_final_agent_initialize_response(response).await
}

#[tokio::test]
async fn v2_final_agent_initialize_response_must_match_selected_version() -> Result<(), Error> {
    let mut response =
        serde_json::to_value(initialize_response()).map_err(Error::into_internal_error)?;
    response["protocolVersion"] = serde_json::json!(1);
    assert_invalid_final_agent_initialize_response(response).await
}

#[tokio::test]
async fn v2_conductor_rejects_invalid_protocol_versions_with_responses() -> Result<(), Error> {
    assert_raw_initialize_rejected(
        serde_json::json!({}),
        "protocolVersion must be a valid ACP protocol version",
        -32602,
    )
    .await?;
    // A request below v1 does not select v2, so the conductor keeps v1's
    // fallback-to-latest rule; `v1_chain_equivalence.rs` covers it.
    assert_raw_initialize_rejected(
        serde_json::json!({ "protocolVersion": "2" }),
        "protocolVersion must be a valid ACP protocol version",
        -32602,
    )
    .await
}

#[tokio::test]
async fn v2_proxy_initialize_precedes_agent_initialize() -> Result<(), Error> {
    let request = initialize_request();
    let response = initialize_response();
    let sequence = Arc::new(AtomicUsize::new(0));
    let agent = recording_agent(request.clone(), response.clone(), Arc::clone(&sequence), 1);
    let proxy = RecordingPassthroughProxy {
        expected_request: request.clone(),
        sequence: Arc::clone(&sequence),
    };

    run_with_conductor(ProxiesAndAgent::new(agent).proxy(proxy), async move |cx| {
        let received = cx.send_request(request).block_task().await?;
        assert_eq!(received, response);
        Ok(())
    })
    .await?;

    assert_eq!(sequence.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn v2_tracing_without_user_proxies_uses_version_neutral_bridge() -> Result<(), Error> {
    let request = initialize_request();
    let response = initialize_response();
    let sequence = Arc::new(AtomicUsize::new(0));
    let agent = recording_agent(request.clone(), response.clone(), Arc::clone(&sequence), 0);
    let components = ProxiesAndAgent::new(agent);
    let (trace_tx, _trace_rx) = mpsc::unbounded();
    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());

    Client
        .v2()
        .name("v2-editor")
        .with_spawned(|_cx| async move {
            ConductorImpl::new_agent("v2-conductor", components)
                .trace_to(trace_tx)
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
        })
        .connect_with(transport, async move |cx| {
            let received = cx.send_request(request).block_task().await?;
            assert_eq!(received, response);
            Ok(())
        })
        .await?;

    assert_eq!(sequence.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn v2_nested_proxy_instantiator_cannot_change_selected_version() -> Result<(), Error> {
    let request = initialize_request();
    let response = initialize_response();
    let sequence = Arc::new(AtomicUsize::new(0));
    let agent = recording_agent(request.clone(), response.clone(), Arc::clone(&sequence), 0);
    let nested_conductor =
        ConductorImpl::new_proxy("version-mutating-proxy", VersionMutatingProxyInstantiator);

    run_with_conductor(
        ProxiesAndAgent::new(agent).proxy(nested_conductor),
        async move |cx| {
            let received = cx.send_request(request).block_task().await?;
            assert_eq!(received, response);
            Ok(())
        },
    )
    .await?;

    assert_eq!(sequence.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn v2_nested_proxy_instantiation_failure_is_flushed_and_remains_failed() -> Result<(), Error>
{
    let failing_proxy = |_request: SelectedInitializeRequest| async move {
        Err::<InstantiatedProxies, Error>(
            Error::invalid_request().data("nested instantiator refused the chain"),
        )
    };
    let nested_conductor = ConductorImpl::new_proxy("failing-proxy", failing_proxy);
    let request = initialize_request();

    run_with_conductor(
        ProxiesAndAgent::new(Agent.v2()).proxy(nested_conductor),
        async move |cx| {
            for attempt in 1..=2 {
                let error = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    cx.send_request(request.clone()).block_task(),
                )
                .await
                .expect("nested proxy rejection should not hang")
                .expect_err("failing nested instantiator must reject initialize");
                assert!(
                    error
                        .to_string()
                        .contains("nested instantiator refused the chain"),
                    "unexpected nested proxy rejection on attempt {attempt}: {error:?}"
                );
            }
            Ok(())
        },
    )
    .await
}

#[tokio::test]
async fn v2_session_new_preserves_request_and_response_through_proxy() -> Result<(), Error> {
    let initialize_request = initialize_request();
    let initialize_response = initialize_response();
    let session_request = v2::NewSessionRequest::new("/v2-session")
        .additional_directories(["/v2-session/workspace"])
        .meta(meta("request", "session-request"));
    let session_response = v2::NewSessionResponse::new(v2::SessionId::new("v2-session"))
        .meta(meta("response", "session-response"));
    let expected_initialize = initialize_request.clone();
    let expected_session = session_request.clone();
    let agent_initialize_response = initialize_response.clone();
    let agent_session_response = session_response.clone();
    let session_update = UntypedMessage {
        method: "session/update".to_string(),
        params: serde_json::json!({
            "sessionId": "v2-session",
            "update": {
                "sessionUpdate": "future_update",
                "payload": {
                    "preserved": true,
                },
            },
        }),
    };
    let agent_session_update = session_update.clone();
    let sequence = Arc::new(AtomicUsize::new(0));
    let proxy = RecordingPassthroughProxy {
        expected_request: initialize_request.clone(),
        sequence: Arc::clone(&sequence),
    };
    let agent = Agent
        .v2()
        .on_receive_request(
            async move |request: v2::InitializeRequest, responder, _cx| {
                assert_eq!(request, expected_initialize);
                responder.respond(agent_initialize_response.clone())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::NewSessionRequest, responder, cx| {
                assert_eq!(request, expected_session);
                responder.respond(agent_session_response.clone())?;
                cx.send_notification(agent_session_update.clone())
            },
            agent_client_protocol::on_receive_request!(),
        );

    let components = ProxiesAndAgent::new(agent).proxy(proxy);
    let (update_tx, mut update_rx) = mpsc::unbounded();
    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());
    Client
        .v2()
        .on_receive_notification(
            async move |notification: UntypedMessage, _cx| {
                update_tx
                    .unbounded_send(notification)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .name("v2-editor")
        .with_spawned(|_cx| async move {
            ConductorImpl::new_agent("v2-conductor", components)
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
        })
        .connect_with(transport, async move |cx| {
            let received_initialize = cx.send_request(initialize_request).block_task().await?;
            assert_eq!(received_initialize, initialize_response);

            let received_session = cx.send_request(session_request).block_task().await?;
            assert_eq!(received_session, session_response);

            let received_update =
                tokio::time::timeout(std::time::Duration::from_secs(2), update_rx.next())
                    .await
                    .expect("post-session update should not hang")
                    .ok_or_else(|| Error::internal_error().data("session update channel closed"))?;
            assert_eq!(received_update, session_update);
            Ok(())
        })
        .await?;

    Ok(())
}

#[tokio::test]
async fn v2_proxy_session_helper_preserves_response_and_routes_later_updates() -> Result<(), Error>
{
    let initialize_request = initialize_request();
    let initialize_response = initialize_response();
    let session_id = v2::SessionId::new("v2-helper-session");
    let session_response = v2::NewSessionResponse::new(session_id.clone())
        .config_options(vec![v2::SessionConfigOption::boolean(
            "thinking", "Thinking", true,
        )])
        .meta(meta("response", "proxy-helper-response"));
    let expected_callback_response = session_response.clone();
    let agent_initialize_response = initialize_response.clone();
    let agent_session_response = session_response.clone();
    let agent_session_id = session_id.clone();
    let agent = Agent
        .v2()
        .on_receive_request(
            async move |_request: v2::InitializeRequest, responder, _cx| {
                responder.respond(agent_initialize_response.clone())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: v2::NewSessionRequest, responder, cx| {
                responder.respond(agent_session_response.clone())?;
                cx.send_notification(v2::UpdateSessionNotification::new(
                    agent_session_id.clone(),
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(
                        v2::RunningStateUpdate::new(),
                    )),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (callback_tx, mut callback_rx) = mpsc::unbounded();
    let proxy = Proxy.v2().on_receive_request_from(
        Client,
        async move |request: v2::NewSessionRequest,
                    responder,
                    cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
            let callback_tx = callback_tx.clone();
            cx.build_session_from(request).on_proxy_session_start(
                responder,
                move |opened| async move {
                    callback_tx
                        .unbounded_send((
                            opened.session.session_id().clone(),
                            opened.response.clone(),
                        ))
                        .map_err(Error::into_internal_error)
                },
            )
        },
        agent_client_protocol::on_receive_request!(),
    );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());
    Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification, _cx| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .with_spawned(|_cx| async move {
            ConductorImpl::new_agent("v2-conductor", ProxiesAndAgent::new(agent).proxy(proxy))
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
        })
        .connect_with(transport, async move |cx| {
            cx.send_request(initialize_request).block_task().await?;

            let received = cx
                .send_request(v2::NewSessionRequest::new("/v2-helper-session"))
                .block_task()
                .await?;
            assert_eq!(received, session_response);

            let (callback_session_id, callback_response) =
                tokio::time::timeout(std::time::Duration::from_secs(2), callback_rx.next())
                    .await
                    .expect("proxy session callback should not hang")
                    .ok_or_else(|| Error::internal_error().data("proxy callback channel closed"))?;
            assert_eq!(callback_session_id, session_id);
            assert_eq!(callback_response, expected_callback_response);

            let update = tokio::time::timeout(std::time::Duration::from_secs(2), update_rx.next())
                .await
                .expect("post-response session update should not hang")
                .ok_or_else(|| Error::internal_error().data("session update channel closed"))?;
            assert_eq!(update.session_id, session_id);
            assert!(matches!(
                update.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(_))
            ));
            Ok(())
        })
        .await
}

#[tokio::test]
async fn v2_proxy_resume_helper_routes_replay_before_response_and_later_updates()
-> Result<(), Error> {
    let initialize_request = initialize_request();
    let session_id = v2::SessionId::new("v2-resume-helper-session");
    let session_request = v2::ResumeSessionRequest::new(session_id.clone(), "/v2-resume-session")
        .replay_from(v2::ReplayFrom::from(v2::ReplayFromStart::new()))
        .meta(meta("request", "resume-request"));
    let session_response = v2::ResumeSessionResponse::new()
        .config_options(vec![v2::SessionConfigOption::boolean(
            "thinking", "Thinking", false,
        )])
        .meta(meta("response", "resume-response"));
    let expected_agent_request = session_request.clone();
    let expected_callback_response = session_response.clone();
    let agent_session_response = session_response.clone();
    let agent_session_id = session_id.clone();
    let post_response_gate = Arc::new(tokio::sync::Notify::new());
    let agent_post_response_gate = Arc::clone(&post_response_gate);
    let replay_id = v2::MessageId::new("replayed-message");
    let expected_replay_id = replay_id.clone();
    let later_id = v2::MessageId::new("later-message");
    let expected_later_id = later_id.clone();

    let agent = Agent
        .v2()
        .on_receive_request(
            async |_request: v2::InitializeRequest, responder, _cx| {
                responder.respond(initialize_response())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::ResumeSessionRequest, responder, cx| {
                assert_eq!(request, expected_agent_request);
                cx.send_notification(v2::UpdateSessionNotification::new(
                    agent_session_id.clone(),
                    v2::SessionUpdate::UserMessage(v2::UserMessage::new(replay_id.clone())),
                ))?;
                responder.respond(agent_session_response.clone())?;

                agent_post_response_gate.notified().await;
                cx.send_notification(v2::UpdateSessionNotification::new(
                    agent_session_id.clone(),
                    v2::SessionUpdate::AgentMessage(v2::AgentMessage::new(later_id.clone())),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (callback_tx, mut callback_rx) = mpsc::unbounded();
    let proxy = Proxy.v2().on_receive_request_from(
        Client,
        async move |request: v2::ResumeSessionRequest,
                    responder,
                    cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
            let callback_tx = callback_tx.clone();
            cx.resume_session_from(request).on_proxy_session_start(
                responder,
                move |opened| async move {
                    callback_tx
                        .unbounded_send((
                            opened.session.session_id().clone(),
                            opened.response.clone(),
                        ))
                        .map_err(Error::into_internal_error)
                },
            )
        },
        agent_client_protocol::on_receive_request!(),
    );

    let applied_updates = Arc::new(Mutex::new(Vec::new()));
    let applied_updates_handler = Arc::clone(&applied_updates);
    let (update_tx, mut update_rx) = mpsc::unbounded();
    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());
    Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification, _cx| {
                let message_id = match &update.update {
                    v2::SessionUpdate::UserMessage(message) => message.message_id.clone(),
                    v2::SessionUpdate::AgentMessage(message) => message.message_id.clone(),
                    other => panic!("unexpected resume update: {other:?}"),
                };
                applied_updates_handler
                    .lock()
                    .expect("resume update lock should not be poisoned")
                    .push(message_id);
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .with_spawned(|_cx| async move {
            ConductorImpl::new_agent("v2-conductor", ProxiesAndAgent::new(agent).proxy(proxy))
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
        })
        .connect_with(transport, async move |cx| {
            cx.send_request(initialize_request).block_task().await?;

            let received = cx.send_request(session_request).block_task().await?;
            assert_eq!(received, session_response);
            assert_eq!(
                *applied_updates
                    .lock()
                    .expect("resume update lock should not be poisoned"),
                vec![expected_replay_id.clone()],
                "replayed updates must be handled before the resume response is observed"
            );

            let replay = update_rx
                .next()
                .await
                .ok_or_else(|| Error::internal_error().data("resume update channel closed"))?;
            assert!(matches!(
                replay.update,
                v2::SessionUpdate::UserMessage(message)
                    if message.message_id == expected_replay_id
            ));

            let (callback_session_id, callback_response) =
                tokio::time::timeout(std::time::Duration::from_secs(2), callback_rx.next())
                    .await
                    .expect("resume proxy callback should not hang")
                    .ok_or_else(|| Error::internal_error().data("proxy callback channel closed"))?;
            assert_eq!(callback_session_id, session_id);
            assert_eq!(callback_response, expected_callback_response);

            post_response_gate.notify_one();
            let later = tokio::time::timeout(std::time::Duration::from_secs(2), update_rx.next())
                .await
                .expect("post-response resume update should not hang")
                .ok_or_else(|| Error::internal_error().data("resume update channel closed"))?;
            assert!(matches!(
                later.update,
                v2::SessionUpdate::AgentMessage(message)
                    if message.message_id == expected_later_id
            ));
            Ok(())
        })
        .await
}

#[tokio::test]
async fn v2_proxy_session_helper_reissues_cancellation_for_the_downstream_hop() -> Result<(), Error>
{
    let (parked_id_tx, mut parked_id_rx) = mpsc::unbounded();
    let (cancel_tx, mut cancel_rx) = mpsc::unbounded();
    let agent = Agent
        .v2()
        .on_receive_request(
            async |_request: v2::InitializeRequest, responder, _cx| {
                responder.respond(initialize_response())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::NewSessionRequest, responder, cx| {
                if AsRef::<std::path::Path>::as_ref(&request.cwd).ends_with("park-session") {
                    parked_id_tx
                        .unbounded_send(responder.raw_id().clone())
                        .map_err(Error::into_internal_error)?;
                    let cancellation = responder.cancellation();
                    cx.spawn(async move {
                        let result = cancellation
                            .run_until_cancelled(std::future::pending::<
                                Result<v2::NewSessionResponse, Error>,
                            >())
                            .await;
                        responder.respond_with_result(result)
                    })?;
                    return Ok(());
                }

                responder.respond(v2::NewSessionResponse::new(v2::SessionId::new(
                    "normal-session",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |cancel: v1::CancelRequestNotification, _cx| {
                cancel_tx
                    .unbounded_send(cancel.request_id)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        );
    let proxy = Proxy.v2().on_receive_request_from(
        Client,
        async |request: v2::NewSessionRequest,
               responder,
               cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
            cx.build_session_from(request)
                .on_proxy_session_start(responder, |_opened| async { Ok(()) })
        },
        agent_client_protocol::on_receive_request!(),
    );

    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());
    let client_request_id = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Client
            .v2()
            .with_spawned(|_cx| async move {
                ConductorImpl::new_agent(
                    "v2-cancellation-conductor",
                    ProxiesAndAgent::new(agent).proxy(proxy),
                )
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
            })
            .connect_with(transport, async move |cx| {
                cx.send_request(initialize_request()).block_task().await?;

                let pending = cx.send_request(v2::NewSessionRequest::new("/park-session"));
                let client_request_id = pending.raw_id().clone();
                pending.cancel()?;
                let error = pending
                    .block_task()
                    .await
                    .expect_err("cancelled v2 session/new should fail");
                assert_eq!(i32::from(error.code), -32800);

                let response = cx
                    .send_request(v2::NewSessionRequest::new("/normal-session"))
                    .block_task()
                    .await?;
                assert_eq!(response.session_id, v2::SessionId::new("normal-session"));
                Ok(client_request_id)
            }),
    )
    .await
    .expect("v2 proxy cancellation test timed out")?;

    let parked_id = tokio::time::timeout(std::time::Duration::from_secs(2), parked_id_rx.next())
        .await
        .expect("agent should observe the forwarded request")
        .ok_or_else(|| Error::internal_error().data("parked request channel closed"))?;
    assert_ne!(
        parked_id, client_request_id,
        "each proxy hop must allocate its own request ID"
    );
    let cancelled_id = tokio::time::timeout(std::time::Duration::from_secs(2), cancel_rx.next())
        .await
        .expect("agent should observe the reissued cancellation")
        .ok_or_else(|| Error::internal_error().data("cancellation channel closed"))?;
    assert_eq!(
        agent_client_protocol::RawJsonRpcId::from(cancelled_id),
        parked_id
    );
    assert!(
        cancel_rx.try_recv().is_err(),
        "the downstream hop must receive exactly one cancellation"
    );
    Ok(())
}

#[tokio::test]
async fn v2_proxy_resume_helper_reissues_cancellation_for_the_downstream_hop() -> Result<(), Error>
{
    let (parked_id_tx, mut parked_id_rx) = mpsc::unbounded();
    let (cancel_tx, mut cancel_rx) = mpsc::unbounded();
    let agent = Agent
        .v2()
        .on_receive_request(
            async |_request: v2::InitializeRequest, responder, _cx| {
                responder.respond(initialize_response())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::ResumeSessionRequest, responder, cx| {
                if request.session_id == v2::SessionId::new("park-session") {
                    parked_id_tx
                        .unbounded_send(responder.raw_id().clone())
                        .map_err(Error::into_internal_error)?;
                    let cancellation = responder.cancellation();
                    cx.spawn(async move {
                        let result = cancellation
                            .run_until_cancelled(std::future::pending::<
                                Result<v2::ResumeSessionResponse, Error>,
                            >())
                            .await;
                        responder.respond_with_result(result)
                    })?;
                    return Ok(());
                }

                responder.respond(v2::ResumeSessionResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |cancel: v1::CancelRequestNotification, _cx| {
                cancel_tx
                    .unbounded_send(cancel.request_id)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        );
    let proxy = Proxy.v2().on_receive_request_from(
        Client,
        async |request: v2::ResumeSessionRequest,
               responder,
               cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
            cx.resume_session_from(request)
                .on_proxy_session_start(responder, |_opened| async { Ok(()) })
        },
        agent_client_protocol::on_receive_request!(),
    );

    let (editor_out, conductor_in) = duplex(4096);
    let (conductor_out, editor_in) = duplex(4096);
    let transport = ByteStreams::new(editor_out.compat_write(), editor_in.compat());
    let client_request_id = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Client
            .v2()
            .with_spawned(|_cx| async move {
                ConductorImpl::new_agent(
                    "v2-resume-cancellation-conductor",
                    ProxiesAndAgent::new(agent).proxy(proxy),
                )
                .run(ByteStreams::new(
                    conductor_out.compat_write(),
                    conductor_in.compat(),
                ))
                .await
            })
            .connect_with(transport, async move |cx| {
                cx.send_request(initialize_request()).block_task().await?;

                let pending = cx.send_request(v2::ResumeSessionRequest::new(
                    "park-session",
                    "/park-session",
                ));
                let client_request_id = pending.raw_id().clone();
                pending.cancel()?;
                let error = pending
                    .block_task()
                    .await
                    .expect_err("cancelled v2 session/resume should fail");
                assert_eq!(i32::from(error.code), -32800);

                let response = cx
                    .send_request(v2::ResumeSessionRequest::new(
                        "normal-session",
                        "/normal-session",
                    ))
                    .block_task()
                    .await?;
                assert_eq!(response, v2::ResumeSessionResponse::new());
                Ok(client_request_id)
            }),
    )
    .await
    .expect("v2 resume proxy cancellation test timed out")?;

    let parked_id = tokio::time::timeout(std::time::Duration::from_secs(2), parked_id_rx.next())
        .await
        .expect("agent should observe the forwarded resume request")
        .ok_or_else(|| Error::internal_error().data("parked request channel closed"))?;
    assert_ne!(
        parked_id, client_request_id,
        "each proxy hop must allocate its own request ID"
    );
    let cancelled_id = tokio::time::timeout(std::time::Duration::from_secs(2), cancel_rx.next())
        .await
        .expect("agent should observe the reissued resume cancellation")
        .ok_or_else(|| Error::internal_error().data("cancellation channel closed"))?;
    assert_eq!(
        agent_client_protocol::RawJsonRpcId::from(cancelled_id),
        parked_id
    );
    assert!(
        cancel_rx.try_recv().is_err(),
        "the downstream hop must receive exactly one cancellation"
    );
    Ok(())
}

#[tokio::test]
async fn v2_proxy_session_helper_forwards_invalid_success_without_closing_connection()
-> Result<(), Error> {
    let attempts = Arc::new(AtomicUsize::new(0));
    let agent_attempts = Arc::clone(&attempts);
    let agent = Builder::new(Agent).on_receive_request(
        async move |request: UntypedMessage,
                    responder: agent_client_protocol::Responder<serde_json::Value>,
                    _cx| {
            match request.method() {
                "initialize" => responder.respond(
                    serde_json::to_value(initialize_response())
                        .map_err(Error::into_internal_error)?,
                ),
                "session/new" if agent_attempts.fetch_add(1, Ordering::SeqCst) == 0 => responder
                    .respond(serde_json::json!({
                        "_futureResponseField": {
                            "preserved": false,
                        },
                    })),
                "session/new" => responder.respond(serde_json::json!({
                    "sessionId": "recovered-session",
                    "_futureResponseField": {
                        "preserved": true,
                    },
                })),
                method => responder.respond_with_error(
                    Error::method_not_found().data(format!("unexpected method `{method}`")),
                ),
            }
        },
        agent_client_protocol::on_receive_request!(),
    );

    let callback_count = Arc::new(AtomicUsize::new(0));
    let proxy_callback_count = Arc::clone(&callback_count);
    let proxy = Proxy.v2().on_receive_request_from(
        Client,
        async move |request: v2::NewSessionRequest,
                    responder,
                    cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
            let callback_count = Arc::clone(&proxy_callback_count);
            cx.build_session_from(request).on_proxy_session_start(
                responder,
                move |_opened| async move {
                    callback_count.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
        },
        agent_client_protocol::on_receive_request!(),
    );

    run_with_conductor(ProxiesAndAgent::new(agent).proxy(proxy), async move |cx| {
        cx.send_request(initialize_request()).block_task().await?;

        let error = cx
            .send_request(v2::NewSessionRequest::new("/malformed-session"))
            .block_task()
            .await
            .expect_err("a malformed downstream success must be rejected");
        assert!(
            error.to_string().contains("sessionId"),
            "unexpected malformed response error: {error:?}"
        );

        let response = cx
            .send_request(v2::NewSessionRequest::new("/recovered-session"))
            .block_task()
            .await?;
        assert_eq!(response.session_id, v2::SessionId::new("recovered-session"));
        Ok(())
    })
    .await?;

    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        callback_count.load(Ordering::SeqCst),
        1,
        "the callback must run only for the valid setup"
    );
    Ok(())
}

#[tokio::test]
async fn v2_nested_conductor_preserves_exact_version_unknown_fields() -> Result<(), Error> {
    let initialize = initialize_request();
    let request = ExtendedInitializeRequest {
        initialize,
        future_initialize_field: Some(serde_json::json!({
            "nested": true,
            "preserved": true,
        })),
    };
    let response = initialize_response();
    let expected_request = request.clone();
    let expected_response = response.clone();
    let sequence = Arc::new(AtomicUsize::new(0));
    let agent_sequence = Arc::clone(&sequence);
    let agent = Agent.v2().on_receive_request(
        async move |request: ExtendedInitializeRequest, responder, _cx| {
            assert_eq!(
                agent_sequence.fetch_add(1, Ordering::SeqCst),
                0,
                "v2 agent initialized more than once"
            );
            assert_eq!(request, expected_request);
            responder.respond(expected_response.clone())
        },
        agent_client_protocol::on_receive_request!(),
    );
    let nested_conductor = ConductorImpl::new_proxy(
        "v2-nested-conductor",
        Vec::<RecordingPassthroughProxy>::new(),
    );

    run_raw_client_with_conductor(
        ProxiesAndAgent::new(agent).proxy(nested_conductor),
        async move |cx| {
            let received = cx.send_request(request).block_task().await?;
            assert_eq!(received, response);
            Ok(())
        },
    )
    .await?;

    assert_eq!(sequence.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn v2_nested_conductor_canonicalizes_future_version_fields() -> Result<(), Error> {
    let future_version = ProtocolVersion::from(3_u16);
    let mut initialize = initialize_request();
    initialize.protocol_version = future_version;
    let request = ExtendedInitializeRequest {
        initialize,
        future_initialize_field: Some(serde_json::json!({
            "nested": true,
            "future-only": true,
        })),
    };
    let response = initialize_response();
    let mut expected_request = request.clone();
    expected_request.initialize.protocol_version = ProtocolVersion::V2;
    expected_request.future_initialize_field = None;
    let expected_response = response.clone();
    let sequence = Arc::new(AtomicUsize::new(0));
    let agent_sequence = Arc::clone(&sequence);
    let agent = Agent.v2().on_receive_request(
        async move |request: ExtendedInitializeRequest, responder, _cx| {
            assert_eq!(
                agent_sequence.fetch_add(1, Ordering::SeqCst),
                0,
                "v2 agent initialized more than once"
            );
            assert_eq!(request, expected_request);
            responder.respond(expected_response.clone())
        },
        agent_client_protocol::on_receive_request!(),
    );
    let nested_conductor = ConductorImpl::new_proxy(
        "v2-nested-conductor",
        Vec::<RecordingPassthroughProxy>::new(),
    );

    run_raw_client_with_conductor(
        ProxiesAndAgent::new(agent).proxy(nested_conductor),
        async move |cx| {
            let received = cx.send_request(request).block_task().await?;
            assert_eq!(received, response);
            Ok(())
        },
    )
    .await?;

    assert_eq!(sequence.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn v2_instantiator_failure_is_answered_and_remains_failed() -> Result<(), Error> {
    let request = initialize_request();
    let failing_instantiator = |_request: SelectedInitializeRequest| async move {
        Err::<InstantiatedChain, Error>(
            Error::invalid_request().data("instantiator refused the chain"),
        )
    };
    run_with_conductor(failing_instantiator, async move |cx| {
        for attempt in 1..=2 {
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                cx.send_request(request.clone()).block_task(),
            )
            .await
            .expect("instantiator rejection should not hang")
            .expect_err("failing instantiator must reject initialize");
            assert!(
                error.to_string().contains("instantiator refused the chain"),
                "unexpected rejection on attempt {attempt}: {error:?}"
            );
        }
        Ok(())
    })
    .await
}

/// A v1-only instantiator negotiates a v2 client down to v1 with
/// [`SelectedInitializeRequest::into_v1`], whether the conductor acts as an
/// agent or as a nested proxy: the chain initializes with v1 and the client
/// receives a v1 `initialize` response.
#[tokio::test]
async fn v1_only_instantiator_negotiates_a_v2_chain_down_to_v1() -> Result<(), Error> {
    for nested in [false, true] {
        let v1_hits = Arc::new(AtomicUsize::new(0));
        let v2_hits = Arc::new(AtomicUsize::new(0));
        let agent = counting_agent_router(Arc::clone(&v1_hits), Arc::clone(&v2_hits));
        let selected = Arc::new(Mutex::new(None));
        let run = {
            let selected = Arc::clone(&selected);
            async move |cx: ConnectionTo<Agent>| {
                let response = cx
                    .send_request(UntypedMessage::new(
                        "initialize",
                        serde_json::to_value(initialize_request())
                            .map_err(Error::into_internal_error)?,
                    )?)
                    .block_task()
                    .await?;
                assert_eq!(response["protocolVersion"], 1, "{response}");
                assert_eq!(
                    *selected.lock().expect("selected lock"),
                    Some(ProtocolVersion::V2),
                    "the conductor selects v2 before the instantiator negotiates down"
                );

                let response = cx
                    .send_request(UntypedMessage::new(
                        "session/new",
                        serde_json::json!({ "cwd": "/tmp", "mcpServers": [] }),
                    )?)
                    .block_task()
                    .await?;
                assert_eq!(response["sessionId"], "v1-session", "{response}");
                Ok(())
            }
        };
        if nested {
            let v1_only_proxy = move |request: SelectedInitializeRequest| async move {
                *selected.lock().expect("selected lock") = Some(request.protocol_version());
                let request = request.into_v1()?;
                assert_eq!(request.protocol_version, ProtocolVersion::V1);
                Ok(InstantiatedProxies::new(
                    request,
                    vec![DynConnectTo::<Conductor>::new(Proxy.v1())],
                ))
            };
            run_raw_client_with_conductor(
                ProxiesAndAgent::new(agent)
                    .proxy(ConductorImpl::new_proxy("v1-only-proxy", v1_only_proxy)),
                run,
            )
            .await?;
        } else {
            let v1_only_instantiator = move |request: SelectedInitializeRequest| async move {
                *selected.lock().expect("selected lock") = Some(request.protocol_version());
                let request = request.into_v1()?;
                assert_eq!(request.protocol_version, ProtocolVersion::V1);
                Ok(InstantiatedChain::new(
                    request,
                    Vec::new(),
                    DynConnectTo::new(agent),
                ))
            };
            run_raw_client_with_conductor(v1_only_instantiator, run).await?;
        }

        assert_eq!(v1_hits.load(Ordering::SeqCst), 1, "nested: {nested}");
        assert_eq!(v2_hits.load(Ordering::SeqCst), 0, "nested: {nested}");
    }
    Ok(())
}

/// A v1 agent and a v2 agent behind one router, counting how often each
/// implementation initializes.
fn counting_agent_router(
    v1_hits: Arc<AtomicUsize>,
    v2_hits: Arc<AtomicUsize>,
) -> impl ConnectTo<Client> {
    let v1_agent = Agent
        .v1()
        .on_receive_request(
            async move |request: v1::InitializeRequest, responder, _cx| {
                v1_hits.fetch_add(1, Ordering::SeqCst);
                assert_eq!(request.protocol_version, ProtocolVersion::V1);
                responder.respond(v1::InitializeResponse::new(ProtocolVersion::V1))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v1::NewSessionRequest, responder, _cx| {
                responder.respond(v1::NewSessionResponse::new("v1-session"))
            },
            agent_client_protocol::on_receive_request!(),
        );
    let v2_agent = Agent.v2().on_receive_request(
        async move |_request: v2::InitializeRequest, responder, _cx| {
            v2_hits.fetch_add(1, Ordering::SeqCst);
            responder.respond(initialize_response())
        },
        agent_client_protocol::on_receive_request!(),
    );
    Agent.protocol_router().with_v1(v1_agent).with_v2(v2_agent)
}

/// The conductor selects v2 for a v2 client, a v1-only proxy negotiates its
/// `proxy/initialize` down to v1 and initializes its successor with v1, and
/// the whole chain, including the response the client sees, ends up on v1.
/// The same holds when the v1 proxy sits inside a nested conductor, which
/// negotiates its own `proxy/initialize` like an agent.
#[tokio::test]
async fn v1_only_proxy_negotiates_a_v2_chain_down_to_v1() -> Result<(), Error> {
    for nested in [false, true] {
        let v1_hits = Arc::new(AtomicUsize::new(0));
        let v2_hits = Arc::new(AtomicUsize::new(0));
        let agent = counting_agent_router(Arc::clone(&v1_hits), Arc::clone(&v2_hits));
        let components = if nested {
            ProxiesAndAgent::new(agent).proxy(ConductorImpl::new_proxy(
                "nested-conductor",
                vec![Proxy.v1()],
            ))
        } else {
            ProxiesAndAgent::new(agent).proxy(Proxy.v1())
        };

        run_raw_client_with_conductor(components, async move |cx| {
            let response = cx
                .send_request(UntypedMessage::new(
                    "initialize",
                    serde_json::to_value(initialize_request())
                        .map_err(Error::into_internal_error)?,
                )?)
                .block_task()
                .await?;
            assert_eq!(response["protocolVersion"], 1, "{response}");

            let response = cx
                .send_request(UntypedMessage::new(
                    "session/new",
                    serde_json::json!({ "cwd": "/tmp", "mcpServers": [] }),
                )?)
                .block_task()
                .await?;
            assert_eq!(response["sessionId"], "v1-session", "{response}");
            Ok(())
        })
        .await?;

        assert_eq!(v1_hits.load(Ordering::SeqCst), 1, "nested: {nested}");
        assert_eq!(v2_hits.load(Ordering::SeqCst), 0, "nested: {nested}");
    }
    Ok(())
}

/// A chain that cannot agree on a version is rejected consistently: the
/// v1-only proxy initializes its successor with v1, and the v2-only agent's
/// `-32022` reaches the client.
#[tokio::test]
async fn v1_only_proxy_before_a_v2_only_agent_rejects_the_chain() -> Result<(), Error> {
    run_raw_client_with_conductor(
        ProxiesAndAgent::new(Agent.v2()).proxy(Proxy.v1()),
        async move |cx| {
            let error = cx
                .send_request(UntypedMessage::new(
                    "initialize",
                    serde_json::to_value(initialize_request())
                        .map_err(Error::into_internal_error)?,
                )?)
                .block_task()
                .await
                .expect_err("no version is supported by every component");
            assert_eq!(i32::from(error.code), -32022, "{error:?}");
            Ok(())
        },
    )
    .await
}

/// A v1-only agent that counts its initializations.
fn v1_only_agent(initializations: Arc<AtomicUsize>) -> impl ConnectTo<Client> {
    Agent
        .v1()
        .on_receive_request(
            async move |request: v1::InitializeRequest, responder, _cx| {
                initializations.fetch_add(1, Ordering::SeqCst);
                assert_eq!(request.protocol_version, ProtocolVersion::V1);
                responder.respond(v1::InitializeResponse::new(ProtocolVersion::V1))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v1::NewSessionRequest, responder, _cx| {
                responder.respond(v1::NewSessionResponse::new("v1-session"))
            },
            agent_client_protocol::on_receive_request!(),
        )
}

/// How often each implementation of [`forwarding_proxy_router`] handled a
/// request.
#[derive(Default)]
struct RouterHits {
    v1_initialize: AtomicUsize,
    v1_session_new: AtomicUsize,
    v2_initialize: AtomicUsize,
}

impl RouterHits {
    /// Assert that each implementation handled `proxy/initialize` once, and
    /// that the v1 implementation handled `sessions` `session/new` requests.
    fn assert_switched_to_v1(&self, sessions: usize) {
        assert_eq!(self.v2_initialize.load(Ordering::SeqCst), 1);
        assert_eq!(self.v1_initialize.load(Ordering::SeqCst), 1);
        assert_eq!(self.v1_session_new.load(Ordering::SeqCst), sessions);
    }
}

/// How the v1 implementation of [`forwarding_proxy_router`] forwards
/// `initialize`.
#[derive(Debug, Clone, Copy)]
enum V1Forward {
    /// The request it received, serialized through the typed schema.
    Unchanged,
    /// The request it received, after sending its successor a notification.
    AfterNotification,
    /// With `_meta` that the v2 implementation does not add.
    WithMeta,
    /// With a top-level field the v1 schema does not define.
    WithUnknownField,
}

/// A proxy router whose v1 and v2 implementations both forward `initialize`
/// to the agent. `v1_forward` controls how the v1 implementation does it.
fn forwarding_proxy_router(
    hits: Arc<RouterHits>,
    v1_forward: V1Forward,
) -> impl ConnectTo<Conductor> {
    let v1_initialize = Arc::clone(&hits);
    let v1_session_new = Arc::clone(&hits);
    let v1_proxy = Proxy
        .v1()
        .name("v1-forwarding-proxy")
        .on_receive_request_from(
            Client,
            async move |request: v1::InitializeProxyRequest, responder, cx| {
                v1_initialize.v1_initialize.fetch_add(1, Ordering::SeqCst);
                let mut params = serde_json::to_value(&request.initialize)
                    .map_err(Error::into_internal_error)?;
                match v1_forward {
                    V1Forward::Unchanged => {}
                    V1Forward::AfterNotification => cx.send_notification_to(
                        Agent,
                        UntypedMessage::new("_test/before_initialize", serde_json::json!({}))?,
                    )?,
                    V1Forward::WithMeta => params["_meta"] = serde_json::json!({ "v1-only": true }),
                    V1Forward::WithUnknownField => params["_v1OnlyField"] = serde_json::json!(true),
                }
                cx.send_request_to(Agent, UntypedMessage::new("initialize", params)?)
                    .map(|response| {
                        serde_json::from_value::<v1::InitializeProxyResponse>(response)
                            .map_err(Error::into_internal_error)
                    })
                    .forward_response_to(responder)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request_from(
            Client,
            async move |request: v1::NewSessionRequest, responder, cx| {
                v1_session_new.v1_session_new.fetch_add(1, Ordering::SeqCst);
                cx.send_request_to(Agent, request)
                    .forward_response_to(responder)
            },
            agent_client_protocol::on_receive_request!(),
        );
    let v2_proxy = Proxy
        .v2()
        .name("v2-forwarding-proxy")
        .on_receive_request_from(
            Client,
            async move |request: v2::InitializeProxyRequest,
                        responder,
                        cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
                hits.v2_initialize.fetch_add(1, Ordering::SeqCst);
                cx.send_request_to(Agent, request.initialize)
                    .map(|response| Ok(response.into()))
                    .forward_response_to(responder)
            },
            agent_client_protocol::on_receive_request!(),
        );
    Proxy.protocol_router().with_v1(v1_proxy).with_v2(v2_proxy)
}

/// A v2 client reaches a v1-only agent through a proxy router with v1 and v2
/// implementations. The router starts its v2 implementation, sees the agent
/// answer with v1, and switches to its v1 implementation. The client
/// receives a v1 `initialize` response and keeps using the connection at v1.
/// The agent is initialized only once, because the router answers the v1
/// implementation's `initialize` with the response the agent already sent.
/// The same holds when the router runs inside a nested conductor.
#[tokio::test]
async fn proxy_router_follows_a_v1_only_agent_down_to_v1() -> Result<(), Error> {
    for nested in [false, true] {
        let hits = Arc::new(RouterHits::default());
        let agent_initializations = Arc::new(AtomicUsize::new(0));
        let agent = v1_only_agent(Arc::clone(&agent_initializations));
        let router = forwarding_proxy_router(Arc::clone(&hits), V1Forward::Unchanged);
        let components = if nested {
            ProxiesAndAgent::new(agent).proxy(ConductorImpl::new_proxy(
                "nested-conductor",
                vec![DynConnectTo::<Conductor>::new(router)],
            ))
        } else {
            ProxiesAndAgent::new(agent).proxy(router)
        };

        run_raw_client_with_conductor(components, async move |cx| {
            let response = cx
                .send_request(UntypedMessage::new(
                    "initialize",
                    serde_json::to_value(initialize_request())
                        .map_err(Error::into_internal_error)?,
                )?)
                .block_task()
                .await?;
            assert_eq!(response["protocolVersion"], 1, "{response}");

            let response = cx
                .send_request(UntypedMessage::new(
                    "session/new",
                    serde_json::json!({ "cwd": "/tmp", "mcpServers": [] }),
                )?)
                .block_task()
                .await?;
            assert_eq!(response["sessionId"], "v1-session", "{response}");
            Ok(())
        })
        .await?;

        assert_eq!(
            agent_initializations.load(Ordering::SeqCst),
            1,
            "nested: {nested}"
        );
        hits.assert_switched_to_v1(1);
    }
    Ok(())
}

/// If the router's v1 implementation forwards a different `initialize` than
/// the one the agent already answered, for example with extra `_meta` or
/// with a field the v1 schema does not define, the router answers it with an
/// error rather than initializing the agent a second time.
#[tokio::test]
async fn proxy_router_rejects_a_different_v1_initialize_after_the_agent_answered()
-> Result<(), Error> {
    for v1_forward in [V1Forward::WithMeta, V1Forward::WithUnknownField] {
        let hits = Arc::new(RouterHits::default());
        let agent_initializations = Arc::new(AtomicUsize::new(0));
        let components = ProxiesAndAgent::new(v1_only_agent(Arc::clone(&agent_initializations)))
            .proxy(forwarding_proxy_router(Arc::clone(&hits), v1_forward));

        run_raw_client_with_conductor(components, async move |cx| {
            let error = cx
                .send_request(UntypedMessage::new(
                    "initialize",
                    serde_json::to_value(initialize_request())
                        .map_err(Error::into_internal_error)?,
                )?)
                .block_task()
                .await
                .expect_err("the agent already answered a different request");
            assert_eq!(i32::from(error.code), -32600, "{v1_forward:?}: {error:?}");
            assert!(
                error.to_string().contains("different `initialize` request"),
                "{v1_forward:?}: {error:?}"
            );
            Ok(())
        })
        .await?;

        assert_eq!(
            agent_initializations.load(Ordering::SeqCst),
            1,
            "{v1_forward:?}"
        );
        hits.assert_switched_to_v1(0);
    }
    Ok(())
}

/// The router keeps relaying while the v1 implementation initializes. A v1
/// implementation that messages the agent before forwarding `initialize`
/// still has that `initialize` answered by the router, so the agent is
/// initialized only once.
#[tokio::test]
async fn proxy_router_answers_v1_initialize_forwarded_after_other_messages() -> Result<(), Error> {
    let hits = Arc::new(RouterHits::default());
    let agent_initializations = Arc::new(AtomicUsize::new(0));
    let components = ProxiesAndAgent::new(v1_only_agent(Arc::clone(&agent_initializations))).proxy(
        forwarding_proxy_router(Arc::clone(&hits), V1Forward::AfterNotification),
    );

    run_raw_client_with_conductor(components, async move |cx| {
        let response = cx
            .send_request(UntypedMessage::new(
                "initialize",
                serde_json::to_value(initialize_request()).map_err(Error::into_internal_error)?,
            )?)
            .block_task()
            .await?;
        assert_eq!(response["protocolVersion"], 1, "{response}");
        Ok(())
    })
    .await?;

    assert_eq!(agent_initializations.load(Ordering::SeqCst), 1);
    hits.assert_switched_to_v1(0);
    Ok(())
}

/// A router keeps a v2 implementation that already lowers its successor to
/// v1. Here the v2 implementation is a nested conductor with a v1-only
/// proxy, which forwards `initialize` for v1 and relays the agent's v1
/// response.
#[tokio::test]
async fn proxy_router_keeps_a_v2_implementation_that_forwards_v1() -> Result<(), Error> {
    let hits = Arc::new(RouterHits::default());
    let agent_initializations = Arc::new(AtomicUsize::new(0));
    let v1_proxy = forwarding_proxy_router(Arc::clone(&hits), V1Forward::Unchanged);
    let router = Proxy
        .protocol_router()
        .with_v1(v1_proxy)
        .with_v2(ConductorImpl::new_proxy(
            "nested-v1-chain",
            vec![Proxy.v1()],
        ));
    let components =
        ProxiesAndAgent::new(v1_only_agent(Arc::clone(&agent_initializations))).proxy(router);

    run_raw_client_with_conductor(components, async move |cx| {
        let response = cx
            .send_request(UntypedMessage::new(
                "initialize",
                serde_json::to_value(initialize_request()).map_err(Error::into_internal_error)?,
            )?)
            .block_task()
            .await?;
        assert_eq!(response["protocolVersion"], 1, "{response}");

        let response = cx
            .send_request(UntypedMessage::new(
                "session/new",
                serde_json::json!({ "cwd": "/tmp", "mcpServers": [] }),
            )?)
            .block_task()
            .await?;
        assert_eq!(response["sessionId"], "v1-session", "{response}");
        Ok(())
    })
    .await?;

    assert_eq!(agent_initializations.load(Ordering::SeqCst), 1);
    assert_eq!(hits.v1_initialize.load(Ordering::SeqCst), 0);
    Ok(())
}

/// While the router waits for the agent's answer, it keeps running the v2
/// implementation. A v2 implementation that gives up on an agent that never
/// answers `initialize` can still answer the client.
#[tokio::test]
async fn proxy_router_drives_the_v2_implementation_while_waiting_for_the_agent() -> Result<(), Error>
{
    let parked = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent.v1().on_receive_request(
        {
            let parked = Arc::clone(&parked);
            async move |_request: v1::InitializeRequest, responder, _cx| {
                parked.lock().expect("parked lock").push(responder);
                Ok(())
            }
        },
        agent_client_protocol::on_receive_request!(),
    );
    let v2_proxy = Proxy.v2().on_receive_request_from(
        Client,
        async move |request: v2::InitializeProxyRequest,
                    responder,
                    cx: agent_client_protocol::v2::ConnectionTo<Conductor>| {
            let sent = cx.send_request_to(Agent, request.initialize);
            cx.spawn(async move {
                match tokio::time::timeout(std::time::Duration::from_millis(50), sent.block_task())
                    .await
                {
                    Ok(result) => responder.respond_with_result(result.map(Into::into)),
                    Err(_) => responder.respond_with_error(
                        Error::internal_error().data("successor initialize timed out"),
                    ),
                }
            })
        },
        agent_client_protocol::on_receive_request!(),
    );
    let router = Proxy
        .protocol_router()
        .with_v1(Proxy.v1())
        .with_v2(v2_proxy);

    run_raw_client_with_conductor(ProxiesAndAgent::new(agent).proxy(router), async move |cx| {
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            cx.send_request(UntypedMessage::new(
                "initialize",
                serde_json::to_value(initialize_request()).map_err(Error::into_internal_error)?,
            )?)
            .block_task(),
        )
        .await
        .expect("the v2 implementation's timeout must fire");
        let error = result.expect_err("the agent never answers");
        assert!(error.to_string().contains("timed out"), "{error:?}");
        Ok(())
    })
    .await?;
    assert_eq!(parked.lock().expect("parked lock").len(), 1);
    Ok(())
}
