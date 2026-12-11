# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [5.9.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v5.8.0...agent-client-protocol-polyfill-v5.9.0) - 2026-12-11

### Other

- release v5.9.0 ([#554](https://github.com/agentclientprotocol/rust-sdk/pull/554))

## [5.8.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v5.7.0...agent-client-protocol-polyfill-v5.8.0) - 2026-12-10

### Added

- *(acp)* adopt schema 1.24.0 with stable session titles and ACP codes for MCP-over-ACP ([#553](https://github.com/agentclientprotocol/rust-sdk/pull/553))

## [5.6.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v5.5.1...agent-client-protocol-polyfill-v5.6.0) - 2026-11-24

### Added

- let MCP servers admit or reject a request by its session ([#526](https://github.com/agentclientprotocol/rust-sdk/pull/526))

## [5.5.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v5.4.0...agent-client-protocol-polyfill-v5.5.0) - 2026-11-21

### Fixed

- *(conductor)* preserve request-scoped elicitation IDs ([#512](https://github.com/agentclientprotocol/rust-sdk/pull/512))

## [5.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v3.6.0...agent-client-protocol-polyfill-v5.0.0) - 2026-11-02

### Added

- *(acp)* [**breaking**] adopt schema 1.15.0 and its proxy-chain types ([#480](https://github.com/agentclientprotocol/rust-sdk/pull/480))

### Fixed

- *(acp)* [**breaking**] tighten the root connection and builder surface for multi-version use ([#477](https://github.com/agentclientprotocol/rust-sdk/pull/477))
- *(conductor)* [**breaking**] narrow the conductor API and fix multi-version chains ([#475](https://github.com/agentclientprotocol/rust-sdk/pull/475))
- remove redundant license-file metadata ([#448](https://github.com/agentclientprotocol/rust-sdk/pull/448))

### Other

- *(acp)* [**breaking**] reach each protocol version's schema only through v1::schema / v2::schema ([#481](https://github.com/agentclientprotocol/rust-sdk/pull/481))
- prepare the 5.0 release (migration guide, stability policy, version pins) ([#479](https://github.com/agentclientprotocol/rust-sdk/pull/479))
- *(acp)* [**breaking**] v1 and v2 modules with versioned entry points ([#469](https://github.com/agentclientprotocol/rust-sdk/pull/469))

## [3.4.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v3.3.0...agent-client-protocol-polyfill-v3.4.0) - 2026-10-16

### Fixed

- *(deps)* upgrade hmac and sha2 together ([#422](https://github.com/agentclientprotocol/rust-sdk/pull/422))

## [3.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v2.2.0...agent-client-protocol-polyfill-v3.0.0) - 2026-10-06

### Added

- *(acp)* [**breaking**] adopt request-scoped MCP binding ([#388](https://github.com/agentclientprotocol/rust-sdk/pull/388))

### Fixed

- *(polyfill)* bound request-scoped HTTP resources ([#389](https://github.com/agentclientprotocol/rust-sdk/pull/389))
- *(acp)* [**breaking**] preserve connection lifetimes and graceful drain ([#385](https://github.com/agentclientprotocol/rust-sdk/pull/385))
- *(acp)* [**breaking**] preserve protocol-neutral raw JSON-RPC errors ([#384](https://github.com/agentclientprotocol/rust-sdk/pull/384))

### Other

- omit peer-controlled HTTP responses from test failure logs ([#405](https://github.com/agentclientprotocol/rust-sdk/pull/405))
- prepare v3 package metadata and release guidance ([#404](https://github.com/agentclientprotocol/rust-sdk/pull/404))
- slim dependency features and CI validation ([#399](https://github.com/agentclientprotocol/rust-sdk/pull/399))
- reconcile combined breaking release migrations ([#395](https://github.com/agentclientprotocol/rust-sdk/pull/395))

### Breaking changes

- Replace the native MCP HTTP bridge with MCP 2026-07-28-only request-scoped
  HTTP POSTs, fresh logical request IDs, per-request notifications, and
  cancellation when the HTTP response stream is dropped. Remove the connection
  handshake and legacy MCP session/initialization behavior. There is no fallback
  to older MCP revisions; downstream HTTP clients must support MCP 2026-07-28.
  See the [bridge guide](https://agentclientprotocol.github.io/rust-sdk/mcp-bridge.html).

### Changed

- Limit Axum to HTTP1/Tokio, JSON responses, and tracing/tower-log observability;
  remove unused extractors and the unused futures executor feature.
- Use one loopback listener per ACP connection with server-addressed URLs and
  server-specific HMAC bearer credentials in declaration headers. Validate
  authentication and Origin before reading request bodies.
- Re-export native tool schemas without transport-only `x-mcp-header`
  annotations, preserving argument properties, examples, and defaults.
- Bound HTTP admission to 64 outstanding response bodies, each operation's
  notification queue to 16 events and 256 KiB, and request/terminal payloads
  to 1 MiB. Hold admission through body consumption or drop, including error
  responses. Overflow reports a resource error and cancels only that operation.

### Fixed

- Preserve raw JSON-RPC error codes, omitted/null data, and error extension
  fields in the MCP HTTP bridge instead of interpreting them as ACP errors.
- Keep inner MCP outcomes separate from outer ACP binding failures, preserve
  external JSON-RPC IDs, and rewrite only the standard subscription metadata.

## [2.2.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v2.1.0...agent-client-protocol-polyfill-v2.2.0) - 2026-09-18

### Other

- *(deps)* bump actions-rust-lang/setup-rust-toolchain from 1.17.0 to 2.0.0 ([#356](https://github.com/agentclientprotocol/rust-sdk/pull/356))

## [2.1.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v2.0.0...agent-client-protocol-polyfill-v2.1.0) - 2026-09-04

### Added

- *(acp)* add proxy protocol router for v2 ([#324](https://github.com/agentclientprotocol/rust-sdk/pull/324))
- *(acp)* Add v2 proxy MCP attachment ([#314](https://github.com/agentclientprotocol/rust-sdk/pull/314))
- *(polyfill)* Support v2 MCP-over-ACP bridge ([#305](https://github.com/agentclientprotocol/rust-sdk/pull/305))

### Added

- Add an `unstable_protocol_v2` feature for using `McpOverAcpPolyfill` in a
  draft-v2 conductor chain. The polyfill selects the schema during proxy
  initialization, advertises the v2 ACP MCP capability when adapting an
  HTTP-capable agent, and handles v2 session setup and `mcp/*` messages without
  interpreting them as v1.

### Fixed

- Route v1 and v2 initialization through strict version-specific proxy
  builders instead of disabling the ACP version guard.
- Forward MCP request cancellation hop by hop instead of tunneling the
  loopback connection's `$/cancel_request` ID inside `mcp/message`.

## [2.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v1.3.0...agent-client-protocol-polyfill-v2.0.0) - 2026-07-23

### Breaking changes

- Upgrade to `agent-client-protocol` 2.x. Polyfill components and the core
  handlers/types they connect must be migrated together.
- Consume native `McpServer::Acp` declarations and route `mcp/connect`,
  `mcp/message`, and request/response `mcp/disconnect`. The bridge no longer recognizes
  `McpServer::Http` values with `acp:` URLs or the SDK-local underscore-prefixed method family.
  ([#281](https://github.com/agentclientprotocol/rust-sdk/pull/281))
- Remove the public `BridgeMode` enum and `McpOverAcpPolyfill::stdio`; the repository
  no longer ships the conductor helper subcommand that stdio mode required. The polyfill now has
  one supported configuration, selected with `McpOverAcpPolyfill::http()` or `Default`; otherwise
  use a separately managed MCP transport. ([#280](https://github.com/agentclientprotocol/rust-sdk/pull/280))

See the [core 2.0 migration guide](https://agentclientprotocol.github.io/rust-sdk/migration_v2.0.html)
for the shared transport and handler API changes.

### Changed

- Pass native MCP-over-ACP declarations through when the downstream agent supports them, translate
  them to localhost HTTP when the agent supports only HTTP MCP, and reject them when the agent
  supports neither transport. Apply the same behavior to new, load, resume, and feature-gated fork
  session setup; non-native declarations remain unchanged.
  ([#281](https://github.com/agentclientprotocol/rust-sdk/pull/281))

### Fixed

- Preserve JSON-RPC batch frames through the MCP-over-ACP HTTP bridge, answer
  malformed calls on their originating POST, and ignore malformed response-shaped input.
  ([#275](https://github.com/agentclientprotocol/rust-sdk/pull/275),
  [#280](https://github.com/agentclientprotocol/rust-sdk/pull/280))
- Process HTTP POSTs whose responses cannot be uniquely correlated by request ID
  sequentially—including overlapping IDs, `id: null`, and response-bearing batches without
  identifiable request IDs—and retain correlation state after a caller disconnects so late
  responses cannot reach the wrong POST.
  ([#280](https://github.com/agentclientprotocol/rust-sdk/pull/280))

## [1.0.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v1.0.0...agent-client-protocol-polyfill-v1.0.1) - 2026-06-29

### Other

- release v1.0.0 ([#226](https://github.com/agentclientprotocol/rust-sdk/pull/226))

## [1.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v0.15.1...agent-client-protocol-polyfill-v1.0.0) - 2026-06-24

### Other

- release ([#216](https://github.com/agentclientprotocol/rust-sdk/pull/216))

## [0.15.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v0.14.0...agent-client-protocol-polyfill-v0.15.0) - 2026-06-18

### Added

- *(deps)* update schema to 0.14.0 ([#211](https://github.com/agentclientprotocol/rust-sdk/pull/211))
- *(transports)* add HTTP/WebSocket transport support ([#162](https://github.com/agentclientprotocol/rust-sdk/pull/162))

### Other

- *(acp)* Replace jsonrpcmsg crate with shared schema types ([#205](https://github.com/agentclientprotocol/rust-sdk/pull/205))

## [0.14.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v0.13.1...agent-client-protocol-polyfill-v0.14.0) - 2026-06-05

### Other

- release v0.13.1 ([#189](https://github.com/agentclientprotocol/rust-sdk/pull/189))

## [0.13.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v0.12.2...agent-client-protocol-polyfill-v0.13.1) - 2026-06-01

### Other

- release ([#187](https://github.com/agentclientprotocol/rust-sdk/pull/187))

## [0.12.2](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v0.12.1...agent-client-protocol-polyfill-v0.12.2) - 2026-06-01

### Other

- updated the following local packages: agent-client-protocol

## [0.12.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-polyfill-v0.12.0...agent-client-protocol-polyfill-v0.12.1) - 2026-05-17

### Other

- updated the following local packages: agent-client-protocol

## [0.12.0](https://github.com/agentclientprotocol/rust-sdk/releases/tag/agent-client-protocol-polyfill-v0.12.0) - 2026-05-16

### Added

- extract mcp-over-acp proxy ([#146](https://github.com/agentclientprotocol/rust-sdk/pull/146))
