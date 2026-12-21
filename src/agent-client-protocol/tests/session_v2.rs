//! Exercises v2 session handles, including prompt acceptance, cancellation, replay, and permission requests.

#![cfg(feature = "unstable_protocol_v2")]

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use agent_client_protocol::{
    Agent, Client, ConnectionTo, Error, ErrorCode, Responder, RunWithConnectionTo,
    schema::ProtocolVersion, v2::schema as v2,
};
use futures::{
    StreamExt as _,
    channel::{
        mpsc::{self, UnboundedReceiver},
        oneshot,
    },
};

const TIMEOUT: Duration = Duration::from_secs(10);

fn cwd() -> Result<PathBuf, Error> {
    std::env::current_dir().map_err(Error::into_internal_error)
}

fn implementation() -> v2::Implementation {
    v2::Implementation::new("session-v2-test", env!("CARGO_PKG_VERSION"))
}

fn initialize_response(protocol_version: ProtocolVersion) -> v2::InitializeResponse {
    v2::InitializeResponse::new(protocol_version, implementation())
        .capabilities(v2::AgentCapabilities::new().session(v2::SessionCapabilities::new()))
}

struct V1SessionGuardRunner {
    completed: oneshot::Sender<()>,
}

impl RunWithConnectionTo<Agent> for V1SessionGuardRunner {
    fn run_with_connection_to(
        self,
        connection: ConnectionTo<Agent>,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        std::future::ready(self.check(connection))
    }
}

impl V1SessionGuardRunner {
    fn check(self, connection: ConnectionTo<Agent>) -> Result<(), Error> {
        // A v2 connection does not convert to the v1 connection type, so the
        // v1 session helpers cannot run over it.
        let error = connection
            .clone()
            .into_protocol::<agent_client_protocol::V1>()
            .expect_err("a protocol v2 connection must not convert to v1");
        assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);

        let data = error
            .data
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(data.contains("protocol version 2"), "{error:?}");

        assert_eq!(connection.protocol_version(), Some(ProtocolVersion::V2));
        connection
            .clone()
            .into_protocol::<agent_client_protocol::V2>()?;
        let raw: ConnectionTo<Agent> = connection.into_protocol::<agent_client_protocol::Raw>()?;
        drop(raw);

        self.completed.send(()).map_err(|()| {
            Error::internal_error().data("v1 session guard test receiver was dropped")
        })
    }
}

async fn next_update(
    updates: &mut UnboundedReceiver<v2::UpdateSessionNotification>,
) -> v2::UpdateSessionNotification {
    updates
        .next()
        .await
        .expect("the typed session update handler should remain active")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v2_prompt_acceptance_is_independent_from_session_updates() {
    let session_id = v2::SessionId::new("v2-session");
    let config_option = v2::SessionConfigOption::boolean("thinking", "Thinking", true);
    let meta = serde_json::Map::from_iter([(
        "extension".to_owned(),
        serde_json::json!({"preserved": true}),
    )]);
    let expected_new_response = v2::NewSessionResponse::new(session_id.clone())
        .config_options(vec![config_option])
        .meta(meta);
    let agent_new_response = expected_new_response.clone();

    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                assert_eq!(request.protocol_version, ProtocolVersion::V2);
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::NewSessionRequest,
                        responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                        _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                assert!(AsRef::<std::path::Path>::as_ref(&request.cwd).is_absolute());
                responder.respond(agent_new_response.clone())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::PromptRequest,
                        responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                        connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                assert_eq!(request.session_id, v2::SessionId::new("v2-session"));
                assert!(matches!(
                    request.prompt.as_slice(),
                    [v2::ContentBlock::Text(text)] if text.text == "hello"
                ));

                // The update lane is independent and can be observed before
                // this prompt's acceptance response.
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id.clone(),
                    v2::SessionUpdate::AgentMessage(
                        v2::AgentMessage::new(v2::MessageId::new("background"))
                            .content(vec!["unrelated".into()]),
                    ),
                ))?;
                responder.respond(v2::PromptResponse::new("accepted-user"))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id.clone(),
                    v2::SessionUpdate::UserMessage(
                        v2::UserMessage::new(v2::MessageId::new("accepted-user"))
                            .content(request.prompt),
                    ),
                ))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id.clone(),
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(
                        v2::RunningStateUpdate::new(),
                    )),
                ))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id,
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(
                        v2::IdleStateUpdate::new().stop_reason(v2::StopReason::MaxTokens),
                    )),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |connection| {
            let initialize = connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;
            assert_eq!(initialize.protocol_version, ProtocolVersion::V2);

            let opened = connection
                .build_session(cwd()?)
                .start_session()
                .block_task()
                .await?;
            assert_eq!(&opened.response, &expected_new_response);

            let (session, response) = (opened.session, opened.response);
            assert_eq!(response, expected_new_response);
            assert_eq!(session.session_id(), &session_id);

            let acceptance = session.send_prompt("hello");

            let background = next_update(&mut update_rx).await;
            assert_eq!(background.session_id, session_id);
            assert!(matches!(
                background.update,
                v2::SessionUpdate::AgentMessage(message)
                    if message.message_id == v2::MessageId::new("background")
            ));

            assert_eq!(
                acceptance.block_task().await?,
                v2::PromptResponse::new("accepted-user")
            );

            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::UserMessage(message)
                    if message.message_id == v2::MessageId::new("accepted-user")
            ));
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(_))
            ));
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(idle))
                    if idle.stop_reason == Some(v2::StopReason::MaxTokens)
            ));
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 session lifecycle timed out")
        .expect("v2 session connection failed");
}

