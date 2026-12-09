//! JSON-RPC 2.0 framing: one JSON object per line, UTF-8, `\n` terminated.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The line is not JSON.
pub const PARSE_ERROR: i64 = -32700;
/// The line is JSON but not a request.
pub const INVALID_REQUEST: i64 = -32600;
/// No method by that name.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// The params do not match the method's schema.
pub const INVALID_PARAMS: i64 = -32602;
/// The handler panicked; a bug in studio.
pub const INTERNAL_ERROR: i64 = -32603;
/// The command ran and failed; the message is what the CLI would print.
pub const FAILED: i64 = 1;

/// A JSON-RPC error object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorObject {
    pub code: i64,
    pub message: String,
    /// Structured detail, such as `{problems: [{at, msg}]}` for a refused write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl ErrorObject {
    pub fn new(code: i64, message: impl Into<String>) -> ErrorObject {
        ErrorObject {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// A request (with an id, answered) or a notification (without, not answered).
#[derive(Debug, PartialEq)]
pub struct Incoming {
    pub id: Option<Value>,
    pub method: String,
    pub params: Value,
}

/// Parse one line. On failure, the id to answer with (null when it cannot be read) and the
/// error.
pub fn parse(line: &str) -> Result<Incoming, (Value, ErrorObject)> {
    let value: Value = serde_json::from_str(line).map_err(|e| {
        (
            Value::Null,
            ErrorObject::new(PARSE_ERROR, format!("not JSON: {e}")),
        )
    })?;
    let invalid = |id: Value, msg: &str| (id, ErrorObject::new(INVALID_REQUEST, msg));
    let Value::Object(m) = value else {
        return Err(match value {
            Value::Array(_) => invalid(
                Value::Null,
                "batches are not supported; send one request per line",
            ),
            _ => invalid(Value::Null, "a request is a JSON object"),
        });
    };
    let id = match m.get("id") {
        None => None,
        Some(id @ (Value::Null | Value::Number(_) | Value::String(_))) => Some(id.clone()),
        Some(_) => return Err(invalid(Value::Null, "`id` is a number, a string or null")),
    };
    let answer_id = id.clone().unwrap_or(Value::Null);
    if m.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(invalid(answer_id, "`jsonrpc` must be \"2.0\""));
    }
    let Some(method) = m.get("method").and_then(Value::as_str) else {
        return Err(invalid(answer_id, "`method` must be a string"));
    };
    let params = match m.get("params") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(p @ (Value::Object(_) | Value::Array(_))) => p.clone(),
        Some(_) => return Err(invalid(answer_id, "`params` must be an object")),
    };
    Ok(Incoming {
        id,
        method: method.to_string(),
        params,
    })
}

/// The response line to a request.
pub fn response(id: &Value, result: &Result<Value, ErrorObject>) -> String {
    match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    }
    .to_string()
}

/// A notification line: events go out as method `event`.
pub fn notification(method: &str, params: &impl Serialize) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}
