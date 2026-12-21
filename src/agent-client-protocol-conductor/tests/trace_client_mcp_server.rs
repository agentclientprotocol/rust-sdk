//! Snapshot test for trace events when a client-hosted MCP server handles tool calls.
//!
//! This test demonstrates the full round-trip flow:
//! 1. Client → Agent: initialize, session/new, session/prompt (left-to-right ACP)
//! 2. Agent → Client: MCP initialize, tools/call (right-to-left MCP, all the way back!)
//! 3. Client → Agent: MCP response
//! 4. Agent → Client: session/update notification, prompt response
//!
//! Unlike `trace_mcp_tool_call.rs`, which tests proxy-hosted MCP servers, this test
//! verifies that MCP requests travel all the way back to the client.

use agent_client_protocol::mcp_server::McpServer;
use agent_client_protocol::v1::SessionSetup;
use agent_client_protocol::{Client, Role, RunWithConnectionTo};
use agent_client_protocol::{schema::ProtocolVersion, v1::schema::InitializeRequest};
use agent_client_protocol_conductor::trace::TraceEvent;
use agent_client_protocol_conductor::{ConductorImpl, ProxiesAndAgent};
use agent_client_protocol_polyfill::mcp_over_acp::McpOverAcpPolyfill;
use agent_client_protocol_rmcp::rmcp_3::McpServerExt as _;
use agent_client_protocol_test::testy::{TestyCommand, v1::Testy};
use expect_test::expect;
use futures::StreamExt;
use futures::channel::mpsc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::io::duplex;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

/// Normalize events for stable snapshot testing.
///
/// - Strips timestamps (set to 0.0)
/// - Replaces UUIDs with sequential IDs (id:0, id:1, etc.)
/// - Replaces session IDs with "session:0", etc.
/// - Replaces loopback HTTP endpoints with `http:endpoint:0`, etc.
/// - Replaces MCP server and logical request IDs with stable sequential IDs
/// - Redacts runtime-generated HTTP Authorization headers
struct EventNormalizer {
    id_map: HashMap<String, String>,
    next_id: usize,
    session_map: HashMap<String, String>,
    next_session: usize,
    endpoint_map: HashMap<String, String>,
    next_endpoint: usize,
    server_map: HashMap<String, String>,
    next_server: usize,
    request_map: HashMap<String, String>,
    next_request: usize,
}

impl EventNormalizer {
    fn new() -> Self {
        Self {
            id_map: HashMap::new(),
            next_id: 0,
            session_map: HashMap::new(),
            next_session: 0,
            endpoint_map: HashMap::new(),
            next_endpoint: 0,
            server_map: HashMap::new(),
            next_server: 0,
            request_map: HashMap::new(),
            next_request: 0,
        }
    }

    fn normalize_id(&mut self, id: serde_json::Value) -> serde_json::Value {
        let id_str = match &id {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            _ => return id,
        };

        let normalized = self.id_map.entry(id_str).or_insert_with(|| {
            let n = format!("id:{}", self.next_id);
            self.next_id += 1;
            n
        });

        serde_json::Value::String(normalized.clone())
    }

    fn normalize_session(&mut self, session: Option<String>) -> Option<String> {
        session.map(|s| self.normalize_session_id(&s))
    }

    fn normalize_session_id(&mut self, session: &str) -> String {
        self.session_map
            .entry(session.to_string())
            .or_insert_with(|| {
                let n = format!("session:{}", self.next_session);
                self.next_session += 1;
                n
            })
            .clone()
    }

    fn normalize_endpoint(&mut self, url: &str) -> String {
        self.endpoint_map
            .entry(url.to_string())
            .or_insert_with(|| {
                let n = format!("http:endpoint:{}", self.next_endpoint);
                self.next_endpoint += 1;
                n
            })
            .clone()
    }

    fn normalize_server_id(&mut self, id: &str) -> String {
        self.server_map
            .entry(id.to_string())
            .or_insert_with(|| {
                let n = format!("server:{}", self.next_server);
                self.next_server += 1;
                n
            })
            .clone()
    }

    fn normalize_request_id(&mut self, id: &str) -> String {
        self.request_map
            .entry(id.to_string())
            .or_insert_with(|| {
                let n = format!("request:{}", self.next_request);
                self.next_request += 1;
                n
            })
            .clone()
    }