#[cfg(feature = "unstable_session_fork")]
#[tokio::test(flavor = "current_thread")]
async fn v2_fork_builder_uses_the_forked_response_id_and_preserves_the_response() {
    let source_session_id = v2::SessionId::new("source-session");
    let forked_session_id = v2::SessionId::new("forked-session");
    let fork_cwd = cwd().expect("test cwd should be available");
    let expected_cwd = v2::AbsolutePath::new(fork_cwd.clone());
    let config_option = v2::SessionConfigOption::boolean("thinking", "Thinking", true);
    let response_meta = serde_json::Map::from_iter([(
        "extension".to_owned(),
        serde_json::json!({"preserved": true}),
    )]);
    let expected_response = v2::ForkSessionResponse::new(forked_session_id.clone())
        .config_options(vec![config_option])
        .meta(response_meta);
    let agent_response = expected_response.clone();
    let agent_source_session_id = source_session_id.clone();

    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(
                    v2::InitializeResponse::new(request.protocol_version, implementation())
                        .capabilities(v2::AgentCapabilities::new().session(
                            v2::SessionCapabilities::new().fork(v2::SessionForkCapabilities::new()),
                        )),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::ForkSessionRequest,
                        responder: Responder<
                v2::ForkSessionResponse,
                agent_client_protocol::V2,
            >,
                        _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                assert_eq!(request.session_id, agent_source_session_id);
                assert_eq!(request.cwd, expected_cwd);
                responder.respond(agent_response.clone())
            },
            agent_client_protocol::on_receive_request!(),
        );

    let client = Client.v2().connect_with(agent, async move |connection| {
        connection
            .send_request(v2::InitializeRequest::new(
                ProtocolVersion::V2,
                implementation(),
            ))
            .block_task()
            .await?;

        let opened = connection
            .fork_session(source_session_id.clone(), fork_cwd)
            .start_session()
            .block_task()
            .await?;
        assert_eq!(opened.session.session_id(), &forked_session_id);
        assert_ne!(opened.session.session_id(), &source_session_id);
        assert_eq!(&opened.response, &expected_response);

        let (session, response) = (opened.session, opened.response);
        assert_eq!(session.session_id(), &forked_session_id);
        assert_eq!(response, expected_response);
        Ok(())
    });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 fork builder test timed out")
        .expect("v2 fork builder test failed");
}

