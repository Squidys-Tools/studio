//! The ops that take a film back to what it was before a write.

use crate::doc::Doc;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// Ops for `film apply` that turn `new` back into `old`, touching only what differs.
pub(crate) fn undo_ops(old: &Doc, new: &Doc) -> Vec<Value> {
    let mut out = Vec::new();
    if let (Value::Object(a), Value::Object(b)) = (&old.root, &new.root) {
        members(a, b, "", &mut out);
    }
    out
}

/// A key as a path segment that reads back as that one key.
fn join(at: &str, key: &str) -> Option<String> {
    let plain = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    Some(if plain && at.is_empty() {
        key.into()
    } else if plain {
        format!("{at}.{key}")
    } else if !key.contains('"') {
        format!("{at}[\"{key}\"]")
    } else if !key.contains('\'') {
        format!("{at}['{key}']")
    } else {
        return None;
    })
}

/// Undo one value; false when its place cannot be named, so what holds it must be set.
fn value(old: &Value, new: &Value, at: &str, out: &mut Vec<Value>) -> bool {
    if old == new && same_order(old, new) {
        return true;
    }
    let start = out.len();
    let inside = match (old, new) {
        // A key that went missing, or moved, can only come back in its place with the map.
        (Value::Object(a), Value::Object(b)) => {
            let kept: Vec<&String> = b.keys().filter(|k| a.contains_key(*k)).collect();
            a.keys().eq(kept) && members(a, b, at, out)
        }
        (Value::Array(a), Value::Array(b)) => items(a, b, at, out),
        _ => false,
    };
    if !inside {
        out.truncate(start);
        out.push(json!({ "set": at, "value": old }));
    }
    true
}

fn same_order(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            a.keys().eq(b.keys()) && a.values().zip(b.values()).all(|(a, b)| same_order(a, b))
        }
        (Value::Array(a), Value::Array(b)) => a.iter().zip(b).all(|(a, b)| same_order(a, b)),
        _ => true,
    }
}

fn members(
    old: &Map<String, Value>,
    new: &Map<String, Value>,
    at: &str,
    out: &mut Vec<Value>,
) -> bool {
    for key in new.keys().filter(|k| !old.contains_key(*k)) {
        let Some(path) = join(at, key) else {
            return false;
        };
        out.push(json!({ "rm": path }));
    }
    for (key, a) in old {
        let Some(path) = join(at, key) else {
            return false;
        };
        match new.get(key) {
            Some(b) => {
                if !value(a, b, &path, out) {
                    return false;
                }
            }
            None => out.push(json!({ "set": path, "value": a })),
        }
    }
    true
}

fn items(old: &[Value], new: &[Value], at: &str, out: &mut Vec<Value>) -> bool {
    if old.len() != new.len() {
        return false;
    }
    // Every op puts the shots back in time order, so they are named by id, not by place.
    let names: Vec<String> = if at == "shots" {
        let id = |v: &Value| {
            let id = v.get("id")?.as_str()?;
            let plain = id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            (plain && !id.is_empty() && id.parse::<usize>().is_err()).then(|| id.to_string())
        };
        let ids: Option<Vec<String>> = old.iter().map(id).collect();
        let Some(ids) = ids else { return false };
        if ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
            || !old.iter().zip(new).all(|(a, b)| a.get("id") == b.get("id"))
        {
            return false;
        }
        ids.iter().map(|id| format!("shots.{id}")).collect()
    } else {
        (0..old.len()).map(|i| format!("{at}[{i}]")).collect()
    };
    old.iter()
        .zip(new)
        .zip(&names)
        .all(|((a, b), name)| value(a, b, name, out))
}
