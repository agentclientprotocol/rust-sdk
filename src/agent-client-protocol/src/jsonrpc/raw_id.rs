//! The protocol-version-neutral JSON-RPC ID used by the raw message layer.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::v1::schema as v1;
#[cfg(feature = "unstable_protocol_v2")]
use crate::v2::schema as v2;

/// The JSON-RPC ID as it appears on the wire.
///
/// The raw layer and v1 accept `null`, strings and signed 64-bit integers.
/// The number `1` and the string `"1"` identify different requests.
///
/// V2 accepts strings and integers from `-9007199254740991` to
/// `9007199254740991` inclusive. Use a string outside this range so
/// peers can distinguish adjacent IDs. A v2 connection rejects an invalid
/// ID with `-32600` (Invalid request) and `id: null` before calling the handler.
///
/// Request handles expose this type through `raw_id()`. Their `id()` returns
/// the ID type of the connection's [protocol](crate::Protocol). Conversion to
/// [`v1::schema::RequestId`](crate::v1::schema::RequestId) is lossless.
/// With `unstable_protocol_v2` enabled, use `v2::schema::RequestId::try_from`
/// to convert a raw ID to a v2 request ID.
///
/// ```
/// use agent_client_protocol::{RawJsonRpcId, v1::schema};
///
/// let id = RawJsonRpcId::from(schema::RequestId::Number(7));
/// assert_eq!(id, RawJsonRpcId::Number(7));
/// assert_eq!(schema::RequestId::from(id), schema::RequestId::Number(7));
/// assert_eq!(serde_json::to_string(&RawJsonRpcId::from("7".to_string())).unwrap(), r#""7""#);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum RawJsonRpcId {
    /// The JSON-RPC `null` ID.
    Null,
    /// An integer ID.
    Number(i64),
    /// A string ID.
    Str(String),
}

impl RawJsonRpcId {
    /// Returns whether this ID is a string or an integer in the [v2 request ID range](Self).
    /// An error response can still carry `null` when the request ID is invalid.
    #[must_use]
    pub fn is_valid_for_v2(&self) -> bool {
        matches!(
            self,
            Self::Str(_) | Self::Number(-9_007_199_254_740_991..=9_007_199_254_740_991)
        )
    }
}

impl fmt::Display for RawJsonRpcId {
    /// Integers and strings are written without quotes, and `null` as `null`,
    /// as [`v1::schema::RequestId`](v1::RequestId) does. Use `serde_json` for the wire form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("null"),
            Self::Number(id) => write!(f, "{id}"),
            Self::Str(id) => f.write_str(id),
        }
    }
}

impl From<i64> for RawJsonRpcId {
    fn from(id: i64) -> Self {
        Self::Number(id)
    }
}

impl From<String> for RawJsonRpcId {
    fn from(id: String) -> Self {
        Self::Str(id)
    }
}

impl From<v1::RequestId> for RawJsonRpcId {
    fn from(id: v1::RequestId) -> Self {
        match id {
            v1::RequestId::Null => Self::Null,
            v1::RequestId::Number(id) => Self::Number(id),
            v1::RequestId::Str(id) => Self::Str(id),
        }
    }
}

impl From<RawJsonRpcId> for v1::RequestId {
    fn from(id: RawJsonRpcId) -> Self {
        match id {
            RawJsonRpcId::Null => Self::Null,
            RawJsonRpcId::Number(id) => Self::Number(id),
            RawJsonRpcId::Str(id) => Self::Str(id),
        }
    }
}

#[cfg(feature = "unstable_protocol_v2")]
impl From<v2::RequestId> for RawJsonRpcId {
    fn from(id: v2::RequestId) -> Self {
        match id {
            v2::RequestId::Number(id) => Self::Number(id),
            v2::RequestId::Str(id) => Self::Str(id),
        }
    }
}

#[cfg(feature = "unstable_protocol_v2")]
impl TryFrom<RawJsonRpcId> for v2::RequestId {
    type Error = crate::Error;

    /// Returns `-32600` (Invalid request) for `null` or an integer outside the v2 range.
    fn try_from(id: RawJsonRpcId) -> Result<Self, Self::Error> {
        match id {
            RawJsonRpcId::Str(id) => Ok(Self::Str(id)),
            RawJsonRpcId::Number(n) if id.is_valid_for_v2() => Ok(Self::Number(n)),
            _ => Err(invalid_v2_request_id()),
        }
    }
}

pub(super) const INVALID_V2_REQUEST_ID: &str =
    "ACP v2 request IDs must be strings or safe integers";

pub(crate) fn invalid_v2_request_id() -> crate::Error {
    crate::Error::invalid_request().data(INVALID_V2_REQUEST_ID)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn wire_ids() -> Vec<Value> {
        vec![
            Value::Null,
            json!(0),
            json!(1),
            json!(-1),
            json!(9_007_199_254_740_993_i64),
            json!(i64::MAX),
            json!(i64::MIN),
            json!("1"),
            json!(""),
            json!("ünïcødé \"quoted\""),
        ]
    }

    #[test]
    fn wire_form_round_trips_exactly() {
        for wire in wire_ids() {
            let text = wire.to_string();
            let id: RawJsonRpcId = serde_json::from_str(&text).unwrap();
            assert_eq!(serde_json::to_string(&id).unwrap(), text);
        }
        assert_ne!(
            serde_json::from_str::<RawJsonRpcId>("1").unwrap(),
            serde_json::from_str::<RawJsonRpcId>(r#""1""#).unwrap()
        );
    }

    #[test]
    fn non_ids_are_rejected() {
        for text in [
            "9223372036854775808",
            "-9223372036854775809",
            "1.5",
            "1e3",
            "true",
            "[]",
            "{}",
        ] {
            assert!(
                serde_json::from_str::<RawJsonRpcId>(text).is_err(),
                "{text}"
            );
            assert!(
                serde_json::from_str::<v1::RequestId>(text).is_err(),
                "{text}"
            );
        }
    }

    #[test]
    fn v1_conversions_are_lossless_and_match_the_wire() {
        for wire in wire_ids() {
            let v1_id: v1::RequestId = serde_json::from_value(wire.clone()).unwrap();
            let id = RawJsonRpcId::from(v1_id.clone());
            assert_eq!(serde_json::to_value(&id).unwrap(), wire);
            assert_eq!(id.to_string(), v1_id.to_string());
            assert_eq!(v1::RequestId::from(id), v1_id);
        }
    }

    #[cfg(feature = "unstable_protocol_v2")]
    #[test]
    fn v2_conversions_check_the_numeric_range() {
        for id in [
            v2::RequestId::Number(9_007_199_254_740_991),
            v2::RequestId::Str("9007199254740993".into()),
        ] {
            let raw = RawJsonRpcId::from(id.clone());
            assert_eq!(v2::RequestId::try_from(raw).unwrap(), id);
        }
        for id in [
            RawJsonRpcId::Null,
            RawJsonRpcId::Number(i64::MIN),
            RawJsonRpcId::Number(i64::MAX),
        ] {
            let error = v2::RequestId::try_from(id).unwrap_err();
            assert_eq!(error.code, crate::ErrorCode::INVALID_REQUEST);
        }
    }
}
