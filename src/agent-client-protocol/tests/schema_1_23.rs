//! Checks the changes from schema 1.23. `auth/status`, `auth/status_update`
//! and the `speed` config option category are stable, so they work without a
//! feature. With `unstable_quota`, `quota/status` and `quota/status_update`
//! are typed messages and `-32003` (Quota exceeded) is a named error code.

use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

mod v1_auth_status {
    use agent_client_protocol::{
        Agent, Client, Error, Responder, V1,
        v1::{ConnectionTo, schema as v1},
    };
    use futures::{StreamExt as _, channel::mpsc};
    use serde_json::json;

    use super::TIMEOUT;

    #[test]
    fn capability_and_speed_category_parse_without_a_feature() {
        let response: v1::InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 1,
            "agentCapabilities": { "auth": { "status": {} } }
        }))
        .unwrap();
        assert_eq!(
            response.agent_capabilities.auth.status,
            Some(v1::AuthStatusCapabilities::new())
        );

        let option: v1::SessionConfigOption = serde_json::from_value(json!({
            "type": "boolean",
            "id": "fast",
            "name": "Fast mode",
            "category": "speed",
            "currentValue": true
        }))
        .unwrap();
        assert_eq!(
            option.category,
            Some(v1::SessionConfigOptionCategory::Speed)
        );
    }

    /// A Client asks for the status, and the Agent reports a change with a
    /// notification that the Client handles.
    #[tokio::test]
    async fn client_queries_status_and_receives_updates() {
        let agent = Agent.v1().on_receive_request(
            async |_request: v1::AuthStatusRequest,
                   responder: Responder<v1::AuthStatusResponse, V1>,
                   connection: ConnectionTo<Client>| {
                connection.send_notification(v1::AuthStatusUpdateNotification::new(
                    v1::AuthState::Unauthenticated,
                ))?;
                responder.respond(
                    v1::AuthStatusResponse::new(v1::AuthState::Authenticated).accounts(vec![
                        v1::AuthAccount::new("Claude Max")
                            .active(true)
                            .email("user@example.com".to_string()),
                    ]),
                )
            },
            agent_client_protocol::on_receive_request!(),
        );
        let (updates_tx, mut updates_rx) = mpsc::unbounded();
        let client = Client.v1().on_receive_notification(
            async move |update: v1::AuthStatusUpdateNotification,
                        _connection: ConnectionTo<Agent>| {
                updates_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        );

        tokio::time::timeout(
            TIMEOUT,
            client.connect_with(agent, async move |connection| {
                let status = connection
                    .send_request(v1::AuthStatusRequest::new())
                    .block_task()
                    .await?;
                assert_eq!(status.state, v1::AuthState::Authenticated);
                assert_eq!(status.accounts[0].label, "Claude Max");
                let update = updates_rx.next().await.expect("an auth/status_update");
                assert_eq!(update.state, v1::AuthState::Unauthenticated);
                Ok::<(), Error>(())
            }),
        )
        .await
        .expect("timed out")
        .unwrap();
    }
}

#[cfg(feature = "unstable_protocol_v2")]
mod v2_auth_status {
    use agent_client_protocol::{
        Agent, Client, Error, Responder, V2,
        schema::ProtocolVersion,
        v2::{ConnectionTo, schema as v2},
    };
    use futures::{StreamExt as _, channel::mpsc};
    use serde_json::json;

    use super::TIMEOUT;

