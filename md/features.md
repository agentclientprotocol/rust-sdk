# Cargo Features

Since the 3.0 release, the core `agent-client-protocol` crate enables **no
features by default**. Protocol serialization, connections, sessions, custom
MCP servers, and the `Channel`, `Lines`, and `ByteStreams`
adapters remain available without native I/O or JSON Schema generation.

```toml
[dependencies]
agent-client-protocol = "5"
```

You do not need `default-features = false` for a lean core dependency.

## Native transports

| Feature | Provides | Native dependencies |
| --- | --- | --- |
| `process` | `AcpAgent` and `AcpAgentConfig` for launching agents | `async-process`, `async-io`, `shell-words`, platform process support |
| `stdio` | `Stdio` for serving an agent or proxy over standard input/output | `blocking` |

These features are independent. `process` handles the child process's stdio
itself and does not enable `stdio`; `stdio` does not enable process spawning.
`LineDirection`, used by native debug callbacks, is exported with either.

For a client that launches an external agent:

```toml
[dependencies]
agent-client-protocol = { version = "5", features = ["process"] }
```

For an agent that uses `Stdio::new()`:

```toml
[dependencies]
agent-client-protocol = { version = "5", features = ["stdio"] }
```

The conductor explicitly enables both native features. Other libraries using
only generic transports need neither. The native dependencies and exports
remain excluded on WebAssembly, even when these features are enabled.

## JSON Schema generation and typed tools

Opt into `schemars` to generate JSON Schemas for protocol types and typed tools:

```toml
[dependencies]
agent-client-protocol = { version = "5", features = ["schemars"] }
```

This enables the SDK's direct dependency and the matching
`agent-client-protocol-schema` feature. Without it, protocol types still support
serialization and deserialization. Within `mcp_server`, these typed APIs require
`schemars`:

- `McpTool`
- `McpToolRegistry`, `RegisteredMcpTool`, and `UnknownToolError`
- `McpToolMetadata` and `McpToolSchema`
- The `tool_fn` and `tool_fn_mut` functions

`McpServer`, `McpServerConnect`, `McpConnectionTo`, and `McpConnectionContext`
remain available without it. MCP-over-ACP attachment still only requires its
protocol feature, not JSON Schema generation.

The `agent-client-protocol-rmcp` integration explicitly enables `schemars` for
its tool builders. HTTP and polyfill transports do not enable it themselves.
Cargo features are additive: another dependency that requests a feature can
enable it for the same core crate, even if your direct dependency omits it.

## Transport and tooling dependencies

Internal crates request only the core capabilities they use:

| Consumer | Core features requested |
| --- | --- |
| HTTP client/server | None; transport sides remain opt-in through `client` and `server` |
| MCP-over-ACP polyfill | `unstable_mcp_over_acp`, with independent draft-v2 and session-fork passthrough features |
| rmcp integration | `schemars`; one feature per rmcp major version (`rmcp_3`), and an `unstable_mcp_over_acp` passthrough feature. The core crate is only a dependency with an rmcp version feature, so the passthrough does nothing on its own. It has no draft-v2 feature: enable `unstable_protocol_v2` on `agent-client-protocol` itself |
| Conductor | `process`, `stdio`, and `unstable_mcp_over_acp` for launching components, serving stdio, and classifying MCP traces |
| YOPO | `process` for launching the agent |
| Test utilities | `process` and `stdio` for fixture binaries and launch helpers |

Conductor integration tests and cookbook recipes explicitly enable the rmcp
integration's `rmcp_3` feature, and its `unstable_mcp_over_acp` feature when
attaching native servers.
Conductor tests request `schemars` separately from production dependencies, and
enable draft-v2 polyfill support only with the conductor's `unstable_protocol_v2`
feature. Internal consumers disable test-utility defaults rather than enabling
the core's entire `unstable` aggregate incidentally.

The Axum consumers share HTTP1/Tokio serving and tracing/tower-log observability,
but do not enable its default extractor features. The HTTP server opts into
WebSockets, the polyfill opts into JSON responses, and HTTP tests opt into JSON
extraction. The trace viewer serializes its responses directly and requires
neither. Axum macros are not needed. Tracing subscribers retain environment
filtering and text output without JSON log formatting.