#[cfg(feature = "unstable_session_rewind")]
#[tokio::test(flavor = "current_thread")]
async fn v2_session_rewind_is_reported_before_the_response() {
    use v2::SessionUpdate;

    let message = v2::UserMessage::new("msg_1");
    let cursor = v2::CursorUpdate::new("cur_1")
        .anchor(v2::CursorAnchor::UserMessage(v2::CursorMessageAnchor::new(
            message.message_id.clone(),
            v2::CursorAnchorPosition::Before,
        )))
        .capabilities(v2::CursorCapabilities::new().rewind(v2::CursorRewindCapabilities::new()));
    let cursor_id = cursor.cursor_id.clone();
    let resume_updates = [
        SessionUpdate::UserMessage(message),
        SessionUpdate::CursorUpdate(cursor),
        SessionUpdate::ReplayComplete(v2::ReplayComplete::new()),
        SessionUpdate::StateUpdate(v2::StateUpdate::Idle(v2::IdleStateUpdate::new())),
    ];
    let expected_updates = resume_updates.clone();

    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest, responder, _| {
                assert!(request.capabilities.session.unwrap().rewind.is_some());
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::ResumeSessionRequest, responder, connection| {
                for update in &resume_updates {
                    connection.send_notification(v2::UpdateSessionNotification::new(
                        request.session_id.clone(),
                        update.clone(),
                    ))?;
                }
                responder.respond(v2::ResumeSessionResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: v2::RewindSessionRequest, responder, connection| {
                assert_eq!(request.session_id, v2::SessionId::new("rewind-session"));
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id,
                    SessionUpdate::SessionRewound(v2::SessionRewound::new(request.cursor_id)),
                ))?;
                responder.respond(v2::RewindSessionResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (updates_tx, updates_rx) = std::sync::mpsc::channel();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |notification: v2::UpdateSessionNotification, _| {
                updates_tx
                    .send(notification.update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |connection| {
            let session =
                v2::ClientSessionCapabilities::new().rewind(v2::SessionRewindCapabilities::new());
            let init = v2::InitializeRequest::new(ProtocolVersion::V2, implementation())
                .capabilities(v2::ClientCapabilities::new().session(session));
            connection.send_request(init).block_task().await?;

            let request = v2::ResumeSessionRequest::new("rewind-session", cwd()?)
                .replay_from(v2::ReplayFrom::from(v2::ReplayFromStart::new()));
            let opened = connection
                .resume_session_from(request)
                .start_session()
                .block_task()
                .await?;

            assert_eq!(updates_rx.try_iter().collect::<Vec<_>>(), expected_updates);
            opened
                .session
                .rewind(cursor_id.clone())
                .block_task()
                .await?;
            // The update is handled before the response resolves.
            assert_eq!(
                updates_rx.try_recv().unwrap(),
                SessionUpdate::SessionRewound(v2::SessionRewound::new(cursor_id)),
            );
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 session rewind test timed out")
        .expect("v2 session rewind test failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v2_session_cancellation_completes_at_cancelled_idle() {
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new(v2::SessionId::new(
                    "cancel-session",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: v2::PromptRequest,
                   responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                   connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::PromptResponse::new("cancel-user"))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id.clone(),
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(
                        v2::RunningStateUpdate::new(),
                    )),
                ))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id,
                    v2::SessionUpdate::AgentMessageChunk(v2::ContentChunk::new(
                        "before".into(),
                        v2::MessageId::new("cancel-answer"),
                    )),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async |cancel: v2::CancelSessionNotification,
                   connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                connection.send_notification(v2::UpdateSessionNotification::new(
                    cancel.session_id.clone(),
                    v2::SessionUpdate::AgentMessageChunk(v2::ContentChunk::new(
                        " after".into(),
                        v2::MessageId::new("cancel-answer"),
                    )),
                ))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    cancel.session_id,
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(
                        v2::IdleStateUpdate::new().stop_reason(v2::StopReason::Cancelled),
                    )),
                ))
            },
            agent_client_protocol::on_receive_notification!(),
        );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |connection| {
            connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;

            let opened = connection
                .build_session(cwd()?)
                .start_session()
                .block_task()
                .await?;
            let session = opened.session;
            session.send_prompt("cancel me").block_task().await?;

            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(_))
            ));
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::AgentMessageChunk(_)
            ));

            session.cancel_active_work()?;
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::AgentMessageChunk(_)
            ));
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(idle))
                    if idle.stop_reason == Some(v2::StopReason::Cancelled)
            ));
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 cancellation lifecycle timed out")
        .expect("v2 cancellation connection failed");
}

#[tokio::test(flavor = "current_thread")]
async fn cloned_v2_session_handles_do_not_own_prompt_state() {
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new(v2::SessionId::new(
                    "parallel-prompts",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: v2::PromptRequest,
                   responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                   connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                assert!(matches!(
                    request.prompt.as_slice(),
                    [v2::ContentBlock::Text(text)]
                        if text.text == "first" || text.text == "second"
                ));
                let message_id = match request.prompt.as_slice() {
                    [v2::ContentBlock::Text(text)] => format!("{}-user", text.text),
                    _ => unreachable!("prompt shape was asserted above"),
                };
                responder.respond(v2::PromptResponse::new(message_id))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id,
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(
                        v2::IdleStateUpdate::new().stop_reason(v2::StopReason::EndTurn),
                    )),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |connection| {
            connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;

            let session = connection
                .build_session(cwd()?)
                .start_session()
                .block_task()
                .await?
                .session;
            let other_task = session.clone();

            assert_eq!(
                session.send_prompt("first").block_task().await?,
                v2::PromptResponse::new("first-user")
            );
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(_))
            ));

            assert_eq!(
                other_task.send_prompt("second").block_task().await?,
                v2::PromptResponse::new("second-user")
            );
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(_))
            ));
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("cloned v2 session handle test timed out")
        .expect("cloned v2 session handle test failed");
}