    #[test]
    fn capability_and_speed_category_parse() {
        let response: v2::InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 2,
            "info": { "name": "agent", "version": "1.0.0" },
            "capabilities": { "auth": { "status": {} } }
        }))
        .unwrap();
        assert_eq!(
            response.capabilities.auth.and_then(|auth| auth.status),
            Some(v2::AuthStatusCapabilities::new())
        );

        let option: v2::SessionConfigOption = serde_json::from_value(json!({
            "type": "boolean",
            "configId": "fast",
            "name": "Fast mode",
            "category": "speed",
            "currentValue": true
        }))
        .unwrap();
        assert_eq!(
            option.category,
            Some(v2::SessionConfigOptionCategory::Speed)
        );
    }

    #[tokio::test]
    async fn client_queries_status_and_receives_updates() {
        let agent = Agent
            .v2()
            .on_receive_request(
                async |_request: v2::InitializeRequest,
                       responder: Responder<v2::InitializeResponse, V2>,
                       _connection: ConnectionTo<Client>| {
                    responder.respond(
                        v2::InitializeResponse::new(
                            ProtocolVersion::V2,
                            v2::Implementation::new("auth-status-agent", "0.1.0"),
                        )
                        .capabilities(
                            v2::AgentCapabilities::new().auth(
                                v2::AgentAuthCapabilities::new()
                                    .status(v2::AuthStatusCapabilities::new()),
                            ),
                        ),
                    )
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async |_request: v2::AuthStatusRequest,
                       responder: Responder<v2::AuthStatusResponse, V2>,
                       connection: ConnectionTo<Client>| {
                    connection.send_notification(v2::AuthStatusUpdateNotification::new(
                        v2::AuthState::Unauthenticated,
                    ))?;
                    responder.respond(v2::AuthStatusResponse::new(v2::AuthState::NotRequired))
                },
                agent_client_protocol::on_receive_request!(),
            );
        let (updates_tx, mut updates_rx) = mpsc::unbounded();
        let client = Client.v2().on_receive_notification(
            async move |update: v2::AuthStatusUpdateNotification,
                        _connection: ConnectionTo<Agent>| {
                updates_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        );

        tokio::time::timeout(
            TIMEOUT,
            client.connect_with(agent, async move |connection| {
                let initialized = connection
                    .send_request(v2::InitializeRequest::new(
                        ProtocolVersion::V2,
                        v2::Implementation::new("auth-status-client", "0.1.0"),
                    ))
                    .block_task()
                    .await?;
                assert!(
                    initialized
                        .capabilities
                        .auth
                        .and_then(|auth| auth.status)
                        .is_some()
                );
                let status = connection
                    .send_request(v2::AuthStatusRequest::new())
                    .block_task()
                    .await?;
                assert_eq!(status.state, v2::AuthState::NotRequired);
                let update = updates_rx.next().await.expect("an auth/status_update");
                assert_eq!(update.state, v2::AuthState::Unauthenticated);
                Ok::<(), Error>(())
            }),
        )
        .await
        .expect("timed out")
        .unwrap();
    }
}

#[cfg(feature = "unstable_quota")]
mod v1_quota {
    use agent_client_protocol::{
        Agent, Client, Error, ErrorCode, JsonRpcMessage, JsonRpcResponse, Responder, V1,
        v1::{ConnectionTo, schema as v1},
    };
    use futures::{StreamExt as _, channel::mpsc};
    use serde_json::json;

    use super::TIMEOUT;

    fn snapshot() -> serde_json::Value {
        json!({
            "pools": [{
                "poolId": "plan",
                "label": "Plan usage",
                "state": "available",
                "meters": [{
                    "meterId": "five_hour",
                    "label": "5-hour limit",
                    "usedPercent": 42.0,
                    "window": "PT5H",
                    "resetsAt": "2026-10-06T18:00:00Z",
                    "status": "ok"
                }]
            }]
        })
    }

    #[test]
    fn messages_and_capability_round_trip() {
        let request = v1::ClientRequest::parse_message("quota/status", &json!({})).unwrap();
        assert!(matches!(request, v1::ClientRequest::QuotaStatusRequest(_)));
        assert_eq!(request.method(), "quota/status");

        let response = v1::AgentResponse::from_json("quota/status", snapshot()).unwrap();
        assert!(matches!(
            response,
            v1::AgentResponse::QuotaStatusResponse(_)
        ));
        assert_eq!(response.into_json("quota/status").unwrap(), snapshot());

        let update =
            v1::AgentNotification::parse_message("quota/status_update", &snapshot()).unwrap();
        assert!(matches!(
            update,
            v1::AgentNotification::QuotaStatusUpdateNotification(_)
        ));
        assert_eq!(update.to_untyped_message().unwrap().params(), &snapshot());

        let response: v1::InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 1,
            "agentCapabilities": { "quota": {} }
        }))
        .unwrap();
        assert_eq!(
            response.agent_capabilities.quota,
            Some(v1::QuotaCapabilities::new())
        );
    }

    /// The Agent sends a snapshot, answers `quota/status`, and reports a reached
    /// limit as `-32003` with `QuotaExceededErrorData`.
    #[tokio::test]
    async fn client_queries_quota_and_receives_updates_and_errors() {
        let agent = Agent.v1().on_receive_request(
            async |_request: v1::QuotaStatusRequest,
                   responder: Responder<v1::QuotaStatusResponse, V1>,
                   connection: ConnectionTo<Client>| {
                let snapshot: v1::QuotaStatusResponse = serde_json::from_value(snapshot())?;
                connection.send_notification(v1::QuotaStatusUpdateNotification::new(
                    snapshot.pools.clone(),
                ))?;
                responder.respond(snapshot)
            },
            agent_client_protocol::on_receive_request!(),
        );
        let agent = agent.on_receive_request(
            async |_request: v1::NewSessionRequest,
                   responder: Responder<v1::NewSessionResponse, V1>,
                   _connection: ConnectionTo<Client>| {
                let data = v1::QuotaExceededErrorData::new()
                    .pool_id(v1::QuotaPoolId::new("plan"))
                    .meter_id(v1::QuotaMeterId::new("five_hour"))
                    .resets_at("2026-10-06T18:00:00Z".to_string());
                responder.respond_with_error(
                    Error::quota_exceeded().data(serde_json::to_value(data).ok()),
                )
            },
            agent_client_protocol::on_receive_request!(),
        );
        let (updates_tx, mut updates_rx) = mpsc::unbounded();
        let client = Client.v1().on_receive_notification(
            async move |update: v1::QuotaStatusUpdateNotification,
                        _connection: ConnectionTo<Agent>| {
                updates_tx
                    .unbounded_send(update)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        );

        tokio::time::timeout(
            TIMEOUT,
            client.connect_with(agent, async move |connection| {
                let status = connection
                    .send_request(v1::QuotaStatusRequest::new())
                    .block_task()
                    .await?;
                assert_eq!(serde_json::to_value(&status)?, snapshot());
                let update = updates_rx.next().await.expect("a quota/status_update");
                assert_eq!(update.pools, status.pools);

                let error = connection
                    .send_request(v1::NewSessionRequest::new("/work"))
                    .block_task()
                    .await
                    .expect_err("the Agent reports a reached limit");
                assert_eq!(error.code, ErrorCode::QUOTA_EXCEEDED);
                assert_eq!(error.code, v1::ErrorCode::QuotaExceeded);
                assert_eq!(error.code.to_string(), "Quota exceeded");
                let data: v1::QuotaExceededErrorData =
                    serde_json::from_value(error.data.expect("quota error data"))?;
                assert_eq!(data.pool_id, Some(v1::QuotaPoolId::new("plan")));
                assert_eq!(data.meter_id, Some(v1::QuotaMeterId::new("five_hour")));
                assert_eq!(data.resets_at.as_deref(), Some("2026-10-06T18:00:00Z"));
                Ok::<(), Error>(())
            }),
        )
        .await
        .expect("timed out")
        .unwrap();
    }
}

