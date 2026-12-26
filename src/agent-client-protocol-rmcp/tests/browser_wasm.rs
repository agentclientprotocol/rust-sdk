//! Calls an MCP tool that owns a value which is not `Send`.
//!
//! rmcp needs a Tokio runtime on every target. The test does not enter a
//! `LocalSet`, because servers must work without one.
//!
//! Run it with `just test-browser-wasm`. It is empty on other targets.
#![cfg(all(
    feature = "rmcp_3",
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
))]

use std::{cell::Cell, rc::Rc};

use agent_client_protocol::{UntypedMessage, mcp_server::McpServer, role::mcp};
use agent_client_protocol_rmcp::rmcp_3::{McpServerExt as _, tool_fn};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasm_bindgen_test::wasm_bindgen_test;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct Echo {
    message: String,
}

#[wasm_bindgen_test]
fn tools_do_not_need_send() {
    let calls = Rc::new(Cell::new(0));
    let server = McpServer::builder("local-tools")
        .tool_fn(
            "echo",
            "Echo a message",
            {
                let calls = calls.clone();
                async move |input: Echo, _cx| {
                    let calls = calls.clone();
                    tokio::task::yield_now().await;
                    calls.set(calls.get() + 1);
                    Ok(input)
                }
            },
            tool_fn!(),
        )
        .build();

    let client = mcp::Client
        .builder()
        .connect_with(server, async |connection| {
            let request = json!({
                "name": "echo",
                "arguments": {"message": "hello"},
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {},
                    "io.modelcontextprotocol/clientInfo": {"name": "browser-test", "version": "1"},
                },
            });
            let result: Value = connection
                .send_request(UntypedMessage::new("tools/call", request)?)
                .block_task()
                .await?;
            assert_eq!(result["structuredContent"], json!({"message": "hello"}));
            assert_eq!(calls.get(), 1);
            Ok(())
        });

    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(client)
        .unwrap();
}