#[tokio::test(flavor = "current_thread")]
async fn v2_prompt_error_does_not_stop_session_updates() {
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new(v2::SessionId::new(
                    "rejected-prompt",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: v2::PromptRequest,
                   responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                   connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond_with_error(Error::invalid_params().data("prompt rejected"))?;
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id,
                    v2::SessionUpdate::AgentMessage(
                        v2::AgentMessage::new(v2::MessageId::new("unrelated-after-error"))
                            .content(vec!["background".into()]),
                    ),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |connection| {
            connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;

            let opened = connection
                .build_session(cwd()?)
                .start_session()
                .block_task()
                .await?;
            let session = opened.session;

            let error = session
                .send_prompt("reject this")
                .block_task()
                .await
                .expect_err("the prompt error must reach its acceptance request");
            assert_eq!(
                error,
                Error::invalid_params().data("prompt rejected"),
                "the helper must preserve the peer's prompt error"
            );

            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::AgentMessage(message)
                    if message.message_id == v2::MessageId::new("unrelated-after-error")
            ));
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 prompt rejection test timed out")
        .expect("v2 prompt rejection stopped typed session updates");
}

#[tokio::test(flavor = "current_thread")]
async fn v2_permission_requests_use_a_separate_typed_handler() {
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new(v2::SessionId::new(
                    "permission-session",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: v2::PromptRequest,
                   responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                   connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::PromptResponse::new("permission-user"))?;

                let session_id = request.session_id;
                connection
                    .send_request(v2::RequestPermissionRequest::new(
                        session_id.clone(),
                        "Continue?",
                        vec![v2::PermissionOption::new(
                            "reject",
                            "Reject",
                            v2::PermissionOptionKind::RejectOnce,
                        )],
                    ))
                    .on_receiving_result({
                        let connection = connection.clone();
                        async move |response| {
                            assert_eq!(
                                response?.outcome,
                                v2::RequestPermissionOutcome::Selected(
                                    v2::SelectedPermissionOutcome::new("reject")
                                )
                            );
                            connection.send_notification(v2::UpdateSessionNotification::new(
                                session_id,
                                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(
                                    v2::IdleStateUpdate::new().stop_reason(v2::StopReason::Refusal),
                                )),
                            ))
                        }
                    })
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let (permission_tx, mut permission_rx) = mpsc::unbounded::<(
        v2::RequestPermissionRequest,
        Responder<v2::RequestPermissionResponse, agent_client_protocol::V2>,
    )>();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: v2::RequestPermissionRequest,
                        responder: Responder<
                v2::RequestPermissionResponse,
                agent_client_protocol::V2,
            >,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                permission_tx
                    .unbounded_send((request, responder))
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |connection| {
            connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;

            let opened = connection
                .build_session(cwd()?)
                .start_session()
                .block_task()
                .await?;
            let session = opened.session;
            session.send_prompt("ask").block_task().await?;

            let (request, responder) = permission_rx
                .next()
                .await
                .expect("permission handler should forward the request");
            assert_eq!(request.session_id, session.session_id().clone());
            assert_eq!(request.title, "Continue?");
            responder.respond(v2::RequestPermissionResponse::new(
                v2::RequestPermissionOutcome::Selected(v2::SelectedPermissionOutcome::new(
                    "reject",
                )),
            ))?;

            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(idle))
                    if idle.stop_reason == Some(v2::StopReason::Refusal)
            ));
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 typed permission test timed out")
        .expect("v2 typed permission test failed");
}

