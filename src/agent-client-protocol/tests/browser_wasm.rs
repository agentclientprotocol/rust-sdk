//! Connects a client and an agent that own values which are not `Send`.
//!
//! Run it with `just test-browser-wasm`. It is empty on other targets.
#![cfg(all(
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
))]

use std::{cell::Cell, io, rc::Rc};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{
    self,
    schema::{InitializeRequest, InitializeResponse},
};
use agent_client_protocol::{Agent, Client, ConnectTo, Lines, Role, on_receive_request};
use futures::{SinkExt as _, StreamExt as _, channel::mpsc};
use wasm_bindgen_futures::{JsFuture, js_sys::Promise, wasm_bindgen::JsValue};
use wasm_bindgen_test::wasm_bindgen_test;

/// Returns `value` after a JavaScript promise resolves. The future is not
/// `Send`, because it owns the promise.
async fn after_promise<T>(value: T) -> T {
    JsFuture::from(Promise::resolve(&JsValue::NULL))
        .await
        .unwrap();
    value
}

fn local_transport<R: Role>(
    outgoing: mpsc::UnboundedSender<String>,
    incoming: mpsc::UnboundedReceiver<String>,
) -> impl ConnectTo<R> {
    Lines::new(
        outgoing
            .sink_map_err(io::Error::other)
            .with(|line| after_promise(Ok(line))),
        incoming.then(|line| after_promise(Ok(line))),
    )
}

#[wasm_bindgen_test]
async fn handlers_and_transports_do_not_need_send() {
    let (agent_tx, client_rx) = mpsc::unbounded();
    let (client_tx, agent_rx) = mpsc::unbounded();
    let requests = Rc::new(Cell::new(0));

    let agent = Agent
        .v1()
        .on_receive_request(
            {
                let requests = requests.clone();
                async move |request: InitializeRequest, responder, cx: v1::ConnectionTo<Client>| {
                    after_promise(()).await;
                    let requests = requests.clone();
                    cx.spawn(async move {
                        after_promise(()).await;
                        requests.set(requests.get() + 1);
                        responder.respond(InitializeResponse::new(request.protocol_version))
                    })
                }
            },
            on_receive_request!(),
        )
        .connect_to(local_transport(agent_tx, agent_rx));

    let client = Client
        .v1()
        .connect_with(local_transport(client_tx, client_rx), async move |cx| {
            cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            assert_eq!(requests.get(), 1);
            Ok(())
        });

    futures::try_join!(agent, client).unwrap();
}
