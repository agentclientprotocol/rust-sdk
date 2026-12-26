# HTTP / WebSocket Transport

`agent-client-protocol-http` exposes ACP agents over one `/acp` endpoint.

- `POST /acp` with `initialize` and no `Acp-Connection-Id` opens a connection.
  The server returns its ID in that header on success. If the Agent rejects
  the request, the server returns the error and closes the connection.
  An invalid [v2 request ID](./protocol-v2.md#request-ids) produces `-32600`
  (Invalid request) with `id: null`.
- Later `POST /acp` requests carry that `Acp-Connection-Id`, and so does a repeated `initialize`. Session-scoped requests also carry `Acp-Session-Id` or `params.sessionId`.
- `GET /acp` with `Accept: text/event-stream` streams agent messages over SSE. Use a connection-level stream for connection-scoped messages and per-session streams for session-scoped messages.
- `GET /acp` with a WebSocket upgrade carries JSON-RPC text messages in both directions.
- `DELETE /acp` tears down the connection.

`POST /acp` request bodies are limited to 16 MiB. [Incoming WebSocket size
limits](#incoming-websocket-size-limits) are configured separately.

## Diagnostic Privacy

Ordinary transport diagnostics use byte lengths, fixed message kinds, stream
scope, and fixed failure labels rather than message bodies. They do not format
raw methods, request/session IDs, WebSocket close reasons, or transport error
text, which can contain prompts, file/image content, or credential-bearing URLs.
This does not change messages or errors delivered through the protocol.

Opt-in [conductor recordings](./trace-viewer.md#recording-privacy) are different:
they intentionally retain protocol payloads and must be treated as sensitive.
This policy covers diagnostics emitted by the HTTP transport crate, not logs
from applications or underlying libraries.

## JSON-RPC Batches

JSON-RPC batches are not supported. ACP protocol v2 removed them, and the SDK
rejects them in both protocol versions:

- A `POST /acp` body that is a JSON array, including an empty one, gets
  `400 Bad Request` with a single JSON-RPC error body: `-32600`
  (`Invalid Request`) with `id: null`. None of its entries is forwarded, and no
  connection is created.
- A WebSocket text message containing a JSON array gets the same error in one
  reply. The server forwards none of the entries.
- `HttpClient` sends every message individually. A JSON array received from the
  server, in an SSE event or a POST response body, is treated as a malformed
  message.

If the agent emits a notification or callback before its initialize response
is ready, the server buffers that frame for the connection's SSE stream until
initialization completes. See [Transport
Architecture](./transport-architecture.md#json-rpc-batches) for the shared
rules.

## HTTP + SSE Streams

After `initialize`, clients should open a connection-level SSE stream:

- `GET /acp`
- `Accept: text/event-stream`
- `Acp-Connection-Id: <connection id>`
- no `Acp-Session-Id`

This stream carries connection-scoped messages.

Session-scoped messages are routed to session-specific SSE streams. For each
active session, clients should also open:

- `GET /acp`
- `Accept: text/event-stream`
- `Acp-Connection-Id: <connection id>`
- `Acp-Session-Id: <session id>`

Open a session stream before sending methods such as `session/prompt`,
`session/load`, `session/resume`, or other session-scoped requests. When a
`session/new` or `session/fork` response returns a new `sessionId`, open an SSE
stream for that returned session before expecting updates or responses for it.

The server only keeps streams for sessions that exist on the connection. A
session exists once the agent names it: in a `session/new` or `session/fork`
result, in a successful response to a request scoped to that session (such as
`session/load` or `session/resume`), or in a request or notification the agent
sends for it. The server records a new session before it queues the response
that names it, so a stream opened right after that response finds it.

Sending a session-scoped request does not create a session stream. If the
session has no stream when the agent answers, the response goes to the
connection stream instead.

A client may open a stream for a session that does not exist yet, so it
receives the updates `session/load` replays. The server allows up to 16 such
unconfirmed session streams per connection and forgets each one when the client
closes it before the agent names the session. Beyond that limit, a `GET` for an
unknown `Acp-Session-Id` gets `404 Not Found`. A successful `session/close` or
`session/delete` removes the session's stream. A client still reading it
receives the response and the stream stays open until the client closes it.

## Features

The crate does not enable either transport side by default. Opt into only the side(s) you need.

```toml
agent-client-protocol-http = { version = "5", features = ["client"] }
# For a server instead:
# agent-client-protocol-http = { version = "5", features = ["server"] }
# To enable both sides:
# agent-client-protocol-http = { version = "5", features = ["client", "server"] }
```

The `client` feature exposes `HttpClient`. Its `configure_http` and
`from_http_client` hooks take reqwest types, and `HttpClientError::Reqwest`
holds a `reqwest::Error`, so add a matching `reqwest` dependency to customize
the HTTP client or inspect that error. The `server` feature exposes
`AcpHttpServer`, `ServerOptions`, and `CorsOptions`.
`AcpHttpServer::into_router` returns an `axum::Router` to mount in your axum
application, so your axum dependency must match this crate's.

## Request Cancellation

Request cancellation is available through the core SDK:

```toml
agent-client-protocol-http = { version = "5", features = ["client", "server"] }
```

`$/cancel_request` is connection-scoped. The HTTP transport does not apply
`Acp-Session-Id` to cancellation notifications, and routes outgoing
cancellation notifications over the connection stream rather than a session
stream.

WebSocket connections can carry cancellation at any point after the socket is
open. With HTTP + SSE, cancellation can be sent after `initialize` completes and
the client has received `Acp-Connection-Id`; an in-flight `initialize` request
cannot be cancelled with a hop-local `$/cancel_request` on this transport shape.

## Server

```rust
use agent_client_protocol_http::AcpHttpServer;

let app = AcpHttpServer::new(|| my_agent()).into_router();
let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
axum::serve(listener, app).await?;
```

By default, the server exposes `/acp` and `/health` and disables cross-origin
browser access. Start with `ServerOptions::default()` and use the setters or
update the public fields directly. If you used struct literals in an older
version, see the [configuration migration guide](./migration-config-api.md).

For example, this server allows a browser app running on `http://localhost:5173`
to access the ACP endpoint.

```rust
use agent_client_protocol_http::{AcpHttpServer, CorsOptions, ServerOptions};

let app = AcpHttpServer::new(|| my_agent())
    .with_options(
        ServerOptions::default()
            .with_cors(CorsOptions::allow_origins(["http://localhost:5173"])?),
    )
    .into_router();
```

### Incoming WebSocket size limits

A WebSocket message can span several frames. By default, axum allows up to
64 MiB per message and 16 MiB per frame. You can set either limit in bytes.
Leaving a limit at `None` keeps its default.

This example uses `Agent` from the `agent-client-protocol` crate. Replace
`|| Agent.v1()` with your own agent factory.

```rust
use std::num::NonZeroUsize;

use agent_client_protocol::Agent;
use agent_client_protocol_http::{AcpHttpServer, ServerOptions};

const MIB: usize = 1024 * 1024;

let options = ServerOptions::default()
    .with_max_websocket_message_size(NonZeroUsize::new(4 * MIB).unwrap())
    .with_max_websocket_frame_size(NonZeroUsize::new(MIB).unwrap());

let app = AcpHttpServer::new(|| Agent.v1())
    .with_options(options)
    .into_router();
```

With these settings, a 4 MiB message fits in four 1 MiB frames. Sending the
same message in two 2 MiB frames exceeds the frame limit.

The server reads each frame before checking the total message size. To limit
how much data it buffers for one frame, set the frame limit at or below the
message limit.

If a client exceeds either limit, the server disconnects it before the
message reaches the agent. The connection can end without a WebSocket close
frame. These limits do not affect HTTP requests or outgoing messages.

### WebSocket close codes

When the agent ends, the server sends any messages that are still queued and
then closes the WebSocket with one of these [standard
codes](https://www.rfc-editor.org/rfc/rfc6455#section-7.4.1):

| Code   | Meaning                                                                   |
| ------ | ------------------------------------------------------------------------- |
| `1000` | The agent ended without an error, or `DELETE /acp` closed the connection. |
| `1011` | The agent returned an error.                                              |

The close frame also includes a short reason to help with debugging. Clients
should rely on the code, because the reason may change. The frame never includes
the agent's error, which can contain private data.

If the connection ends without a close frame, most clients report code `1006`.
This can happen when the server process stops, the network fails, or a message
exceeds a [size limit](#incoming-websocket-size-limits).

### Browser authentication and credential policy

CORS controls browser cross-origin access; it does **not** authenticate clients.
The WebSocket origin check accepts requests without an `Origin` header, so an
origin allowlist is not a substitute for authentication.

The built-in CORS policy allows ACP transport headers, but not `Authorization`,
and does not enable credentialed CORS (`Access-Control-Allow-Credentials`).
`CorsOptions::allow_any_origin()` is a wildcard origin policy, not an
authentication or credential policy.

Hosts that need bearer headers, cookies, or another credential policy should
enforce authentication on the router returned by `into_router()` and supply
their own CORS layer. Leave `ServerOptions::cors` disabled when providing that
HTTP CORS layer to avoid stacking conflicting policies. The separate WebSocket
origin check still uses `CorsOptions`; with the built-in policy disabled it
rejects upgrades carrying an `Origin` header. Browser WebSocket hosts can use
an explicit `CorsOptions::allow_origins(...)` allowlist, but a host needing a
different credentialed HTTP CORS policy and browser WebSocket origins on the
same endpoint needs additional host routing/policy integration beyond these
options. This SDK does not provide a general authentication configuration.

## Client

```rust
use agent_client_protocol_http::HttpClient;

let transport = HttpClient::new("http://127.0.0.1:8080")?;
my_client().connect_to(transport).await?;
```

The same `HttpClient` also speaks WebSocket — pass a `ws://` or `wss://` URL
and it will open a single bidirectional connection instead of using POST + SSE:

```rust
let transport = HttpClient::new("ws://127.0.0.1:8080")?;
my_client().connect_to(transport).await?;
```

The client validates the WebSocket handshake before sending any queued ACP
messages. This transport does not negotiate WebSocket subprotocols or extensions,
including compression. Setting `Sec-WebSocket-Protocol` or
`Sec-WebSocket-Extensions` in custom default headers does not enable support for
them; a server response selecting either is rejected.

### Client Configuration

Use the client builder to configure headers, proxies, DNS, TLS, and timeouts.
The configuration is used for both HTTP/SSE requests and WebSocket handshakes:

```rust
use std::time::Duration;
use agent_client_protocol_http::HttpClient;

let transport = HttpClient::builder("wss://agent.example")
    .configure_http(|http| {
        http.user_agent("my-acp-client")
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
    })
    .build()?;
```

`configure_http` transforms the current `reqwest::ClientBuilder`; repeated calls
retain earlier configuration. Use it for options such as `default_headers`,
`proxy`, `resolve`, `tls_certs_merge`, and `identity`. It does not open a
connection. URL validation and HTTP-client construction errors are returned by
`build()`, before connecting the transport.

`builder(base_url)` uses the same path rule as `new`: append `/acp` unless the
path already ends with it, after removing trailing slashes. For an exact
endpoint, including a custom server path or query string, use
`builder_with_endpoint(endpoint)` instead. `with_endpoint(endpoint)` remains
the unconfigured convenience constructor.

For WebSocket URLs, the SDK applies HTTP/1.1 and disables redirects **after**
the configuration callback. These are transport requirements, not defaults a
callback can override. A redirect fails at the original endpoint without sending
handshake headers to its destination; resolve the intended WebSocket endpoint
before connecting. HTTP/SSE retains the caller's HTTP-version and redirect
settings.

#### Proxy Headers

For WebSocket clients, **do not set `Host`, `Connection`, `Upgrade`, or any
`Sec-WebSocket-*` header through `reqwest::Proxy::headers`**. Use that API only
for non-handshake headers required by the proxy; proxy authentication can use
`Proxy::basic_auth` or `custom_http_auth`.

The SDK explicitly sets `Connection`, `Upgrade`, `Sec-WebSocket-Version`, and
`Sec-WebSocket-Key` over `default_headers`, but reqwest applies non-tunnel proxy
headers afterward on plain `ws://` requests and can overwrite those values.
The callback's proxy configuration is opaque: the SDK cannot
inspect, sanitize, or reject those settings at `build()`. This is a caller
configuration constraint, not an enforced builder restriction. Upgrade response
validation still precedes ACP data; it does not prove that every request header
was unchanged. For example, replacing the random key causes a response computed
from the replacement key to fail accept validation, but other reserved-header
overrides are not necessarily detected. For `wss://`, proxy headers apply to the
CONNECT request rather than the tunneled WebSocket handshake.

Reqwest's connection timeout covers connection establishment. Its request/read
timeouts also cover the opening WebSocket handshake but do not impose a lifetime
or idle timeout on the upgraded socket. For HTTP/SSE, request/read timeouts retain
their normal reqwest semantics, including the long-lived SSE response body.

For custom trust roots and client certificates, prefer reqwest's TLS options.
If using `tls_backend_preconfigured`, configure that backend's ALPN for
HTTP/1.1 yourself: reqwest does not rewrite a preconfigured TLS backend's ALPN,
even when HTTP/1.1 is selected on its builder. For rustls, set
`ClientConfig::alpn_protocols` to `vec![b"http/1.1".to_vec()]`. Incompatible
negotiation is rejected before any ACP messages are sent; HTTP/2 and HTTP/3
WebSocket negotiation is not implemented.

### Reusing an HTTP Client

To share an already-built reqwest client and its connection pool, use the
HTTP/SSE-only constructor with an **exact endpoint**, including `/acp` or the
server's custom path:

```rust
let http = reqwest::Client::builder().build()?;
let transport = HttpClient::from_http_client(
    "https://agent.example/acp",
    http.clone(),
)?;
```

`from_http_client` rejects `ws://` and `wss://` URLs before any network request.
An already-built reqwest client cannot be reconfigured to enforce the
WebSocket connection policies. Use the SDK builder for those URLs.

`HttpClient` itself can also be cloned to reuse its endpoint and underlying
HTTP client. Each connection has independent ACP transport state.

### Migrating Custom Client Construction

`HttpClient::with_client(base_url, client)` and
`with_endpoint_and_client(endpoint, client)` have been removed. An already-built
reqwest client cannot be reconfigured to enforce the WebSocket connection
policies, so migrate as follows:

- For HTTP/SSE or WebSocket configuration, move the reqwest builder settings into
  `HttpClient::builder(base_url).configure_http(|http| ...).build()`. Do not call
  reqwest's `build()` inside the callback.
- For an exact endpoint, use `builder_with_endpoint(endpoint)` instead.
- To retain a shared, already-built HTTP/SSE client, use
  `from_http_client(exact_endpoint, client)`. Unlike the old base-URL constructor,
  this does not append `/acp`.
- Code using `new` or `with_endpoint` needs no source changes, but WebSocket
  proxy discovery and TLS trust defaults change as described below.

#### WebSocket Proxy and TLS Defaults

Unconfigured WebSockets intentionally share reqwest's defaults with HTTP/SSE.
Previously, the tungstenite connection was direct and WSS used bundled WebPKI
roots. Now `new`, `with_endpoint`, and unconfigured builders discover environment
proxies, honor system proxies when reqwest's `system-proxy` feature is enabled,
and use reqwest's TLS verifier. With this SDK's rustls feature selection, that
is platform certificate verification instead of the old bundled roots. Downstream
reqwest feature selection and explicit TLS configuration can affect this behavior.
Consequently, an unchanged WebSocket URL may take a different network route or
trust a different set of certificate authorities.

To disable proxy discovery and explicitly supplied proxies, opt into a direct
connection:

```rust
let transport = HttpClient::builder("wss://agent.example")
    .configure_http(|http| http.no_proxy())
    .build()?;
```

For deterministic trust, supply the application's root certificates with
reqwest 0.13's `tls_certs_only`, which disables platform/built-in roots:

```rust
use agent_client_protocol_http::HttpClient;

fn direct_with_root(root_pem: &[u8]) -> Result<HttpClient, Box<dyn std::error::Error>> {
    let root = reqwest::Certificate::from_pem(root_pem)?;
    Ok(HttpClient::builder("wss://agent.example")
        .configure_http(|http| http.no_proxy().tls_certs_only([root]))
        .build()?)
}
```

Supply the complete root set you intend to trust; this example does not recreate
the old bundled WebPKI root set. Use `tls_certs_merge([root])` instead to add
private roots while retaining the selected verifier's default trust. Do not disable
certificate validation to work around a trust-store difference. The
[proxy-header constraint](#proxy-headers) applies when explicitly configuring proxies.
