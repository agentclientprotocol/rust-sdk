# The runner for `test-browser-wasm`. Cargo ignores it for other targets.
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER := "wasm-bindgen-test-runner"

# Build ordinary binaries needed by subprocess tests and check every example.
# One workspace invocation avoids separate per-package preparation builds.
prep-tests:
    cargo build --workspace --bins --examples --all-features --locked

# Prepare subprocess fixtures, then run all tests, including doctests.
test: prep-tests
    cargo test --workspace --all-features --locked
    cargo test -p agent-client-protocol --no-default-features --locked
    cargo test -p agent-client-protocol-rmcp --features rmcp_3 --locked

# Needs the `wasm32-unknown-unknown` Rust target, and `wasm-bindgen-test-runner`
# from the `wasm-bindgen-cli` version that matches `wasm-bindgen` in Cargo.lock.
#
# Run the tests for single-threaded `wasm32-unknown-unknown` in Node.js.
test-browser-wasm:
    cargo test -p agent-client-protocol --test browser_wasm --target wasm32-unknown-unknown --features wasm_js --locked
    cargo test -p agent-client-protocol-rmcp --test browser_wasm --target wasm32-unknown-unknown --features rmcp_3 --locked
