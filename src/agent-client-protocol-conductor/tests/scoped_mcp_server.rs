//! Test that MCP servers can reference stack-local data.
//!
//! This test demonstrates the new scoped lifetime feature where an MCP tool
//! can capture references to stack-local data (like a Vec) and push to it
//! when the tool is invoked.

use agent_client_protocol::mcp_server::McpServer;
use agent_client_protocol::v1::SessionSetup;
use agent_client_protocol::{Agent, Conductor, ConnectTo, Proxy, Role, RunWithConnectionTo};
use agent_client_protocol_conductor::{ConductorImpl, ProxiesAndAgent};
use agent_client_protocol_polyfill::mcp_over_acp::McpOverAcpPolyfill;
use agent_client_protocol_rmcp::rmcp_3::McpServerExt as _;
use agent_client_protocol_test::testy::{TestyCommand, v1::Testy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// Test that an MCP tool can push to a stack-local vector.
///
/// This validates the scoped lifetime feature - the tool closure captures
/// a reference to `collected_values` which lives on the stack.
#[tokio::test]
async fn test_scoped_mcp_server_through_proxy() -> Result<(), agent_client_protocol::Error> {
    let conductor = ConductorImpl::new_agent(
        "conductor".to_string(),
        ProxiesAndAgent::new(Testy::new())
            .proxy(ScopedProxy)
            .proxy(McpOverAcpPolyfill::http()),
    );

    let result = yopo::prompt(
        conductor,
        TestyCommand::CallTool {
            server: "test".to_string(),
            tool: "push".to_string(),
            params: serde_json::json!({"elements": ["Hello", "world"]}),
        }
        .to_prompt(),
    )
    .await?;

    expect_test::expect![[r#"
        "OK: CallToolResult { result_type: Some(ResultType(\"complete\")), content: [Text(TextContent { text: \"2\", meta: None, annotations: None })], structured_content: None, is_error: Some(false), meta: None }"
    "#]].assert_debug_eq(&result);

    Ok(())
}

/// Test that an MCP tool can push to a stack-local vector through a session.
///
/// This validates the scoped lifetime feature with session-scoped MCP servers.
/// The MCP server captures a reference to stack-local data that lives for
/// the duration of the session.
#[tokio::test]
async fn test_scoped_mcp_server_through_session() -> Result<(), agent_client_protocol::Error> {
    // Run the client
    agent_client_protocol::Client.v1()
        .connect_with(
            ConductorImpl::new_agent(
                "conductor".to_string(),
                ProxiesAndAgent::new(Testy::new()).proxy(McpOverAcpPolyfill::http()),
            ),
            async |cx| {
                // Initialize first
                cx.send_request(agent_client_protocol::v1::schema::InitializeRequest::new(
                    agent_client_protocol::schema::ProtocolVersion::V1,
                ))
                .block_task()
                .await?;

                let collected_values = Mutex::new(Vec::new());
                let result = cx
                    .build_session_cwd()?
                    .with_mcp_server(make_mcp_server::<Agent>(&collected_values))?
                    .block_task()
                    .run_until(async |SessionSetup { session: mut active_session, .. }| {
                        active_session
                            .send_prompt(TestyCommand::CallTool {
                                server: "test".to_string(),
                                tool: "push".to_string(),
                                params: serde_json::json!({"elements": ["Hello", "world"]}),
                            }.to_prompt())?;
                        active_session.read_to_string().await
                    })
                    .await?;

                expect_test::expect![[r#"
                    "OK: CallToolResult { result_type: Some(ResultType(\"complete\")), content: [Text(TextContent { text: \"2\", meta: None, annotations: None })], structured_content: None, is_error: Some(false), meta: None }"
                "#]].assert_debug_eq(&result);

                Ok(())
            },
        )
        .await?;

    Ok(())
}

struct ScopedProxy;

fn make_mcp_server<Counterpart: Role>(
    values: &Mutex<Vec<String>>,
) -> McpServer<Counterpart, impl RunWithConnectionTo<Counterpart>> {
    #[derive(Serialize, Deserialize, JsonSchema)]
    struct PushInput {
        elements: Vec<String>,
    }

    McpServer::builder("test".to_string())
        .instructions("A test MCP server with scoped tool")
        .tool_fn_mut(
            "push",
            "Push a value to the collected values",
            async |input: PushInput, _cx| {
                let mut values = values.lock().expect("not poisoned");
                values.extend(input.elements);
                Ok(values.len())
            },
            agent_client_protocol::tool_fn_mut!(),
        )
        .tool_fn_mut(
            "get",
            "Get the collected values",
            async |(): (), _cx| {
                let values = values.lock().expect("not poisoned");
                Ok(values.clone())
            },
            agent_client_protocol::tool_fn_mut!(),
        )
        .build()
}

impl ConnectTo<Conductor> for ScopedProxy {
    async fn connect_to(
        self,
        client: impl ConnectTo<Proxy>,
    ) -> Result<(), agent_client_protocol::Error> {
        // Stack-local data that the MCP tool will push to
        let values: Mutex<Vec<String>> = Mutex::new(Vec::new());

        // Build the MCP server that captures a reference to collected_values
        let mcp_server = make_mcp_server::<agent_client_protocol::Conductor>(&values);

        Proxy
            .v1()
            .name("scoped-mcp-server")
            .with_mcp_server(mcp_server)
            .connect_to(client)
            .await
    }
}
