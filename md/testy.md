# Testy ACP Test Agent

`testy` is a deterministic ACP agent binary for exercising clients against ACP.
It is built from the `agent-client-protocol-test` crate and communicates over stdio like a normal
agent. Its v1 and draft v2 implementations are native rather than protocol conversions.

The default build enables `agent-client-protocol-test`'s `unstable` cargo feature, which forwards
to the SDK's `unstable` feature and builds the v1 agent:

```bash
cargo build -p agent-client-protocol-test --bin testy
```

Enable the separate draft v2 feature to build a dual-version binary:

```bash
cargo build -p agent-client-protocol-test --bin testy --features unstable_protocol_v2
```

That binary selects v1 or v2 from the client's `initialize` request. Everything that does not
request v2 goes to the v1 agent unchanged, so a v1 client sees the same agent as with the stable-only
build. `just prep-tests` already
builds Testy with all features, so the prebuilt test binary supports both versions.

Run the complete workspace suite with `just test`. Its `prep-tests` dependency builds
all ordinary workspace binaries and examples in one Cargo invocation, including
Testy, the conductor, `mcp-echo-server`, and `arrow_proxy`. The subsequent test run
builds and runs the test harnesses and doctests. CI uses the same recipe rather
than performing a separate all-target build first.

To build stable-only coverage:

```bash
cargo build -p agent-client-protocol-test --bin testy --no-default-features
```

The binary lands at `target/debug/testy`. Integration tests that need to spawn it should use
`agent_client_protocol_test::test_binaries::testy()` after prebuilding test binaries.

In-process tests use the library types, which follow the SDK's `v1`/`v2` module layout:

- `agent_client_protocol_test::testy::v1::Testy` is the protocol v1 agent.
- `agent_client_protocol_test::testy::v2::Testy` is the draft protocol v2 agent
  (`unstable_protocol_v2`).
- `agent_client_protocol_test::testy::protocol_router()` serves both versions on one transport, as
  the binary does (`unstable_protocol_v2`).
- `TestyCommand` and `TestyScenario` are shared by both agents.

## Prompt Commands

Prompt text can be either plain text or a JSON-serialized `TestyCommand`.

Plain-text commands:

- `help` returns the supported commands and scenarios.
- `echo <message>` streams `<message>` back.
- `wait_for_cancel` accepts the prompt and waits for `session/cancel`.
- `session_updates` emits every stable `session/update` variant.
- `content` emits prompt/content-focused updates, including every stable `ContentBlock` variant.
- `tool_calls` emits tool call create and update flows.
- `callbacks` sends every stable agent-to-client request.
- `elicitations` sends only elicitation requests.
- `cancel_status` reports whether `session/cancel` has been received.
- `full` runs all stable scenarios in deterministic order.

`callbacks` and `full` also run the elicitation coverage.

JSON command form:

```json
{"command":"run_scenario","scenario":"elicitations"}
```

## Coverage

### Protocol v1

Testy supports these v1 methods.

| Operation | Methods |
| --- | --- |
| Connect and authenticate | `initialize`, `authenticate`, `logout` |
| Preview or open a session | `session/options`, `session/new`, `session/load`, `session/resume` |
| Manage sessions | `session/list`, `session/close`, `session/delete` |
| Change settings | `session/set_mode`, `session/set_config_option` |
| Run a prompt | `session/prompt`, `session/cancel` |

Send `session/options` with an absolute `cwd` to preview Testy's modes and
`verbosity` setting. Use absolute paths in `additionalDirectories` too.
Include the original `cwd` and `sessionId` to preview a saved session.
A preview never opens a session or adds it to `session/list`.

To test initial settings, pass `InitialSessionConfigOption::new("verbosity", "brief")`
in `config_options` on a new, load or resume request. Testy accepts `brief`,
`normal` (the default) and `verbose`. It ignores unavailable choices and
rejects duplicate IDs with `-32602` (Invalid params).

Testy lists only active sessions. Closing a session keeps its settings.
Deleting it clears them. Both requests succeed for an unknown session.
Previewing a deleted or unknown session returns `-32002` (Resource not found).
For tests that need a specific ID, loading or resuming an unknown ID creates
a session with that ID.