/// On `session/cancel`, a v2 agent stops waiting for the cancelled work's
/// pending permission request, treats it as not approved, and cancels it with
/// `$/cancel_request`. The client answers the cancelled request with the
/// `cancelled` outcome.
#[tokio::test(flavor = "current_thread")]
async fn v2_agent_cancels_pending_permission_requests_on_session_cancel() {
    let pending_permission: Arc<Mutex<Option<agent_client_protocol::RequestCancellationHandle>>> =
        Arc::default();
    let (outcome_tx, mut outcome_rx) =
        mpsc::unbounded::<Result<v2::RequestPermissionResponse, Error>>();
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new(v2::SessionId::new(
                    "permission-cancel-session",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let pending_permission = pending_permission.clone();
                async move |request: v2::PromptRequest,
                            responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                            connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                    responder.respond(v2::PromptResponse::new("permission-cancel-user"))?;
                    connection.send_notification(v2::UpdateSessionNotification::new(
                        request.session_id.clone(),
                        v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(
                            v2::RunningStateUpdate::new(),
                        )),
                    ))?;

                    let permission = connection.send_request(v2::RequestPermissionRequest::new(
                        request.session_id,
                        "Run command?",
                        vec![v2::PermissionOption::new(
                            "allow",
                            "Allow",
                            v2::PermissionOptionKind::AllowOnce,
                        )],
                    ));
                    *pending_permission.lock().expect("pending permission lock") =
                        Some(permission.cancellation_handle());
                    let outcome_tx = outcome_tx.clone();
                    permission.on_receiving_result(async move |result| {
                        outcome_tx
                            .unbounded_send(result)
                            .map_err(Error::into_internal_error)
                    })
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            {
                let pending_permission = pending_permission.clone();
                async move |cancel: v2::CancelSessionNotification,
                            connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                    // The agent owns its pending permission requests: cancel
                    // them and end the work without waiting for the answers.
                    let pending = pending_permission
                        .lock()
                        .expect("pending permission lock")
                        .take();
                    if let Some(permission) = pending {
                        permission.cancel()?;
                    }
                    connection.send_notification(v2::UpdateSessionNotification::new(
                        cancel.session_id,
                        v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(
                            v2::IdleStateUpdate::new().stop_reason(v2::StopReason::Cancelled),
                        )),
                    ))
                }
            },
            agent_client_protocol::on_receive_notification!(),
        );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let (permission_tx, mut permission_rx) = mpsc::unbounded::<(
        v2::RequestPermissionRequest,
        Responder<v2::RequestPermissionResponse, agent_client_protocol::V2>,
    )>();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: v2::RequestPermissionRequest,
                        responder: Responder<
                v2::RequestPermissionResponse,
                agent_client_protocol::V2,
            >,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                permission_tx
                    .unbounded_send((request, responder))
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |connection| {
            connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;

            let session = connection
                .build_session(cwd()?)
                .start_session()
                .block_task()
                .await?
                .session;
            session.send_prompt("ask").block_task().await?;
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(_))
            ));

            let (request, responder) = permission_rx
                .next()
                .await
                .expect("permission handler should forward the request");
            assert_eq!(request.session_id, session.session_id().clone());

            session.cancel_active_work()?;
            responder.cancellation().cancelled().await;

            // The agent ended the cancelled work before the client answered.
            assert!(matches!(
                next_update(&mut update_rx).await.update,
                v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(idle))
                    if idle.stop_reason == Some(v2::StopReason::Cancelled)
            ));

            responder.respond(v2::RequestPermissionResponse::new(
                v2::CancelledPermissionOutcome::new().into(),
            ))?;
            let outcome = outcome_rx
                .next()
                .await
                .expect("the agent should observe the permission answer")?;
            assert!(matches!(
                outcome.outcome,
                v2::RequestPermissionOutcome::Cancelled(_)
            ));
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 permission cancellation test timed out")
        .expect("v2 permission cancellation test failed");
}

