//! The v1 fallback of [`ProxyProtocolRouter`](super::ProxyProtocolRouter).
//!
//! In a proxy chain, the version in the agent's `initialize` response
//! applies to every component. A proxy that supports that version continues
//! at it, and only initializes its successor again if that version allows
//! repeating `initialize`. v1 does not.
//! [`Proxy::protocol_router`](super::Proxy::protocol_router) describes how
//! the router follows these rules.

use futures::future;
use serde::Deserialize as _;

use super::{
    RunningProtocolPeer, SelectedProtocol, json_object_contains, parse_initialize_params,
    rewrite_initialize_params, serialize_initialize_params,
};
use crate::jsonrpc::TransportFrame;
use crate::v1::schema::{InitializeRequest, PROXY_METHOD_NAMES};
use crate::{
    Conductor, DynConnectTo, RawJsonRpcId, RawJsonRpcMessage, RawJsonRpcParams,
    RawJsonRpcResponse as RpcResponse, schema::ProtocolVersion,
};

/// Start the v2 implementation with `proxy_initialize`, and switch to the v1
/// implementation if the successor answers the v2 implementation's first
/// `initialize` with v1.
///
/// While it watches, the router relays frames in both directions. It stops
/// watching, and returns both peers to be piped as usual, when:
///
/// - the v2 implementation answers anything or forwards `initialize` for v1,
/// - the router has answered the v1 implementation's `initialize`, or
/// - either peer's output ends.
pub(super) async fn start_proxy(
    mut conductor: RunningProtocolPeer,
    mut proxy_initialize: TransportFrame,
    v2: DynConnectTo<Conductor>,
    v1: DynConnectTo<Conductor>,
) -> Result<(RunningProtocolPeer, RunningProtocolPeer), crate::Error> {
    let mut proxy = RunningProtocolPeer::new(v2);
    proxy.send_frame(proxy_initialize.clone())?;

    // Switching stops the v2 implementation, so the router only switches if
    // nothing else is in flight. `can_switch` turns false once the conductor
    // sends anything other than a response, and `unanswered` holds the v2
    // implementation's requests that the conductor has not answered yet.
    let mut forwarded_initialize = None;
    let mut unanswered = Vec::new();
    let mut can_switch = true;
    let (answered_params, v1_response) = loop {
        match recv_from_either(&mut conductor, &mut proxy).await? {
            PeerFrame::Closed => return Ok((conductor, proxy)),
            PeerFrame::FromProxy(frame) => {
                let mut keep_watching = true;
                if forwarded_initialize.is_none()
                    && let Some((id, params)) = forwarded_initialize_request(&frame)
                {
                    // A v2 implementation that already forwards v1 handles
                    // the lower version itself.
                    keep_watching = protocol_version(params)
                        .is_some_and(|version| version >= ProtocolVersion::V2);
                    forwarded_initialize = Some((id.clone(), params.clone()));
                } else if let TransportFrame::Single(message) = &frame {
                    match message {
                        RawJsonRpcMessage::Request(request) => unanswered.push(request.id.clone()),
                        // Any answer is to `proxy/initialize` or to a request
                        // from the conductor, which already rules out
                        // switching.
                        RawJsonRpcMessage::Response(_) => keep_watching = false,
                        RawJsonRpcMessage::Notification(_) => {}
                    }
                }
                conductor.send_frame(frame)?;
                if !keep_watching {
                    return Ok((conductor, proxy));
                }
            }
            PeerFrame::FromConductor(frame) => {
                let response_id = match &frame {
                    TransportFrame::Single(message) => message.response_id(),
                    TransportFrame::Malformed { .. } => None,
                };
                match response_id {
                    Some(id) => unanswered.retain(|pending| pending != id),
                    None => can_switch = false,
                }
                if let Some((forwarded_id, params)) = &forwarded_initialize
                    && response_id == Some(forwarded_id)
                    && can_switch
                    && unanswered.is_empty()
                    && let TransportFrame::Single(RawJsonRpcMessage::Response(
                        RpcResponse::Result { result, .. },
                    )) = &frame
                    && protocol_version(result) == Some(ProtocolVersion::V1)
                {
                    break (params.clone(), result.clone());
                }
                proxy.send_frame(frame)?;
            }
        }
    };

    // The router selected v2 for this request, so it holds v2 params.
    // Convert them for the v1 implementation.
    if let TransportFrame::Single(RawJsonRpcMessage::Request(request)) = &mut proxy_initialize
        && let Some(RawJsonRpcParams::Object(params)) = &mut request.params
    {
        rewrite_initialize_params(params, ProtocolVersion::V2, SelectedProtocol::V1)?;
    }
    tracing::debug!("successor selected ACP protocol v1, switching to the v1 proxy implementation");
    // Release the v2 implementation before the v1 one takes over.
    drop(proxy);
    let mut proxy = RunningProtocolPeer::new(v1);
    proxy.send_frame(proxy_initialize)?;

    // The successor is already initialized, so the router answers the v1
    // implementation's first `initialize` itself instead of forwarding it.
    loop {
        match recv_from_either(&mut conductor, &mut proxy).await? {
            PeerFrame::Closed => return Ok((conductor, proxy)),
            PeerFrame::FromConductor(frame) => proxy.send_frame(frame)?,
            PeerFrame::FromProxy(frame) => {
                let Some((id, params)) = forwarded_initialize_request(&frame) else {
                    conductor.send_frame(frame)?;
                    continue;
                };
                let result = if is_same_v1_request(params, &answered_params) {
                    Ok(v1_response)
                } else {
                    Err(crate::Error::invalid_request().data(
                        "the v1 proxy implementation forwarded a different `initialize` request \
                         than the one its successor already answered with ACP protocol version 1",
                    ))
                };
                proxy.send(RawJsonRpcMessage::response(id.clone(), result))?;
                return Ok((conductor, proxy));
            }
        }
    }
}