The core SDK enables the futures executor only for tests and doctests. The
conductor's Tokio/futures compatibility adapter is test-only, and the test
utilities need it only for the `arrow_proxy` example. The rmcp integration keeps
compatibility adapters and cancellation tokens in production; rmcp itself still
enables the futures executor transitively.

## Draft protocol features

Unstable protocol features are independent of the native and schema features.
For example, to use draft v2 and MCP-over-ACP without JSON Schema generation:

```toml
[dependencies]
agent-client-protocol = { version = "5", features = ["unstable_protocol_v2", "unstable_mcp_over_acp"] }
```

The `unstable` aggregate does not select draft v2; enable `unstable_protocol_v2`
explicitly when using that version.

Session notices and context compaction are stable in schema 1.11 and available
without feature flags in v1. Draft v2 only needs `unstable_protocol_v2` for these
surfaces. The former `unstable_session_notices` and `unstable_session_compaction`
SDK features have been removed. Applications still negotiate support through
the corresponding protocol capabilities.

Subagent sessions are stable in schema 1.20 and available without feature
flags in v1: the `subagents` client capability, `subagent_update`,
`session_message`, `session_message_chunk`, and `session` tool call content.
The former `unstable_subagents` SDK feature has been removed. v2 has included
subagents since schema 1.18 with only `unstable_protocol_v2`, where they need
no client capability. The existing `session/update` notification route carries
subagent updates in both versions. This is schema support, not a subagent
scheduler or an implementation of application-level ownership and lifecycle
policy.

Plan operations are stable in schema 1.20 too: `plan_update` with `items` and
`markdown` plans, and `plan_removed`. The former `unstable_plan_operations` SDK
feature has been removed. A v1 agent sends them only to a client that
advertises the `plan` capability. v2 needs no capability.

Authentication status is stable in schema 1.23 and available without feature
flags in v1: `auth/status`, the `auth/status_update` notification, and the
agent's `auth.status` capability. The `speed` config option category
(`SessionConfigOptionCategory::Speed`) is stable in the same release. Draft v2
only needs `unstable_protocol_v2` for both. The former `unstable_auth_status`
and `unstable_speed_config_category` SDK features have been removed. A client
calls `auth/status` only when the agent advertises `auth.status`.

Session titles are stable in schema 1.24 and available without feature flags
in v1: `session/set_title` and the agent's `sessionCapabilities.title`
capability (`session.title` in v2). Draft v2 only needs `unstable_protocol_v2`.
The former `unstable_session_set_title` SDK feature has been removed. A client
calls `session/set_title` only when the agent advertises the capability.