#[tokio::test(flavor = "current_thread")]
async fn unhandled_v2_session_messages_are_not_deferred() {
    let (permission_result_tx, mut permission_result_rx) =
        mpsc::unbounded::<Result<v2::RequestPermissionResponse, Error>>();
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new(v2::SessionId::new(
                    "unhandled-session",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::PromptRequest,
                        responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                        connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::PromptResponse::new("unhandled-user"))?;

                // A v2 client without typed handlers should ignore an
                // unhandled notification and reject an unhandled request,
                // rather than retaining either for a dynamic v1 session route.
                connection.send_notification(v2::UpdateSessionNotification::new(
                    request.session_id.clone(),
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Running(
                        v2::RunningStateUpdate::new(),
                    )),
                ))?;

                let permission_result_tx = permission_result_tx.clone();
                connection
                    .send_request(v2::RequestPermissionRequest::new(
                        request.session_id,
                        "Continue?",
                        vec![v2::PermissionOption::new(
                            "reject",
                            "Reject",
                            v2::PermissionOptionKind::RejectOnce,
                        )],
                    ))
                    .on_receiving_result(async move |result| {
                        permission_result_tx
                            .unbounded_send(result)
                            .map_err(Error::into_internal_error)
                    })
            },
            agent_client_protocol::on_receive_request!(),
        );

    let client = Client.v2().connect_with(agent, async move |connection| {
        connection
            .send_request(v2::InitializeRequest::new(
                ProtocolVersion::V2,
                implementation(),
            ))
            .block_task()
            .await?;

        let session = connection
            .build_session(cwd()?)
            .start_session()
            .block_task()
            .await?
            .session;
        session.send_prompt("ask").block_task().await?;

        let error = permission_result_rx
            .next()
            .await
            .expect("the unhandled request should receive a response")
            .expect_err("the client should reject an unhandled permission request");
        assert_eq!(error.code, ErrorCode::METHOD_NOT_FOUND);
        Ok(())
    });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("unhandled v2 session message test timed out")
        .expect("unhandled v2 session message test failed");
}