    /// Recursively normalize session IDs, MCP endpoints, and MCP IDs in JSON values.
    fn normalize_json(&mut self, value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(map) => {
                let is_authorization_header = map
                    .get("name")
                    .and_then(|v| v.as_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case("authorization"));
                let normalized: serde_json::Map<String, serde_json::Value> = map
                    .into_iter()
                    .map(|(k, v)| {
                        let v = if k == "sessionId" {
                            if let serde_json::Value::String(s) = &v {
                                serde_json::Value::String(self.normalize_session_id(s))
                            } else {
                                self.normalize_json(v)
                            }
                        } else if k == "url" {
                            if let serde_json::Value::String(s) = &v {
                                if s.starts_with("http://127.0.0.1:")
                                    || s.starts_with("http://localhost:")
                                {
                                    serde_json::Value::String(self.normalize_endpoint(s))
                                } else {
                                    v
                                }
                            } else {
                                self.normalize_json(v)
                            }
                        } else if k == "serverId" {
                            if let serde_json::Value::String(s) = &v {
                                serde_json::Value::String(self.normalize_server_id(s))
                            } else {
                                self.normalize_json(v)
                            }
                        } else if k == "requestId" {
                            if let serde_json::Value::String(s) = &v {
                                serde_json::Value::String(self.normalize_request_id(s))
                            } else {
                                self.normalize_json(v)
                            }
                        } else if is_authorization_header && k == "value" {
                            serde_json::Value::String("[REDACTED]".into())
                        } else {
                            self.normalize_json(v)
                        };
                        (k, v)
                    })
                    .collect();
                serde_json::Value::Object(normalized)
            }
            serde_json::Value::Array(arr) => {
                serde_json::Value::Array(arr.into_iter().map(|v| self.normalize_json(v)).collect())
            }
            other => other,
        }
    }

    fn normalize_events(&mut self, events: Vec<TraceEvent>) -> Vec<TraceEvent> {
        events
            .into_iter()
            .map(|event| match event {
                TraceEvent::Request(mut r) => {
                    r.ts = 0.0;
                    r.id = self.normalize_id(r.id);
                    r.session = self.normalize_session(r.session);
                    r.params = self.normalize_json(r.params);
                    TraceEvent::Request(r)
                }
                TraceEvent::Response(mut r) => {
                    r.ts = 0.0;
                    r.id = self.normalize_id(r.id);
                    r.payload = self.normalize_json(r.payload);
                    TraceEvent::Response(r)
                }
                TraceEvent::Notification(mut n) => {
                    n.ts = 0.0;
                    n.session = self.normalize_session(n.session);
                    n.params = self.normalize_json(n.params);
                    TraceEvent::Notification(n)
                }
                _ => panic!("unknown trace event type"),
            })
            .collect()
    }
}

/// Create an MCP server with an echo tool for testing.
fn make_echo_mcp_server<R: Role>(
    call_count: &Mutex<usize>,
) -> McpServer<R::Counterpart, impl RunWithConnectionTo<R::Counterpart>> {
    #[derive(Serialize, Deserialize, JsonSchema)]
    struct EchoInput {
        message: String,
    }

    #[derive(Serialize, JsonSchema)]
    struct EchoOutput {
        echoed: String,
        call_number: usize,
    }

    McpServer::builder("echo-server".to_string())
        .instructions("A test MCP server hosted by the client")
        .tool_fn_mut(
            "echo",
            "Echoes back the input message",
            async |input: EchoInput, _cx| {
                let mut count = call_count.lock().expect("not poisoned");
                *count += 1;
                Ok(EchoOutput {
                    echoed: format!("Client echoes: {}", input.message),
                    call_number: *count,
                })
            },
            agent_client_protocol::tool_fn_mut!(),
        )
        .build()
}