/// A frame from one side of the router while it watches an implementation
/// initialize.
enum PeerFrame {
    /// A frame from the conductor, for the proxy implementation.
    FromConductor(TransportFrame),
    /// A frame from the proxy implementation, for the conductor.
    FromProxy(TransportFrame),
    /// The output of one side ended.
    Closed,
}

/// Read the next frame from whichever side sends one first. Both sides keep
/// running while the router waits, as they do when it pipes them.
async fn recv_from_either(
    conductor: &mut RunningProtocolPeer,
    proxy: &mut RunningProtocolPeer,
) -> Result<PeerFrame, crate::Error> {
    // `recv_frame` is cancel safe, so the side that loses the race keeps any
    // frame it has not returned.
    let from_conductor = std::pin::pin!(conductor.recv_frame());
    let from_proxy = std::pin::pin!(proxy.recv_frame());
    Ok(match future::select(from_conductor, from_proxy).await {
        future::Either::Left((frame, _)) => {
            frame?.map_or(PeerFrame::Closed, PeerFrame::FromConductor)
        }
        future::Either::Right((frame, _)) => frame?.map_or(PeerFrame::Closed, PeerFrame::FromProxy),
    })
}

/// The ID and params of an `initialize` request that a proxy implementation
/// forwards to its successor, wrapped in `proxy/successor`.
fn forwarded_initialize_request(
    frame: &TransportFrame,
) -> Option<(&RawJsonRpcId, &serde_json::Value)> {
    let TransportFrame::Single(RawJsonRpcMessage::Request(request)) = frame else {
        return None;
    };
    if request.method.as_ref() != PROXY_METHOD_NAMES.proxy_successor {
        return None;
    }
    let Some(RawJsonRpcParams::Object(envelope)) = &request.params else {
        return None;
    };
    if envelope.get("method")?.as_str()? != "initialize" {
        return None;
    }
    Some((&request.id, envelope.get("params")?))
}

/// The `protocolVersion` in `initialize` params or in an `initialize` result.
fn protocol_version(value: &serde_json::Value) -> Option<ProtocolVersion> {
    ProtocolVersion::deserialize(value.get("protocolVersion")?).ok()
}

/// Whether `v1_params`, the `initialize` params the v1 implementation
/// forwards, are the request the successor already answered.
///
/// The successor answered `answered_params`, a v2 request. A v1 agent built
/// on this SDK reads it as the v1 request that
/// [`normalize_v1_initialize_request`](crate::jsonrpc::normalize_v1_initialize_request)
/// returns, so `v1_params` must match that request. The comparison runs
/// after a round trip through the typed v1 schema, so default fields that
/// serialization adds are not differences. A field that the typed schema
/// drops is a difference, because the successor never saw it.
fn is_same_v1_request(v1_params: &serde_json::Value, answered_params: &serde_json::Value) -> bool {
    // The normalized request is already a serialized typed request.
    let (Some(v1_params), Ok(answered)) = (
        v1_params.as_object(),
        crate::jsonrpc::normalize_v1_initialize_request(answered_params),
    ) else {
        return false;
    };
    parse_initialize_params::<InitializeRequest>(v1_params)
        .and_then(serialize_initialize_params)
        .is_ok_and(|typed| typed == answered && json_object_contains(&typed, v1_params))
}
