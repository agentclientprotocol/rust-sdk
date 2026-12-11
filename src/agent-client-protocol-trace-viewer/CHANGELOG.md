# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [5.9.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v5.8.0...agent-client-protocol-trace-viewer-v5.9.0) - 2026-12-11

### Other

- release v5.9.0 ([#554](https://github.com/agentclientprotocol/rust-sdk/pull/554))

## [5.7.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v5.6.1...agent-client-protocol-trace-viewer-v5.7.0) - 2026-12-07

### Other

- update Cargo.lock dependencies

## [5.5.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v5.4.0...agent-client-protocol-trace-viewer-v5.5.0) - 2026-11-21

### Fixed

- *(trace-viewer)* display trace labels as plain text ([#514](https://github.com/agentclientprotocol/rust-sdk/pull/514))

### Other

- *(acp)* audit Clippy exceptions and enforce API documentation ([#517](https://github.com/agentclientprotocol/rust-sdk/pull/517))

## [5.1.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v5.0.0...agent-client-protocol-trace-viewer-v5.1.0) - 2026-11-09

### Other

- update Cargo.lock dependencies

## [5.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v3.6.0...agent-client-protocol-trace-viewer-v5.0.0) - 2026-11-02

### Fixed

- *(conductor)* [**breaking**] narrow the conductor API and fix multi-version chains ([#475](https://github.com/agentclientprotocol/rust-sdk/pull/475))
- remove redundant license-file metadata ([#448](https://github.com/agentclientprotocol/rust-sdk/pull/448))

## [3.4.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v3.3.0...agent-client-protocol-trace-viewer-v3.4.0) - 2026-10-16

### Other

- update Cargo.lock dependencies

## [3.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v2.2.0...agent-client-protocol-trace-viewer-v3.0.0) - 2026-10-06

### Other

- prepare v3 package metadata and release guidance ([#404](https://github.com/agentclientprotocol/rust-sdk/pull/404))
- slim dependency features and CI validation ([#399](https://github.com/agentclientprotocol/rust-sdk/pull/399))

### Changed

- Limit Axum to HTTP1/Tokio and tracing/tower-log observability. The viewer
  serializes responses directly and does not need JSON, form, or query
  extractors, matched paths, or original URI extraction.

## [2.2.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v2.1.0...agent-client-protocol-trace-viewer-v2.2.0) - 2026-09-18

### Other

- *(deps)* bump actions-rust-lang/setup-rust-toolchain from 1.17.0 to 2.0.0 ([#356](https://github.com/agentclientprotocol/rust-sdk/pull/356))

## [2.1.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v2.0.0...agent-client-protocol-trace-viewer-v2.1.0) - 2026-09-04

### Other

- update Cargo.lock dependencies

## [2.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v1.3.0...agent-client-protocol-trace-viewer-v2.0.0) - 2026-07-23

### Changed

- Align the version with the coordinated SDK 2.0 release. The trace viewer has no core SDK
  dependency, and its public API and request/response/notification trace JSON format are
  unchanged.

## [1.3.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v1.2.0...agent-client-protocol-trace-viewer-v1.3.0) - 2026-07-20

### Other

- update Cargo.lock dependencies

## [1.0.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v1.0.0...agent-client-protocol-trace-viewer-v1.0.1) - 2026-06-29

### Other

- release v1.0.0 ([#226](https://github.com/agentclientprotocol/rust-sdk/pull/226))

## [1.0.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v0.15.1...agent-client-protocol-trace-viewer-v1.0.0) - 2026-06-24

### Other

- release ([#216](https://github.com/agentclientprotocol/rust-sdk/pull/216))

## [0.15.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v0.14.0...agent-client-protocol-trace-viewer-v0.15.0) - 2026-06-18

### Added

- *(transports)* add HTTP/WebSocket transport support ([#162](https://github.com/agentclientprotocol/rust-sdk/pull/162))

## [0.14.0](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v0.13.1...agent-client-protocol-trace-viewer-v0.14.0) - 2026-06-05

### Other

- release v0.13.1 ([#189](https://github.com/agentclientprotocol/rust-sdk/pull/189))

## [0.13.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v0.11.2...agent-client-protocol-trace-viewer-v0.13.1) - 2026-06-01

### Other

- release ([#187](https://github.com/agentclientprotocol/rust-sdk/pull/187))

## [0.11.2](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v0.11.1...agent-client-protocol-trace-viewer-v0.11.2) - 2026-06-01

### Other

- update Cargo.lock dependencies

## [0.11.1](https://github.com/agentclientprotocol/rust-sdk/compare/agent-client-protocol-trace-viewer-v0.11.0...agent-client-protocol-trace-viewer-v0.11.1) - 2026-05-16

### Other

- Trim dependencies ([#149](https://github.com/agentclientprotocol/rust-sdk/pull/149))
- remove unreachable!() and improve error messages ([#139](https://github.com/agentclientprotocol/rust-sdk/pull/139))

## [0.11.0](https://github.com/agentclientprotocol/rust-sdk/releases/tag/agent-client-protocol-trace-viewer-v0.11.0) - 2026-04-20

### Added

- Migrate to new SDK design ([#117](https://github.com/agentclientprotocol/rust-sdk/pull/117))
- Bring in SACP crates again ([#102](https://github.com/agentclientprotocol/rust-sdk/pull/102))

### Other

- Cleanup docs still referencing sacp ([#129](https://github.com/agentclientprotocol/rust-sdk/pull/129))
- Add migration guide for next release ([#111](https://github.com/agentclientprotocol/rust-sdk/pull/111))
The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