#[tokio::test]
async fn test_trace_client_mcp_server() -> Result<(), agent_client_protocol::Error> {
    // Create channel for collecting trace events
    let (trace_tx, trace_rx) = mpsc::unbounded();

    // Create duplex streams for client <-> conductor communication
    let (client_write, conductor_read) = duplex(8192);
    let (conductor_write, client_read) = duplex(8192);

    // Spawn the conductor with Testy (no application proxies; only the compatibility adapter).
    let conductor_handle = tokio::spawn(async move {
        ConductorImpl::new_agent(
            "conductor".to_string(),
            ProxiesAndAgent::new(Testy::new()).proxy(McpOverAcpPolyfill::http()),
        )
        .trace_to(trace_tx)
        .run(agent_client_protocol::ByteStreams::new(
            conductor_write.compat_write(),
            conductor_read.compat(),
        ))
        .await
    });

    // Run the client with a client-hosted MCP server
    let test_result = tokio::time::timeout(std::time::Duration::from_secs(30), async move {
        agent_client_protocol::Client
            .v1()
            .name("test-client")
            .connect_with(
                agent_client_protocol::ByteStreams::new(
                    client_write.compat_write(),
                    client_read.compat(),
                ),
                async |cx| {
                    // Initialize
                    cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                        .block_task()
                        .await?;

                    // Stack-local state that the MCP tool will modify
                    let call_count = Mutex::new(0usize);

                    // Build session with client-hosted MCP server
                    let result = cx
                        .build_session("/tmp")
                        .with_mcp_server(make_echo_mcp_server::<Client>(&call_count))?
                        .block_task()
                        .run_until(async |SessionSetup { mut session, .. }| {
                            // Send prompt that triggers MCP tool call
                            // The tool call will travel: agent → conductor → client
                            session.send_prompt(TestyCommand::CallTool {
                                server: "echo-server".to_string(),
                                tool: "echo".to_string(),
                                params: serde_json::json!({"message": "Hello from client test!"}),
                            }.to_prompt())?;
                            session.read_to_string().await
                        })
                        .await?;

                    // Verify the tool was called
                    assert_eq!(*call_count.lock().unwrap(), 1);

                    // Verify the response contains our echo
                    assert!(result.contains("Client echoes: Hello from client test!"));

                    Ok(())
                },
            )
            .await
    })
    .await
    .expect("Test timed out");

    // Abort the conductor to close the trace channel
    conductor_handle.abort();

    // Collect and normalize trace events
    let mut normalizer = EventNormalizer::new();
    let events = normalizer.normalize_events(trace_rx.collect().await);

    // Snapshot the trace events
    // This should show the full round-trip:
    // 1. Client -> Agent: initialize, session/new, session/prompt (left-to-right ACP)
    // 2. Agent -> Client: MCP initialize, tools/call (right-to-left MCP - all the way back!)
    // 3. Client -> Agent: MCP response
    // 4. Agent -> Client: session/update notification, prompt response
    expect![[r#"
        [
            Request(
                RequestEvent {
                    ts: 0.0,
                    protocol: Acp,
                    from: "Client",
                    to: "Proxy(0)",
                    id: String("id:0"),
                    method: "proxy/initialize",
                    session: None,
                    params: Object {
                        "protocolVersion": Number(1),
                        "clientCapabilities": Object {
                            "fs": Object {
                                "readTextFile": Bool(false),
                                "writeTextFile": Bool(false),
                            },
                            "terminal": Bool(false),
                            "auth": Object {
                                "terminal": Bool(false),
                            },
                        },
                    },
                },
            ),
            Request(
                RequestEvent {
                    ts: 0.0,
                    protocol: Acp,
                    from: "Proxy(0)",
                    to: "Agent",
                    id: String("id:1"),
                    method: "initialize",
                    session: None,
                    params: Object {
                        "protocolVersion": Number(1),
                        "clientCapabilities": Object {
                            "fs": Object {
                                "readTextFile": Bool(false),
                                "writeTextFile": Bool(false),
                            },
                            "terminal": Bool(false),
                            "auth": Object {
                                "terminal": Bool(false),
                            },
                        },
                    },
                },
            ),
            Response(
                ResponseEvent {
                    ts: 0.0,
                    from: "Agent",
                    to: "Proxy(0)",
                    id: String("id:1"),
                    is_error: false,
                    error_domain: None,
                    payload: Object {
                        "protocolVersion": Number(1),
                        "agentCapabilities": Object {
                            "loadSession": Bool(true),
                            "promptCapabilities": Object {
                                "image": Bool(true),
                                "audio": Bool(true),
                                "embeddedContext": Bool(true),
                            },
                            "mcpCapabilities": Object {
                                "http": Bool(true),
                                "sse": Bool(false),
                                "acp": Bool(false),
                            },
                            "sessionCapabilities": Object {
                                "list": Object {},
                                "delete": Object {},
                                "additionalDirectories": Object {},
                                "options": Object {},
                                "resume": Object {},
                                "close": Object {},
                            },
                            "auth": Object {
                                "logout": Object {},
                            },
                        },
                        "authMethods": Array [
                            Object {
                                "id": String("testy-agent-auth"),
                                "name": String("Testy agent auth"),
                                "description": String("Deterministic no-op authentication for ACP client testing"),
                            },
                        ],
                    },
                },
            ),
            Response(
                ResponseEvent {
                    ts: 0.0,
                    from: "Proxy(0)",
                    to: "Client",
                    id: String("id:0"),
                    is_error: false,
                    error_domain: None,
                    payload: Object {
                        "protocolVersion": Number(1),
                        "agentCapabilities": Object {
                            "loadSession": Bool(true),
                            "promptCapabilities": Object {
                                "image": Bool(true),
                                "audio": Bool(true),
                                "embeddedContext": Bool(true),
                            },
                            "mcpCapabilities": Object {
                                "http": Bool(true),
                                "sse": Bool(false),
                                "acp": Bool(true),
                            },
                            "sessionCapabilities": Object {
                                "list": Object {},
                                "delete": Object {},
                                "additionalDirectories": Object {},
                                "options": Object {},
                                "resume": Object {},
                                "close": Object {},
                            },
                            "auth": Object {
                                "logout": Object {},
                            },
                        },
                        "authMethods": Array [
                            Object {
                                "id": String("testy-agent-auth"),
                                "name": String("Testy agent auth"),
                                "description": String("Deterministic no-op authentication for ACP client testing"),
                            },
                        ],
                    },
                },
            ),
            Request(
                RequestEvent {
                    ts: 0.0,
                    protocol: Acp,
                    from: "Client",
                    to: "Proxy(0)",
                    id: String("id:2"),
                    method: "session/new",
                    session: None,
                    params: Object {
                        "cwd": String("/tmp"),
                        "mcpServers": Array [
                            Object {
                                "type": String("acp"),
                                "name": String("echo-server"),
                                "serverId": String("server:0"),
                            },
                        ],
                    },
                },
            ),
            Request(
                RequestEvent {
                    ts: 0.0,
                    protocol: Acp,
                    from: "Proxy(0)",
                    to: "Agent",
                    id: String("id:3"),
                    method: "session/new",
                    session: None,
                    params: Object {
                        "cwd": String("/tmp"),
                        "mcpServers": Array [
                            Object {
                                "type": String("http"),
                                "name": String("echo-server"),
                                "url": String("http:endpoint:0"),
                                "headers": Array [
                                    Object {
                                        "name": String("Authorization"),
                                        "value": String("[REDACTED]"),
                                    },
                                ],
                            },
                        ],
                    },
                },
            ),
            Response(
                ResponseEvent {
                    ts: 0.0,
                    from: "Agent",
                    to: "Proxy(0)",
                    id: String("id:3"),
                    is_error: false,
                    error_domain: None,
                    payload: Object {
                        "sessionId": String("session:0"),
                        "modes": Object {
                            "currentModeId": String("chat"),
                            "availableModes": Array [
                                Object {
                                    "id": String("chat"),
                                    "name": String("Chat"),
                                    "description": String("Default deterministic chat mode"),
                                },
                                Object {
                                    "id": String("plan"),
                                    "name": String("Plan"),
                                    "description": String("Planning-focused test mode"),
                                },
                            ],
                        },
                        "configOptions": Array [
                            Object {
                                "id": String("verbosity"),
                                "name": String("Verbosity"),
                                "description": String("Controls how much text Testy includes in summaries"),
                                "type": String("select"),
                                "currentValue": String("normal"),
                                "options": Array [
                                    Object {
                                        "value": String("brief"),
                                        "name": String("Brief"),
                                    },
                                    Object {
                                        "value": String("normal"),
                                        "name": String("Normal"),
                                    },
                                    Object {
                                        "value": String("verbose"),
                                        "name": String("Verbose"),
                                    },
                                ],
                            },
                        ],
                    },
                },
            ),
            Response(
                ResponseEvent {
                    ts: 0.0,
                    from: "Proxy(0)",
                    to: "Client",
                    id: String("id:2"),
                    is_error: false,
                    error_domain: None,
                    payload: Object {
                        "sessionId": String("session:0"),
                        "modes": Object {
                            "currentModeId": String("chat"),
                            "availableModes": Array [
                                Object {
                                    "id": String("chat"),
                                    "name": String("Chat"),
                                    "description": String("Default deterministic chat mode"),
                                },
                                Object {
                                    "id": String("plan"),
                                    "name": String("Plan"),
                                    "description": String("Planning-focused test mode"),
                                },
                            ],
                        },
                        "configOptions": Array [
                            Object {
                                "id": String("verbosity"),
                                "name": String("Verbosity"),
                                "description": String("Controls how much text Testy includes in summaries"),
                                "type": String("select"),
                                "currentValue": String("normal"),
                                "options": Array [
                                    Object {
                                        "value": String("brief"),
                                        "name": String("Brief"),
                                    },
                                    Object {
                                        "value": String("normal"),
                                        "name": String("Normal"),
                                    },
                                    Object {
                                        "value": String("verbose"),
                                        "name": String("Verbose"),
                                    },
                                ],
                            },
                        ],
                    },
                },
            ),
            Request(
                RequestEvent {
                    ts: 0.0,
                    protocol: Acp,
                    from: "Client",
                    to: "Proxy(0)",
                    id: String("id:4"),
                    method: "session/prompt",
                    session: None,
                    params: Object {
                        "sessionId": String("session:0"),
                        "prompt": Array [
                            Object {
                                "type": String("text"),
                                "text": String("{\"command\":\"call_tool\",\"server\":\"echo-server\",\"tool\":\"echo\",\"params\":{\"message\":\"Hello from client test!\"}}"),
                            },
                        ],
                    },
                },
            ),
            Request(
                RequestEvent {
                    ts: 0.0,
                    protocol: Acp,
                    from: "Proxy(0)",
                    to: "Agent",
                    id: String("id:5"),
                    method: "session/prompt",
                    session: None,
                    params: Object {
                        "sessionId": String("session:0"),
                        "prompt": Array [
                            Object {
                                "type": String("text"),
                                "text": String("{\"command\":\"call_tool\",\"server\":\"echo-server\",\"tool\":\"echo\",\"params\":{\"message\":\"Hello from client test!\"}}"),
                            },
                        ],
                    },
                },
            ),
            Notification(
                NotificationEvent {
                    ts: 0.0,
                    protocol: Acp,
                    from: "Agent",
                    to: "Proxy(0)",
                    method: "session/update",
                    session: None,
                    params: Object {
                        "sessionId": String("session:0"),
                        "update": Object {
                            "sessionUpdate": String("agent_message_chunk"),
                            "content": Object {
                                "type": String("text"),
                                "text": String("OK: CallToolResult { result_type: Some(ResultType(\"complete\")), content: [Text(TextContent { text: \"{\\\"echoed\\\":\\\"Client echoes: Hello from client test!\\\",\\\"call_number\\\":1}\", meta: None, annotations: None })], structured_content: Some(Object {\"echoed\": String(\"Client echoes: Hello from client test!\"), \"call_number\": Number(1)}), is_error: Some(false), meta: None }"),
                            },
                            "messageId": String("testy-message-end-turn-1"),
                        },
                    },
                },
            ),
            Response(
                ResponseEvent {
                    ts: 0.0,
                    from: "Agent",
                    to: "Proxy(0)",
                    id: String("id:5"),
                    is_error: false,
                    error_domain: None,
                    payload: Object {
                        "stopReason": String("end_turn"),
                    },
                },
            ),
            Response(
                ResponseEvent {
                    ts: 0.0,
                    from: "Proxy(0)",
                    to: "Client",
                    id: String("id:4"),
                    is_error: false,
                    error_domain: None,
                    payload: Object {
                        "stopReason": String("end_turn"),
                    },
                },
            ),
        ]
    "#]]
    .assert_debug_eq(&events);

    test_result?;

    Ok(())
}
