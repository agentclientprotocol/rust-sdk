//! MCP tools that own `!Send` JavaScript values, run on single-threaded
//! `wasm32-unknown-unknown`.
//!
//! rmcp needs a Tokio runtime on every target, so these tests block on one.
//! They do not enter a `LocalSet`, because the integration must not need it.
//! Servers attached to an ACP session are not covered. rmcp reads the clock when
//! it closes their service, and this target has none.
//!
//! Run it with `just test-browser-wasm`. Other targets compile nothing here.
#![cfg(all(
    feature = "rmcp_3",
    target_family = "wasm",
    target_os = "unknown",
    not(target_feature = "atomics")
))]

use std::{cell::Cell, rc::Rc};

use agent_client_protocol::{
    Role, RunWithConnectionTo, UntypedMessage, mcp_server::McpServer, role::mcp,
};
use agent_client_protocol_rmcp::rmcp_3::{McpServerExt as _, tool_fn};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasm_bindgen::JsValue;
use wasm_bindgen_test::wasm_bindgen_test;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct Echo {
    message: String,
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

/// A server whose tool holds a `JsValue` across an await and counts its calls
/// in an `Rc`.
fn local_server<R: Role>(calls: Rc<Cell<u32>>) -> McpServer<R, impl RunWithConnectionTo<R>> {
    let host = JsValue::from_str("host");
    McpServer::<R>::builder("local-tools")
        .tool_fn(
            "echo",
            "Echo a message",
            async move |input: Echo, _cx| {
                let host = host.clone();
                tokio::task::yield_now().await;
                assert_eq!(host, "host");
                calls.set(calls.get() + 1);
                Ok(input)
            },
            tool_fn!(),
        )
        .build()
}

fn call_echo() -> Value {
    json!({
        "name": "echo",
        "arguments": {"message": "hello"},
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": {"name": "browser-test", "version": "1"},
        },
    })
}

#[wasm_bindgen_test]
fn standalone_server_runs_local_tools() {
    let calls = Rc::new(Cell::new(0));
    block_on(
        mcp::Client
            .builder()
            .connect_with(local_server(calls.clone()), async |connection| {
                let result: Value = connection
                    .send_request(UntypedMessage::new("tools/call", call_echo())?)
                    .block_task()
                    .await?;
                assert_eq!(result["structuredContent"], json!({"message": "hello"}));
                Ok(())
            }),
    )
    .unwrap();
    assert_eq!(calls.get(), 1);
}
