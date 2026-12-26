//! A client and an agent that own `!Send` JavaScript values, run on
//! single-threaded `wasm32-unknown-unknown`.
//!
//! Run it with `just test-browser-wasm`. Other targets compile nothing here.
#![cfg(all(
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
))]

use std::{cell::RefCell, rc::Rc};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{
    self,
    schema::{
        ContentChunk, InitializeRequest, InitializeResponse, NewSessionRequest, NewSessionResponse,
        PromptRequest, PromptResponse, SessionNotification, SessionUpdate, StopReason,
    },
};
use agent_client_protocol::{
    Agent, Client, ConnectTo, Lines, Role, on_receive_notification, on_receive_request,
};
use futures::{SinkExt as _, StreamExt as _, channel::mpsc};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use wasm_bindgen_test::wasm_bindgen_test;

type Log = Rc<RefCell<Vec<&'static str>>>;

/// Awaits a JavaScript promise. The future holds a `JsValue`, so it is `!Send`.
async fn await_promise(value: &JsValue) {
    let resolved = JsFuture::from(js_sys::Promise::resolve(value)).await;
    assert_eq!(resolved.as_ref(), Ok(value));
}

/// A transport whose two halves both own `!Send` values, like a `WebSocket`.
fn local_transport<R: Role>(
    outgoing: mpsc::UnboundedSender<String>,
    incoming: mpsc::UnboundedReceiver<String>,
) -> impl ConnectTo<R> {
    let socket = JsValue::from_str("socket");
    let outgoing = futures::sink::unfold(
        (outgoing, socket),
        |(mut outgoing, socket), line: String| async move {
            await_promise(&socket).await;
            outgoing.send(line).await.map_err(std::io::Error::other)?;
            Ok::<_, std::io::Error>((outgoing, socket))
        },
    );
    let received = Rc::new(RefCell::new(0));
    let incoming = incoming.map(move |line| {
        *received.borrow_mut() += 1;
        Ok(line)
    });
    Lines::new(outgoing, incoming)
}

#[wasm_bindgen_test]
async fn handlers_and_transports_can_own_local_values() {
    let (agent_tx, client_rx) = mpsc::unbounded();
    let (client_tx, agent_rx) = mpsc::unbounded();
    let log = Log::default();

    let agent_log = log.clone();
    let host = JsValue::from_str("host");
    let (agent_done_tx, agent_done_rx) = futures::channel::oneshot::channel();
    spawn_local(async move {
        let result = Agent
            .v1()
            .on_receive_request(
                async |request: InitializeRequest, responder, _cx| {
                    responder.respond(InitializeResponse::new(request.protocol_version))
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async |_: NewSessionRequest, responder, _cx| {
                    responder.respond(NewSessionResponse::new("session"))
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async move |request: PromptRequest, responder, cx: v1::ConnectionTo<Client>| {
                    await_promise(&host).await;
                    agent_log.borrow_mut().push("agent: prompt");
                    let host = host.clone();
                    let connection = cx.clone();
                    cx.spawn(async move {
                        await_promise(&host).await;
                        connection.send_notification(SessionNotification::new(
                            request.session_id,
                            SessionUpdate::AgentMessageChunk(ContentChunk::new("hello".into())),
                        ))?;
                        responder.respond(PromptResponse::new(StopReason::EndTurn))
                    })
                },
                on_receive_request!(),
            )
            .connect_to(local_transport(agent_tx, agent_rx))
            .await;
        agent_done_tx.send(result).unwrap();
    });

    let update_log = log.clone();
    let client_log = log.clone();
    Client
        .v1()
        .on_receive_notification(
            async move |_: SessionNotification, _cx| {
                await_promise(&JsValue::NULL).await;
                update_log.borrow_mut().push("client: update");
                Ok(())
            },
            on_receive_notification!(),
        )
        .connect_with(local_transport(client_tx, client_rx), async move |cx| {
            cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            let session = cx
                .send_request(NewSessionRequest::new("/"))
                .block_task()
                .await?;
            let response = cx
                .send_request(PromptRequest::new(session.session_id, vec!["hi".into()]))
                .block_task()
                .await?;
            assert_eq!(response.stop_reason, StopReason::EndTurn);
            client_log.borrow_mut().push("client: end of turn");
            Ok(())
        })
        .await
        .unwrap();

    agent_done_rx.await.unwrap().unwrap();
    assert_eq!(
        *log.borrow(),
        ["agent: prompt", "client: update", "client: end of turn"]
    );
}