The `full` scenario sends every stable agent-to-client callback request:
`session/request_permission`, `fs/write_text_file`, `fs/read_text_file`, `terminal/create`,
`terminal/output`, `terminal/wait_for_exit`, `terminal/kill`, and `terminal/release`.
It also emits the stable session update variants, including message chunks, tool calls, plans,
available commands, mode/config/session info, and usage.

Every path a scenario sends is rooted in the session's `cwd`: the `testy-write.txt` file that
`fs/write_text_file` writes and `fs/read_text_file` reads back, the working directory of each
`terminal/create`, the tool-call locations and diff (`testy-input.txt`, `testy-output.txt`), and
the `file:` URIs of the image, resource link, and embedded resource. A client that confines file
and terminal access to the session's directories can run the scenarios in a project directory,
and sessions rooted in different directories never share a file.

`elicitations`, `callbacks`, and `full` cover `elicitation/create` form mode,
URL mode, session scope, request scope, accept, decline, cancel, and `elicitation/complete`.
If the client does not advertise form elicitation, the scenario returns a deterministic
invalid-params prompt error before sending an elicitation request.
If the client advertises form elicitation but not URL elicitation, the URL part returns a
deterministic invalid-params prompt error.

### Draft protocol v2

With `unstable_protocol_v2`, the binary also handles the complete advertised v2 session baseline:
`initialize`, `session/new`, `session/list`, `session/resume`, `session/close`, `session/prompt`,
`session/cancel`, and `session/update`.

The v2 implementation follows the split prompt lifecycle:

1. `session/prompt` returns an acceptance response carrying the accepted user message's `messageId`.
2. Testy independently sends the accepted user message and a `running` state update.
3. Output arrives through message updates.
4. An `idle` state update with a stop reason completes the foreground work.

`wait_for_cancel` makes this separation deterministic for client tests: prompt acceptance returns
while work remains active, and `session/cancel` is confirmed by `idle` with the `cancelled` stop
reason. Testy also keeps simple message history and replays it before a `session/resume` response
when the client requests replay from the start. It ends that replay with a
`replay_complete` update, also when the history is empty, and sends none when
replay was not requested.

Before it responds to a successful resume, Testy sends the current session info
(`session_info_update` with the title) and the current state, with or without a
replay. The state is `running` if the session has foreground work, and that work
continues. Otherwise the state is `idle` without a stop reason. Both updates
describe the session as it is now. They are not part of the replay, and `idle`
does not report another completed turn.

Prompts may contain only the baseline `text` and `resource_link` content blocks; any other block
is rejected with `-32602` before the turn begins. An empty `prompt` array is likewise rejected with
`-32602` without inserting a user message. `session/list` returns every session in one page,
with the most recent activity first, and never issues `nextCursor`, so any `cursor` is rejected
with `-32602`. A session's activity is its creation or its latest inserted user message.

A prompt that arrives while the session has foreground work is held, not rejected. Held prompts
are inserted in received order once the current work ends, and their responses stay pending until
then. `session/cancel` and `session/close` answer prompts held before them with `-32800`. Testy
also honors `$/cancel_request` for a held prompt and answers it with `-32800`, which the protocol
leaves optional. A prompt received after `session/cancel` is not cancelled by it.

Testy supports `idempotencyKey` on `session/prompt`. It inserts at most one user message for a key
in a session and answers a retry with the original `messageId`, without starting the work again.
It does not compare a retry's prompt with the first one. A retry of a prompt that is still held is
not held a second time. Testy answers it when it answers the held prompt, with the same outcome. A
prompt that is rejected or dropped before insertion leaves its key unused. A key lasts as long as
the session's history, across `session/close` and `session/resume`. A malformed key fails the
request with `-32602`.

Testy does not advertise `session.systemPrompt`. A `session/new` or `session/resume` that carries
a `systemPrompt` is rejected with `-32602`, and the session is not created or resumed. Testy
advertises `capabilities.cancel` on nothing and does not implement `tool_call/cancel` or
`terminal/cancel`, so both get `-32601`.

A relative `cwd` in `session/new`, `session/resume`, or a `session/list` filter is rejected with
`-32602`. Testy does not advertise `additionalDirectories`, so it ignores that field and never
lists additional directories. `session/close` is idempotent: closing an unknown or already-closed
session succeeds.

The existing v1 scenarios do not map one-to-one onto v2. V2 scenario parity, client callbacks,
MCP, authentication, deletion, configuration, and other optional capabilities remain unadvertised
for now.
