//! An agent that reports its usage limits and a client that shows them.
//!
//! Both sides run in this process:
//!
//! ```text
//! cargo run -p agent-client-protocol --features unstable_quota --example quota
//! ```
//!
//! The example uses ACP v1. ACP v2 has the same method, notification and types.

use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::schema::{
    AgentCapabilities, ErrorCode, InitializeRequest, InitializeResponse, NewSessionRequest,
    NewSessionResponse, PromptRequest, PromptResponse, QuotaCapabilities, QuotaExceededErrorData,
    QuotaMeter, QuotaMeterId, QuotaMeterStatus, QuotaPool, QuotaPoolId, QuotaPoolState,
    QuotaStatusRequest, QuotaStatusResponse, QuotaStatusUpdateNotification, StopReason,
};
use agent_client_protocol::{Agent, Client, ConnectTo, Error, Result, schema::ProtocolVersion};

const RESETS_AT: &str = "2026-10-06T18:00:00Z";

/// The quota the agent currently knows. A real agent takes it from its
/// provider. Keeping one current value for both messages means `quota/status`
/// never returns older data than the last `quota/status_update`.
#[derive(Clone)]
struct Quota(Arc<Mutex<f64>>);

impl Quota {
    fn pools(&self) -> Vec<QuotaPool> {
        let used_percent = *self.0.lock().expect("quota lock poisoned");
        let (state, status) = if used_percent >= 100.0 {
            (QuotaPoolState::Exhausted, QuotaMeterStatus::Exceeded)
        } else {
            (QuotaPoolState::Available, QuotaMeterStatus::Ok)
        };
        let meter = QuotaMeter::new("five_hour")
            .label("5-hour limit")
            .used_percent(used_percent)
            .window("PT5H")
            .resets_at(RESETS_AT)
            .status(status);
        vec![
            QuotaPool::new("plan", vec![meter])
                .label("Plan usage")
                .state(state),
        ]
    }

    /// Count one prompt, or fail when the limit was already reached.
    fn use_prompt(&self) -> Result<()> {
        let mut used_percent = self.0.lock().expect("quota lock poisoned");
        if *used_percent >= 100.0 {
            // The IDs match the snapshot that the last update sent.
            let data = QuotaExceededErrorData::new()
                .pool_id(QuotaPoolId::new("plan"))
                .meter_id(QuotaMeterId::new("five_hour"))
                .resets_at(RESETS_AT);
            return Err(Error::quota_exceeded().data(serde_json::to_value(data).ok()));
        }
        *used_percent += 30.0;
        Ok(())
    }
}

fn quota_agent() -> impl ConnectTo<Client> {
    let quota = Quota(Arc::new(Mutex::new(40.0)));
    let prompt_quota = quota.clone();
    Agent
        .v1()
        .name("quota-example-agent")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _connection| {
                responder.respond(
                    InitializeResponse::new(request.protocol_version).agent_capabilities(
                        AgentCapabilities::new().quota(QuotaCapabilities::new()),
                    ),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: QuotaStatusRequest, responder, _connection| {
                responder.respond(QuotaStatusResponse::new(quota.pools()))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: NewSessionRequest, responder, _connection| {
                responder.respond(NewSessionResponse::new("quota-session"))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: PromptRequest, responder, connection| {
                if let Err(error) = prompt_quota.use_prompt() {
                    return responder.respond_with_error(error);
                }
                connection
                    .send_notification(QuotaStatusUpdateNotification::new(prompt_quota.pools()))?;
                responder.respond(PromptResponse::new(StopReason::EndTurn))
            },
            agent_client_protocol::on_receive_request!(),
        )
}

/// Every snapshot is complete, so the client shows it as it is.
fn show_quota(source: &str, pools: &[QuotaPool]) {
    println!("[client] {source}");
    for pool in pools {
        let name = pool.label.as_deref().unwrap_or(&pool.pool_id.0);
        let state = pool
            .state
            .as_ref()
            .map_or("unknown".to_string(), |state| format!("{state:?}"));
        println!("  {name}: {state}");
        for meter in &pool.meters {
            let name = meter.label.as_deref().unwrap_or(&meter.meter_id.0);
            // `None` is not zero. It means the agent did not report the value.
            let used = meter
                .used_percent
                .map_or("not reported".to_string(), |percent| format!("{percent}%"));
            let resets_at = meter.resets_at.as_deref().unwrap_or("an unknown time");
            println!("    {name}: {used}, resets at {resets_at}");
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    Client
        .v1()
        .name("quota-example-client")
        .on_receive_notification(
            async move |update: QuotaStatusUpdateNotification, _connection| {
                show_quota("quota/status_update", &update.pools);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(quota_agent(), async move |connection| {
            let initialized = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            // Only call `quota/status` when the agent advertises `quota`.
            if initialized.agent_capabilities.quota.is_some() {
                let status = connection
                    .send_request(QuotaStatusRequest::new())
                    .block_task()
                    .await?;
                show_quota("quota/status", &status.pools);
            }

            let cwd = std::env::current_dir().map_err(Error::into_internal_error)?;
            let session_id = connection
                .send_request(NewSessionRequest::new(cwd))
                .block_task()
                .await?
                .session_id;
            // The third prompt fails, because the second one reaches the limit.
            for text in ["First", "Second", "Third"] {
                let result = connection
                    .send_request(PromptRequest::new(
                        session_id.clone(),
                        vec![text.to_string().into()],
                    ))
                    .block_task()
                    .await;
                match result {
                    Ok(response) => {
                        println!("[client] {text} prompt: {:?}", response.stop_reason);
                    }
                    Err(error) if error.code == ErrorCode::QuotaExceeded => {
                        let resets_at = error
                            .data
                            .and_then(|data| {
                                serde_json::from_value::<QuotaExceededErrorData>(data).ok()
                            })
                            .and_then(|data| data.resets_at);
                        println!(
                            "[client] {text} prompt: {}, resets at {}",
                            error.message,
                            resets_at.as_deref().unwrap_or("an unknown time"),
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })
        .await
}
