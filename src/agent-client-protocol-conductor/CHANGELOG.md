# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [5.11.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.10.0...agent-client-protocol-conductor-v5.11.0) - 2026-12-31

### Other

- update Cargo.lock dependencies

## [5.10.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.9.0...agent-client-protocol-conductor-v5.10.0) - 2026-12-22

### Added

- *(acp)* adopt schema 1.26.0 with stable session options ([#561](https://github.com/agentclientprotocol/rust-sdk/pull/561))

## [5.9.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.8.0...agent-client-protocol-conductor-v5.9.0) - 2026-12-11

### Other

- update Cargo.lock dependencies

## [5.8.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.7.0...agent-client-protocol-conductor-v5.8.0) - 2026-12-10

### Added

- *(acp)* adopt schema 1.24.0 with stable session titles and ACP codes for MCP-over-ACP ([#553](https://github.com/agentclientprotocol/rust-sdk/pull/553))

## [5.7.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.6.1...agent-client-protocol-conductor-v5.7.0) - 2026-12-07

### Fixed

- *(acp)* let proxy routers follow a v1 successor down to v1 ([#542](https://github.com/agentclientprotocol/rust-sdk/pull/542))
- *(acp)* stop echoing undecodable JSON in error data ([#536](https://github.com/agentclientprotocol/rust-sdk/pull/536))

## [5.6.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.5.1...agent-client-protocol-conductor-v5.6.0) - 2026-11-24

### Added

- let MCP servers admit or reject a request by its session ([#526](https://github.com/agentclientprotocol/rust-sdk/pull/526))

## [5.5.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.5.0...agent-client-protocol-conductor-v5.5.1) - 2026-11-21

### Other

- update Cargo.lock dependencies

## [5.5.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.4.0...agent-client-protocol-conductor-v5.5.0) - 2026-11-21

### Added

- *(acp)* adopt schema 1.20.0 with stable plan operations and subagent sessions ([#513](https://github.com/agentclientprotocol/rust-sdk/pull/513))

### Fixed

- *(conductor)* preserve request-scoped elicitation IDs ([#512](https://github.com/agentclientprotocol/rust-sdk/pull/512))

### Other

- *(acp)* audit Clippy exceptions and enforce API documentation ([#517](https://github.com/agentclientprotocol/rust-sdk/pull/517))

## [5.4.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.3.0...agent-client-protocol-conductor-v5.4.0) - 2026-11-18

### Other

- update Cargo.lock dependencies

## [5.3.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.2.0...agent-client-protocol-conductor-v5.3.0) - 2026-11-14

### Added

- *(acp)* adopt schema 1.18.0 with skills, prompt suggestions and speed category ([#499](https://github.com/agentclientprotocol/rust-sdk/pull/499))

## [5.2.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.1.0...agent-client-protocol-conductor-v5.2.0) - 2026-11-10

### Other

- update Cargo.lock dependencies

## [5.1.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v5.0.0...agent-client-protocol-conductor-v5.1.0) - 2026-11-09

### Other

- update Cargo.lock dependencies

## [5.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v3.6.0...agent-client-protocol-conductor-v5.0.0) - 2026-11-02

### Added

- *(acp)* [**breaking**] adopt schema 1.15.0 and its proxy-chain types ([#480](https://github.com/agentclientprotocol/rust-sdk/pull/480))
- *(acp)* [**breaking**] v1 connection type, SessionSetup, and the v5 migration guide ([#472](https://github.com/agentclientprotocol/rust-sdk/pull/472))
- *(acp)* [**breaking**] version-neutral Builder::new and v1::schema / v2::schema ([#470](https://github.com/agentclientprotocol/rust-sdk/pull/470))
- *(rmcp)* [**breaking**] move the rmcp integration behind a versioned rmcp_3 feature ([#471](https://github.com/agentclientprotocol/rust-sdk/pull/471))
- *(acp)* [**breaking**] type request handle IDs by protocol version ([#467](https://github.com/agentclientprotocol/rust-sdk/pull/467))
- *(acp)* [**breaking**] version-neutral raw JSON-RPC request IDs ([#466](https://github.com/agentclientprotocol/rust-sdk/pull/466))
- *(acp)* [**breaking**] version-neutral SDK Error with conversions to v1 and v2 schema errors ([#465](https://github.com/agentclientprotocol/rust-sdk/pull/465))
- *(acp)* negotiate proxy/initialize versions like initialize ([#464](https://github.com/agentclientprotocol/rust-sdk/pull/464))
- *(acp)* [**breaking**] rename proxy methods to proxy/initialize and proxy/successor ([#460](https://github.com/agentclientprotocol/rust-sdk/pull/460))
- *(acp)* [**breaking**] keep v1 independent of unstable_protocol_v2; version-agnostic conductor and proxies ([#459](https://github.com/agentclientprotocol/rust-sdk/pull/459))
- *(acp)* [**breaking**] remove JSON-RPC batch support ([#454](https://github.com/agentclientprotocol/rust-sdk/pull/454))

### Fixed

- conform the conductor and proxies to the proxy-chains RFD cleanup ([#2743](https://github.com/agentclientprotocol/rust-sdk/pull/2743)) and default v2 entity cancel to -32602 ([#482](https://github.com/agentclientprotocol/rust-sdk/pull/482))
- *(conductor)* [**breaking**] narrow the conductor API and fix multi-version chains ([#475](https://github.com/agentclientprotocol/rust-sdk/pull/475))
- [**breaking**] narrow transport and MCP APIs and fix rmcp integration issues ([#476](https://github.com/agentclientprotocol/rust-sdk/pull/476))
- *(acp)* [**breaking**] version-neutral wire envelopes and extensible proxy types ([#478](https://github.com/agentclientprotocol/rust-sdk/pull/478))
- *(acp)* [**breaking**] v1 session stream reports prompt errors and full responses ([#474](https://github.com/agentclientprotocol/rust-sdk/pull/474))
- *(acp)* reject proxy MCP server names that collide with the client's ([#456](https://github.com/agentclientprotocol/rust-sdk/pull/456))
- remove redundant license-file metadata ([#448](https://github.com/agentclientprotocol/rust-sdk/pull/448))

### Other

- *(acp)* [**breaking**] reach each protocol version's schema only through v1::schema / v2::schema ([#481](https://github.com/agentclientprotocol/rust-sdk/pull/481))
- prepare the 5.0 release (migration guide, stability policy, version pins) ([#479](https://github.com/agentclientprotocol/rust-sdk/pull/479))
- *(acp)* [**breaking**] v1 and v2 modules with versioned entry points ([#469](https://github.com/agentclientprotocol/rust-sdk/pull/469))

## [3.6.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v3.5.0...agent-client-protocol-conductor-v3.6.0) - 2026-10-28

### Fixed

- stop logging MCP env and header values ([#445](https://github.com/agentclientprotocol/rust-sdk/pull/445))

## [3.4.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v3.3.0...agent-client-protocol-conductor-v3.4.0) - 2026-10-16

### Fixed

- *(acp)* align protocol version negotiation ([#424](https://github.com/agentclientprotocol/rust-sdk/pull/424))

## [3.3.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v3.2.0...agent-client-protocol-conductor-v3.3.0) - 2026-10-09

### Other

- update Cargo.lock dependencies

## [3.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v2.2.0...agent-client-protocol-conductor-v3.0.0) - 2026-10-06

### Added

- *(acp)* [**breaking**] make native transports and schema support opt-in ([#397](https://github.com/agentclientprotocol/rust-sdk/pull/397))
- *(acp)* [**breaking**] adopt request-scoped MCP binding ([#388](https://github.com/agentclientprotocol/rust-sdk/pull/388))
- *(deps)* bump the minor group with 14 updates ([#381](https://github.com/agentclientprotocol/rust-sdk/pull/381))
- *(rmcp)* [**breaking**] upgrade integration to rmcp 3.4

### Fixed

- avoid sensitive transport logs and redact trace URL credentials ([#401](https://github.com/agentclientprotocol/rust-sdk/pull/401))
- *(polyfill)* bound request-scoped HTTP resources ([#389](https://github.com/agentclientprotocol/rust-sdk/pull/389))
- *(acp)* [**breaking**] preserve connection lifetimes and graceful drain ([#385](https://github.com/agentclientprotocol/rust-sdk/pull/385))
- *(acp)* [**breaking**] preserve protocol-neutral raw JSON-RPC errors ([#384](https://github.com/agentclientprotocol/rust-sdk/pull/384))

### Other

- omit peer-controlled HTTP responses from test failure logs ([#405](https://github.com/agentclientprotocol/rust-sdk/pull/405))
- prepare v3 package metadata and release guidance ([#404](https://github.com/agentclientprotocol/rust-sdk/pull/404))
- slim dependency features and CI validation ([#399](https://github.com/agentclientprotocol/rust-sdk/pull/399))

### Changed

- Keep the Tokio/futures compatibility adapter in dev dependencies and omit
  unused futures executor and JSON logging features from production dependencies.
- Request JSON Schema generation and rmcp's native MCP-over-ACP attachment
  support explicitly for integration tests. Enable the polyfill's draft-v2
  support only with `unstable_protocol_v2`; test utilities no longer implicitly
  enable unrelated unstable protocol features.

### Fixed

- Redact HTTP URL userinfo and recognized credential query values in trace
  copies, including encoded keys and repeated parameters. Preserve explicit
  message recordings and original transport messages.
- Trace inner MCP errors separately from outer ACP binding failures and redact
  HTTP declaration credentials without modifying transport messages.
- Retain raw JSON-RPC error codes, omitted/null data, and error extension
  fields in traced response payloads. Trace method and parameter normalization
  is unchanged.

## [2.2.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v2.1.0...agent-client-protocol-conductor-v2.2.0) - 2026-09-18

### Other

- *(deps)* bump actions-rust-lang/setup-rust-toolchain from 1.17.0 to 2.0.0 ([#356](https://github.com/agentclientprotocol/rust-sdk/pull/356))

## [2.1.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v2.0.0...agent-client-protocol-conductor-v2.1.0) - 2026-09-04

### Added

- *(unstable-v2)* Add runnable v2 quickstart examples ([#330](https://github.com/agentclientprotocol/rust-sdk/pull/330))
- *(unstable-v2)* add v2 resume session builder ([#329](https://github.com/agentclientprotocol/rust-sdk/pull/329))
- *(acp)* add proxy protocol router for v2 ([#324](https://github.com/agentclientprotocol/rust-sdk/pull/324))
- *(acp)* Add v2 proxy MCP attachment ([#314](https://github.com/agentclientprotocol/rust-sdk/pull/314))
- *(polyfill)* Support v2 MCP-over-ACP bridge ([#305](https://github.com/agentclientprotocol/rust-sdk/pull/305))
- *(conductor)* add v2 proxy initialization ([#302](https://github.com/agentclientprotocol/rust-sdk/pull/302))

### Added

- Add opt-in protocol-v2 initialization for agent and nested proxy chains
  through `unstable_protocol_v2`, including version-aware custom instantiator
  methods, raw v2 session creation routing, and the conductor binary.

## [2.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v1.3.0...agent-client-protocol-conductor-v2.0.0) - 2026-07-23

### Breaking changes

- Upgrade to `agent-client-protocol` 2.x. Conductor components and the core
  handlers/types they expose must be migrated together.
- Rename the public `ConductorResponder` background task to `ConductorRunner`, matching the core
  runner API it implements. ([#277](https://github.com/agentclientprotocol/rust-sdk/pull/277))

See the [core 2.0 migration guide](https://agentclientprotocol.github.io/rust-sdk/migration_v2.0.html)
for the shared API changes.

### Changed

- Enable the core SDK's draft native MCP-over-ACP support so traces classify `mcp/message`.
  HTTP translation remains an explicit `agent-client-protocol-polyfill` proxy.
  ([#281](https://github.com/agentclientprotocol/rust-sdk/pull/281))

### Fixed

- Preserve JSON-RPC batch framing when conductor tracing is enabled.
  ([#275](https://github.com/agentclientprotocol/rust-sdk/pull/275))

### Documentation

- Update examples for the current conductor and RMCP APIs, removing references to the retired MCP
  bridge CLI mode and `serve()` API. ([#287](https://github.com/agentclientprotocol/rust-sdk/pull/287))

## [1.3.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v1.2.0...agent-client-protocol-conductor-v1.3.0) - 2026-07-20

### Other

- *(deps)* bump the minor group with 14 updates ([#258](https://github.com/agentclientprotocol/rust-sdk/pull/258))

## [1.2.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v1.1.0...agent-client-protocol-conductor-v1.2.0) - 2026-07-07

### Added

- *(deps)* bump rmcp from 1.8.0 to 2.1.0 ([#239](https://github.com/agentclientprotocol/rust-sdk/pull/239))

## [1.1.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v1.0.1...agent-client-protocol-conductor-v1.1.0) - 2026-07-06

### Added

- *(acp)* Make request cancellation stable ([#242](https://github.com/agentclientprotocol/rust-sdk/pull/242))

## [1.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.15.1...agent-client-protocol-conductor-v1.0.0) - 2026-06-24

### Added

- *(test)* Expand scenarios testy can support ([#221](https://github.com/agentclientprotocol/rust-sdk/pull/221))

## [0.15.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.14.0...agent-client-protocol-conductor-v0.15.0) - 2026-06-18

### Added

- *(deps)* update schema to 0.14.0 ([#211](https://github.com/agentclientprotocol/rust-sdk/pull/211))
- *(acp)* Update schema crate to 0.13.8 ([#210](https://github.com/agentclientprotocol/rust-sdk/pull/210))
- *(transports)* add HTTP/WebSocket transport support ([#162](https://github.com/agentclientprotocol/rust-sdk/pull/162))
- *(acp)* add unstable request cancellation support ([#179](https://github.com/agentclientprotocol/rust-sdk/pull/179))

### Other

- *(acp)* Replace jsonrpcmsg crate with shared schema types ([#205](https://github.com/agentclientprotocol/rust-sdk/pull/205))
- *(acp)* Remove unused module files ([#204](https://github.com/agentclientprotocol/rust-sdk/pull/204))
- *(deps)* Preserve serde_json object order ([#202](https://github.com/agentclientprotocol/rust-sdk/pull/202))

## [0.14.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.13.1...agent-client-protocol-conductor-v0.14.0) - 2026-06-05

### Fixed

- *(acp)* Serialize proxy metadata as _meta ([#198](https://github.com/agentclientprotocol/rust-sdk/pull/198))

### Other

- Add features to docs.rs ([#190](https://github.com/agentclientprotocol/rust-sdk/pull/190))

## [0.13.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.12.2...agent-client-protocol-conductor-v0.13.1) - 2026-06-01

### Other

- update Cargo.lock dependencies

## [0.12.2](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.12.1...agent-client-protocol-conductor-v0.12.2) - 2026-06-01

### Added

- *(acp)* Extract all rmcp logic to the rmcp crate ([#180](https://github.com/agentclientprotocol/rust-sdk/pull/180))

## [0.12.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.12.0...agent-client-protocol-conductor-v0.12.1) - 2026-05-17

### Fixed

- *(polyfill)* bump version to 0.12.0 ([#168](https://github.com/agentclientprotocol/rust-sdk/pull/168))

## [0.12.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.11.1...agent-client-protocol-conductor-v0.12.0) - 2026-05-16

### Added

- extract mcp-over-acp proxy ([#146](https://github.com/agentclientprotocol/rust-sdk/pull/146))
- remove direct dependency on tokio  ([#145](https://github.com/agentclientprotocol/rust-sdk/pull/145))

### Other

- *(deps)* update Rust dependencies ([#166](https://github.com/agentclientprotocol/rust-sdk/pull/166))
- *(deps)* bump the minor group with 7 updates ([#152](https://github.com/agentclientprotocol/rust-sdk/pull/152))
- Trim dependencies ([#149](https://github.com/agentclientprotocol/rust-sdk/pull/149))
- remove unreachable!() and improve error messages ([#139](https://github.com/agentclientprotocol/rust-sdk/pull/139))

### Breaking Changes

- **Removed `McpBridgeMode`** and the `mcp_bridge_mode` parameter from `ConductorImpl::new`, `new_agent`, and `new_proxy`. MCP-over-ACP bridging is no longer built into the conductor. Use `agent-client-protocol-polyfill::mcp_over_acp::McpOverAcpPolyfill` as a proxy in the chain instead.
- **Removed `conductor mcp $port` CLI subcommand.** The stdio↔TCP bridge subprocess is no longer needed.

## [0.11.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-conductor-v0.11.0...agent-client-protocol-conductor-v0.11.1) - 2026-04-21

### Other

- updated the following local packages: agent-client-protocol, agent-client-protocol-tokio, agent-client-protocol-tokio

## [0.11.0](https://github.com/agentclientprotocol/rust-sdk/releases/tag/agent-client-protocol-conductor-v0.11.0) - 2026-04-20

### Added

- *(schema)* Update schema to 0.12.0 ([#119](https://github.com/agentclientprotocol/rust-sdk/pull/119))
- Migrate to new SDK design ([#117](https://github.com/agentclientprotocol/rust-sdk/pull/117))
- Bring in SACP crates again ([#102](https://github.com/agentclientprotocol/rust-sdk/pull/102))

### Fixed

- Remove redundant Box::pin calls from async code ([#106](https://github.com/agentclientprotocol/rust-sdk/pull/106))

### Other

- Cleanup docs still referencing sacp ([#129](https://github.com/agentclientprotocol/rust-sdk/pull/129))
- Add migration guide for next release ([#111](https://github.com/agentclientprotocol/rust-sdk/pull/111))
The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