#[tokio::test(flavor = "current_thread")]
async fn v2_resume_replay_is_handled_before_the_response() {
    let session_id = v2::SessionId::new("resumed-session");
    let config_option = v2::SessionConfigOption::boolean("thinking", "Thinking", false);
    let expected_response = v2::ResumeSessionResponse::new().config_options(vec![config_option]);
    let agent_response = expected_response.clone();
    let agent_session_id = session_id.clone();

    let resume_updates = [
        v2::SessionUpdate::UserMessage(v2::UserMessage::new("replayed-user")),
        v2::SessionUpdate::AgentMessage(v2::AgentMessage::new("replayed-agent")),
        v2::SessionUpdate::ReplayComplete(v2::ReplayComplete::new()),
        v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(v2::IdleStateUpdate::new())),
    ];
    let expected_updates = resume_updates.clone();

    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest, responder, _| {
                responder.respond(
                    initialize_response(request.protocol_version).capabilities(
                        v2::AgentCapabilities::new().session(
                            v2::SessionCapabilities::new()
                                .options(v2::SessionOptionsCapabilities::new()),
                        ),
                    ),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: v2::SessionOptionsRequest, responder, _connection| {
                assert_eq!(
                    request.session_id,
                    Some(v2::SessionId::new("resumed-session"))
                );
                responder.respond(v2::SessionOptionsResponse::new().config_options(vec![
                    v2::SessionConfigOption::boolean("thinking", "Thinking", true),
                ]))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::ResumeSessionRequest, responder, connection| {
                assert_eq!(request.session_id, agent_session_id);
                assert_eq!(
                    request.config_options,
                    [v2::InitialSessionConfigOption::new("thinking", false)]
                );
                assert!(matches!(
                    request.replay_from,
                    Some(v2::ReplayFrom::Start(_))
                ));

                for update in &resume_updates {
                    connection.send_notification(v2::UpdateSessionNotification::new(
                        request.session_id.clone(),
                        update.clone(),
                    ))?;
                }
                responder.respond(agent_response.clone())
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (updates_tx, updates_rx) = std::sync::mpsc::channel();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |notification: v2::UpdateSessionNotification, _| {
                updates_tx
                    .send(notification.update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |connection| {
            let init = connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;

            assert!(init.capabilities.session.unwrap().options.is_some());
            let preview = connection
                .send_request(v2::SessionOptionsRequest::new(cwd()?).session_id(session_id.clone()))
                .block_task()
                .await?;
            assert_eq!(
                preview.config_options,
                [v2::SessionConfigOption::boolean(
                    "thinking", "Thinking", true
                )]
            );
            let request = v2::ResumeSessionRequest::new(session_id.clone(), cwd()?)
                .config_options(vec![v2::InitialSessionConfigOption::new("thinking", false)])
                .replay_from(v2::ReplayFrom::from(v2::ReplayFromStart::new()));
            let opened = connection
                .resume_session_from(request)
                .start_session()
                .block_task()
                .await?;

            assert_eq!(opened.session.session_id(), &session_id);
            assert_eq!(&opened.response, &expected_response);
            assert_eq!(
                updates_rx.try_iter().collect::<Vec<_>>(),
                expected_updates,
                "typed replay handlers must finish before the resume response is observed"
            );
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 resume replay test timed out")
        .expect("v2 resume replay test failed");
}

#[tokio::test(flavor = "current_thread")]
async fn v2_session_commands_cover_configuration_and_close() {
    let new_session_config_option = v2::SessionConfigOption::boolean("thinking", "Thinking", false);
    let updated_config_option = v2::SessionConfigOption::boolean("thinking", "Thinking", true);
    let set_response = v2::SetSessionConfigOptionResponse::new(vec![updated_config_option]);
    let agent_set_response = set_response.clone();
    let close_count = Arc::new(Mutex::new(0_usize));
    let agent_close_count = close_count.clone();

    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: v2::NewSessionRequest,
                        responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                        _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(
                    v2::NewSessionResponse::new(v2::SessionId::new("command-session"))
                        .config_options(vec![new_session_config_option.clone()]),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::SetSessionConfigOptionRequest,
                        responder: Responder<
                v2::SetSessionConfigOptionResponse,
                agent_client_protocol::V2,
            >,
                        _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                assert_eq!(request.session_id, v2::SessionId::new("command-session"));
                assert_eq!(request.config_id, v2::SessionConfigId::new("thinking"));
                assert_eq!(request.value, v2::SessionConfigOptionValue::from(true));
                responder.respond(agent_set_response.clone())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::CloseSessionRequest,
                        responder: Responder<
                v2::CloseSessionResponse,
                agent_client_protocol::V2,
            >,
                        _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                assert_eq!(request.session_id, v2::SessionId::new("command-session"));
                let mut count = agent_close_count.lock().unwrap();
                *count += 1;
                match *count {
                    1 => responder.respond(v2::CloseSessionResponse::new()),
                    // An agent predating idempotent close reports the closed
                    // session as not found.
                    2 => responder.respond_with_error(
                        v2::Error::session_not_found(request.session_id).into(),
                    ),
                    _ => responder.respond_with_error(Error::invalid_params()),
                }
            },
            agent_client_protocol::on_receive_request!(),
        );

    let client = Client.v2().connect_with(agent, async move |connection| {
        connection
            .send_request(v2::InitializeRequest::new(
                ProtocolVersion::V2,
                implementation(),
            ))
            .block_task()
            .await?;

        let opened = connection
            .build_session(cwd()?)
            .start_session()
            .block_task()
            .await?;
        let session = opened.session;

        assert_eq!(
            session
                .set_config_option("thinking", true)
                .block_task()
                .await?,
            set_response
        );
        assert_eq!(
            session.close().block_task().await?,
            v2::CloseSessionResponse::new()
        );
        // Closing is idempotent: `-32002` resolves as success.
        assert_eq!(
            session.close().block_task().await?,
            v2::CloseSessionResponse::new()
        );
        // Other errors are still reported.
        let error = session
            .close()
            .block_task()
            .await
            .expect_err("only -32002 is treated as a successful close");
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
        Ok(())
    });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 session command test timed out")
        .expect("v2 session command test failed");
}

#[tokio::test(flavor = "current_thread")]
async fn dropping_v2_session_does_not_unregister_update_handling() {
    let session_id = v2::SessionId::new("dropped-handle");
    let agent_session_id = session_id.clone();

    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: v2::NewSessionRequest,
                        responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                        _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new(agent_session_id.clone()))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: v2::ListSessionsRequest,
                        responder: Responder<
                v2::ListSessionsResponse,
                agent_client_protocol::V2,
            >,
                        connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                connection.send_notification(v2::UpdateSessionNotification::new(
                    v2::SessionId::new("dropped-handle"),
                    v2::SessionUpdate::AgentMessage(
                        v2::AgentMessage::new(v2::MessageId::new("background"))
                            .content(vec!["still routed".into()]),
                    ),
                ))?;
                responder.respond(v2::ListSessionsResponse::new(Vec::new()))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let (update_tx, mut update_rx) = mpsc::unbounded();
    let client = Client
        .v2()
        .on_receive_notification(
            async move |update: v2::UpdateSessionNotification,
                        _connection: agent_client_protocol::v2::ConnectionTo<Agent>| {
                update_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |connection| {
            connection
                .send_request(v2::InitializeRequest::new(
                    ProtocolVersion::V2,
                    implementation(),
                ))
                .block_task()
                .await?;

            let opened = connection
                .build_session(cwd()?)
                .start_session()
                .block_task()
                .await?;
            let session = opened.session;
            assert_eq!(session.session_id(), &session_id);
            drop(session);

            let sessions = connection
                .send_request(v2::ListSessionsRequest::new())
                .block_task()
                .await?;
            assert_eq!(sessions.sessions, Vec::<v2::SessionInfo>::new());

            let update = next_update(&mut update_rx).await;
            assert_eq!(update.session_id, session_id);
            assert!(matches!(
                update.update,
                v2::SessionUpdate::AgentMessage(message)
                    if message.message_id == v2::MessageId::new("background")
            ));
            Ok(())
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 dropped-session update handling test timed out")
        .expect("v2 dropped-session update handling test failed");
}

#[tokio::test(flavor = "current_thread")]
async fn v2_session_new_error_is_preserved_without_closing_connection() {
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond_with_error(Error::invalid_params().data("session rejected"))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::ListSessionsRequest,
                   responder: Responder<v2::ListSessionsResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::ListSessionsResponse::new(Vec::new()))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let client = Client.v2().connect_with(agent, async move |connection| {
        connection
            .send_request(v2::InitializeRequest::new(
                ProtocolVersion::V2,
                implementation(),
            ))
            .block_task()
            .await?;

        let error = connection
            .build_session(cwd()?)
            .start_session()
            .block_task()
            .await
            .expect_err("the session/new error must reach the caller");
        assert_eq!(
            error,
            Error::invalid_params().data("session rejected"),
            "the helper must preserve the peer's JSON-RPC error"
        );

        let sessions = connection
            .send_request(v2::ListSessionsRequest::new())
            .block_task()
            .await?;
        assert_eq!(sessions.sessions, Vec::<v2::SessionInfo>::new());
        Ok(())
    });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 session/new error test timed out")
        .expect("v2 session/new error closed the connection");
}

/// `send_prompt_blocks_with_key` puts the key on the wire, and each attempt
/// with the same key is its own request. The other prompt helpers send none.
#[tokio::test(flavor = "current_thread")]
async fn v2_prompt_helper_sends_the_idempotency_key_on_every_attempt() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let agent_seen = seen.clone();
    let agent = Agent
        .v2()
        .on_receive_request(
            async |request: v2::InitializeRequest,
                   responder: Responder<v2::InitializeResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(initialize_response(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v2::NewSessionRequest,
                   responder: Responder<v2::NewSessionResponse, agent_client_protocol::V2>,
                   _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                responder.respond(v2::NewSessionResponse::new("keyed-session"))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::PromptRequest,
                        responder: Responder<v2::PromptResponse, agent_client_protocol::V2>,
                        _connection: agent_client_protocol::v2::ConnectionTo<Client>| {
                agent_seen
                    .lock()
                    .expect("seen prompts lock poisoned")
                    .push((responder.id().clone(), request.idempotency_key));
                // A retry is answered with the message inserted for the key.
                responder.respond(v2::PromptResponse::new("user-message-1"))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let key = v2::IdempotencyKey::generate();
    let client_key = key.clone();
    let client = Client.v2().connect_with(agent, async move |connection| {
        connection
            .send_request(v2::InitializeRequest::new(
                ProtocolVersion::V2,
                implementation(),
            ))
            .block_task()
            .await?;
        let session = connection
            .build_session(cwd()?)
            .start_session()
            .block_task()
            .await?
            .session;

        for _ in 0..2 {
            let response = session
                .send_prompt_blocks_with_key(vec!["hello".into()], client_key.clone())
                .block_task()
                .await?;
            assert_eq!(response, v2::PromptResponse::new("user-message-1"));
        }
        session.send_prompt("hello").block_task().await?;
        session
            .send_prompt_blocks(vec!["hello".into()])
            .block_task()
            .await?;
        Ok(())
    });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("v2 keyed prompt test timed out")
        .expect("v2 keyed prompt connection failed");

    let seen = seen.lock().expect("seen prompts lock poisoned");
    let keys = seen.iter().map(|(_, key)| key.clone()).collect::<Vec<_>>();
    assert_eq!(keys, [Some(key.clone()), Some(key), None, None]);
    assert_ne!(seen[0].0, seen[1].0, "each attempt is its own request");
}

#[tokio::test(flavor = "current_thread")]
async fn low_level_v2_runner_cannot_use_the_v1_connection_type() {
    let (completed_tx, completed_rx) = oneshot::channel();
    let client = Client
        .v2()
        .with_runner(V1SessionGuardRunner {
            completed: completed_tx,
        })
        .connect_with(Agent.v2(), async move |_connection| {
            completed_rx.await.map_err(Error::into_internal_error)
        });

    tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("low-level v1 session guard test timed out")
        .expect("low-level v1 session guard connection failed");
}