#[cfg(all(feature = "unstable_quota", feature = "unstable_protocol_v2"))]
mod v2_quota {
    use agent_client_protocol::{
        Error, ErrorCode, JsonRpcMessage, JsonRpcResponse, v2::schema as v2,
    };
    use serde_json::json;

    #[test]
    fn messages_capability_and_error_round_trip() {
        let snapshot = json!({
            "pools": [{
                "poolId": "credits",
                "state": "exhausted",
                "meters": [{ "meterId": "balance", "remaining": 0.0, "unit": "USD", "status": "exceeded" }]
            }]
        });

        let request = v2::ClientRequest::parse_message("quota/status", &json!({})).unwrap();
        assert!(matches!(request, v2::ClientRequest::QuotaStatusRequest(_)));

        let response = v2::AgentResponse::from_json("quota/status", snapshot.clone()).unwrap();
        assert!(matches!(
            response,
            v2::AgentResponse::QuotaStatusResponse(_)
        ));
        assert_eq!(response.into_json("quota/status").unwrap(), snapshot);

        let update =
            v2::AgentNotification::parse_message("quota/status_update", &snapshot).unwrap();
        assert!(matches!(
            update,
            v2::AgentNotification::QuotaStatusUpdateNotification(_)
        ));
        assert_eq!(update.to_untyped_message().unwrap().params(), &snapshot);

        let response: v2::InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 2,
            "info": { "name": "agent", "version": "1.0.0" },
            "capabilities": { "quota": {} }
        }))
        .unwrap();
        assert_eq!(
            response.capabilities.quota,
            Some(v2::QuotaCapabilities::new())
        );

        // The SDK error and the v2 schema error agree on the code and its data.
        let data = v2::QuotaExceededErrorData::new().pool_id(v2::QuotaPoolId::new("credits"));
        let error = Error::quota_exceeded().data(serde_json::to_value(&data).ok());
        let schema = v2::Error::from(error.clone());
        assert_eq!(schema.code, v2::ErrorCode::QuotaExceeded);
        assert_eq!(error.code, ErrorCode::QUOTA_EXCEEDED);
        assert_eq!(
            serde_json::to_value(&schema).unwrap(),
            json!({ "code": -32003, "message": "Quota exceeded", "data": { "poolId": "credits" } })
        );
        assert_eq!(
            serde_json::from_value::<v2::QuotaExceededErrorData>(schema.data.unwrap()).unwrap(),
            data
        );
    }
}
