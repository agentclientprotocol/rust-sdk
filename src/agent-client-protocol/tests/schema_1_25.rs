//! Checks the changes from schema 1.25. With `unstable_session_rewind`,
//! `session/rewind` is a typed request, and the agent reports the rewind with
//! a `session_rewound` session update before it responds.
#![cfg(feature = "unstable_session_rewind")]

use std::time::Duration;

use agent_client_protocol::{
    Agent, Client, Error, Responder, V1,
    v1::{ConnectionTo, schema as v1},
};
use futures::{StreamExt as _, channel::mpsc};

#[tokio::test]
async fn v1_client_rewinds_and_receives_session_rewound() {
    let agent = Agent.v1().on_receive_request(
        async |request: v1::RewindSessionRequest,
               responder: Responder<v1::RewindSessionResponse, V1>,
               connection: ConnectionTo<Client>| {
            connection.send_notification(v1::SessionNotification::new(
                request.session_id,
                v1::SessionUpdate::SessionRewound(v1::SessionRewound::new(request.cursor_id)),
            ))?;
            responder.respond(v1::RewindSessionResponse::new())
        },
        agent_client_protocol::on_receive_request!(),
    );
    let (updates_tx, mut updates_rx) = mpsc::unbounded();
    let client = Client.v1().on_receive_notification(
        async move |notification: v1::SessionNotification, _connection: ConnectionTo<Agent>| {
            updates_tx
                .unbounded_send(notification.update)
                .map_err(Error::into_internal_error)
        },
        agent_client_protocol::on_receive_notification!(),
    );

    tokio::time::timeout(
        Duration::from_secs(10),
        client.connect_with(agent, async move |connection| {
            connection
                .send_request(v1::RewindSessionRequest::new("sess_1", "cur_1"))
                .block_task()
                .await?;
            let update = updates_rx
                .next()
                .await
                .expect("the agent should send a session_rewound update");
            assert_eq!(
                update,
                v1::SessionUpdate::SessionRewound(v1::SessionRewound::new("cur_1"))
            );
            Ok::<(), Error>(())
        }),
    )
    .await
    .expect("timed out")
    .unwrap();
}