Client-provided system prompts are stable in schema 1.16 and available without
feature flags in v1. Draft v2 only needs `unstable_protocol_v2`. The former
`unstable_session_system_prompt` SDK feature has been removed. `SystemPrompt`
and the session system-prompt capability types are always available. Send it
on the complete lifecycle request through `build_session_from`,
`load_session_from` (v1), or `resume_session_from`. `systemPrompt` on
`session/fork` still requires `unstable_session_fork`. Only send `systemPrompt`
when the agent advertises it, and only use `override` when `mode.override` is
advertised. See
[Client-provided system prompts](./protocol.md#client-provided-system-prompts).

Schema 1.15 adds `unstable_auth_status` (`auth/status` and the
`auth/status_update` notification, stable since schema 1.23),
`unstable_session_archive` (`session/archive` and `session/unarchive`),
`unstable_session_status` (`session/status`) and `unstable_session_set_title`
(`session/set_title`, stable since schema 1.24). Each is also included in
`unstable`, and the v1 and v2 dispatch enums parse the methods into their typed
variants when the feature is enabled. Draft v2 also gains `tool_call/cancel`
and `terminal/cancel` with `unstable_protocol_v2`.

Schema 1.17 introduced `session/options` and initial `configOptions` on
`session/new`, `session/load` (v1) and `session/resume`. These became
[stable in schema 1.26](./protocol-v2.md#previewing-and-setting-options).

Schema 1.17 also adds the `session` tool call content variant
(`ToolCallContent::Session`), which needed `unstable_subagents` in v1 until
schema 1.20, and `description` on `AuthAccount`, which needed
`unstable_auth_status` until schema 1.23.

Schema 1.18 adds three features, each also included in `unstable`:

- `unstable_prompt_suggestions` exposes the `prompt_suggestions_update` session
  update and the client's `session.promptSuggestions` capability in v1 and
  draft v2. Agents only send the update to a client that advertises the
  capability. A client must not send a suggestion as a prompt without an
  explicit user action.
- `unstable_agent_skills` exposes Agent Skills in draft v2:
  `AvailableCommand::Skill`, the `skill` content block (`ContentBlock::Skill`),
  the agent's `session.prompt.skill` capability, and the client's
  `session.commands.skill` capability. It adds nothing to v1.
- `unstable_speed_config_category` added `SessionConfigOptionCategory::Speed`
  (`speed`). It is stable since schema 1.23, and the feature is removed.

Schema 1.18 also added `configOptions` to `session/fork`. Since schema 1.26,
this requires only `unstable_session_fork` in the selected protocol version.
In v2, use `fork_session_from` to pass the request.

Schema 1.18 removed the `file` plan type, `PlanFile` and
`PlanUpdateContent::file`. Name the file that holds a markdown
plan with `PlanMarkdown::path` instead. See
[Schema 1.18](./protocol-v2.md#schema-118) for the draft v2 changes.

Schema 1.19 adds `unstable_session_cursors`, which is also included in
`unstable`. It exposes the `cursor_update` session update and its `CursorId`,
`CursorAnchor`, and `CursorCapabilities` types in v1 and draft v2, and the v1
client capability `session.cursors`. With `unstable_session_fork` as well, it
adds `cursorId` on `session/fork`, which forks a session at a cursor that
advertises `capabilities.fork`. A malformed `cursorId` fails the request with
`-32602`. A proxy that parses `session/fork` into the typed request and sends
it on must enable `unstable_session_cursors` too. Without it the typed request
drops `cursorId`, and the agent chooses where to fork.

Schema 1.19 also adds `idempotencyKey` on draft v2 `session/prompt`.
`unstable_protocol_v2` enables the schema's `uuid` feature, so
`v2::schema::IdempotencyKey::generate` is available without another
dependency. The SDK already depends on `uuid` for request IDs. See
[Schema 1.19](./protocol-v2.md#schema-119) for the other draft v2 changes.

Schema 1.20 adds no feature and removes two: `unstable_plan_operations` and
`unstable_subagents`, whose surfaces are stable. Drop both from your
`Cargo.toml`. ACP v2 is in Preview from this release and stays behind
`unstable_protocol_v2`. Several v2 types change with it, and the schema's maps
are now `IndexMap`s. See [Schema 1.20](./protocol-v2.md#schema-120).

Schema 1.21 adds no feature. The SDK re-exports the map type as
`agent_client_protocol::schema::IndexMap`, so building unknown variants,
elicitation forms, or provider headers by name needs no `indexmap` dependency
of your own. See [Schema 1.21](./protocol-v2.md#schema-121).

Schema 1.22 adds no feature. Under `unstable_mcp_over_acp`, an `mcp/message`
request can name the session and tool call it was sent for. An MCP service
reads them from its request context, and a server's admission check can reject
a request for its session before it runs. See
[Schema 1.22](./protocol-v2.md#schema-122).

Schema 1.23 adds `unstable_quota`, which is also included in `unstable`. It
exposes `quota/status`, the `quota/status_update` notification, the agent's
`quota` capability, and the quota snapshot types in v1 and draft v2. It also
names `-32003` (Quota exceeded): `ErrorCode::QUOTA_EXCEEDED` and
`Error::quota_exceeded()`, whose data is the schema's `QuotaExceededErrorData`.
A client calls `quota/status` only when the agent advertises `quota`, and each
`quota/status_update` replaces the snapshot it holds. Schema 1.23 also removes
`unstable_auth_status` and `unstable_speed_config_category`, whose surfaces are
stable. Drop both from your `Cargo.toml`. See
[Schema 1.23](./protocol-v2.md#schema-123).

Schema 1.24 adds no feature. It removes `unstable_session_set_title`, because
session titles are stable. Drop the feature from your `Cargo.toml`. Under
`unstable_mcp_over_acp`, an `mcp/message` request that fails now carries an
ACP error code in place of `-33000`, `-33001`, or `-33002`, and the
`mcp_server::MCP_*` constants for those codes are removed. One of the ACP
codes is new: `-32004` (Overloaded), which is `ErrorCode::OVERLOADED` and
`Error::overloaded()`. In draft v2, `used` and `size` on `usage_update` are
patch fields, and `UsageUpdate::new` takes no arguments. See
[Schema 1.24](./protocol-v2.md#schema-124).

Schema 1.25 introduced session rewind. Under `unstable_quota`, a quota pool
can carry a `url`. See [Schema 1.25](./protocol-v2.md#schema-125).

When upgrading to schema 1.26, update the features you enable for
`agent-client-protocol` in `Cargo.toml`.

| Feature | What to change |
| --- | --- |
| [Session options](./protocol-v2.md#previewing-and-setting-options) | Remove `unstable_session_options`. Both versions support previews and initial values when the Agent advertises the capability. |
| [Token counts](./protocol-v2.md#token-counts) | Replace `unstable_end_turn_token_usage` with `unstable_token_usage`. Read counts from session updates. |
| [Session rewind](./protocol-v2.md#session-rewind) | Enable `unstable_protocol_v2` and `unstable_session_rewind`. Rewind is now available only in v2. |

`unstable` includes token usage and rewind. Enable `unstable_protocol_v2`
separately for v2. The rewind feature enables `unstable_session_cursors`.
For cursor-based forks alone, enable `unstable_session_cursors` and
`unstable_session_fork`.

The schema's `unstable_proxy_chains` feature is not an SDK feature: the SDK
always enables it, because the `Proxy` and `Conductor` roles and the conductor
crate use its `proxy/initialize` and `proxy/successor` types.

## WebAssembly and the rmcp integration

The core library compiles for `wasm32-wasip1` and `wasm32-wasip2` with default
features. No WASI feature or default-feature opt-out is required. For
JavaScript-hosted `wasm32-unknown-unknown`, enable `wasm_js`; it selects Web
Crypto through `wasm-bindgen` for UUID randomness. The target does not imply a
JavaScript host, so this feature remains opt-in.

The rmcp integration library, with its `rmcp_3` feature, also compiles for both
WASI targets, including native MCP-over-ACP attachment support. Its production dependencies use Tokio's
single-thread-capable runtime and async I/O utilities, not Tokio stdio or the
multithreaded runtime. Native examples and tests enable those conveniences
separately. An application using rmcp macros or stdio transports opts into the
corresponding features on its own `rmcp` dependency.

The rmcp integration library also compiles for `wasm32-unknown-unknown`. Without
threads, its tools do not have to be `Send` on that target. Two requirements of
rmcp limit what works there:

- rmcp needs a Tokio runtime, so a server cannot run on the event loop of a
  browser.
- rmcp needs a clock to handle requests to a server that is attached to an ACP
  session. The target has no clock, so the first request to such a server panics.

Neither library provides a WASI executor or host I/O adapter. Supply a compatible
runtime and transport; see [Transport Architecture](./transport-architecture.md).
This portability does not extend to the native HTTP server, polyfill, or
conductor crates.

## Migrating from 2.x defaults

A dependency that previously relied on native transports and typed tools:

```toml
# Before
agent-client-protocol = "2.2"

# After: select only the capabilities your application actually uses.
agent-client-protocol = { version = "5", features = ["process", "stdio", "schemars"] }
```

A protocol-only application can instead use `agent-client-protocol = "5"`.
Applications that already disabled defaults must still enable `process` or
`stdio` if they use those adapters: native I/O used to be unconditional on
native targets, independently of defaults.

Core examples declare their required features explicitly. For the v2 example
pair, build with `--features process,stdio,unstable_protocol_v2`. The v1
`simple_agent` requires `stdio`, while `yolo_one_shot_client` requires `process`.
