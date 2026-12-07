//! A film file as an editable JSON document: paths into it, edits, and writing it back
//! in the same compact style it was written in.

use crate::model::{SCALARS, VECTORS};
use serde_json::{Map, Value};

/// One step into the document.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Key(String),
    Index(usize),
}

/// Maps whose keys are frame state fields, so the rest of a dotted path is one key.
fn is_fields_map(path: &[Step]) -> bool {
    let keys: Vec<&str> = path
        .iter()
        .map(|s| match s {
            Step::Key(k) => k.as_str(),
            Step::Index(_) => "#",
        })
        .collect();
    matches!(
        keys.as_slice(),
        ["base"] | ["modifiers"] | ["poses", _] | ["shots", "#", "set"]
    )
}

fn is_field(key: &str) -> bool {
    SCALARS.contains(&key) || VECTORS.contains(&key)
}

/// Split `poses.hero["camera.distance"]` or `poses.hero.camera.distance` into raw
/// segments. Bracketed segments are kept whole.
fn segments(path: &str) -> Result<Vec<(String, bool)>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '.' => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), false));
                }
            }
            '[' => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), false));
                }
                let quoted = matches!(chars.peek(), Some('"') | Some('\''));
                let quote = if quoted { chars.next() } else { None };
                let mut inner = String::new();
                loop {
                    match chars.next() {
                        None => return Err(format!("unclosed `[` in `{path}`")),
                        Some(ch) if Some(ch) == quote => {
                            if chars.next() != Some(']') {
                                return Err(format!("expected `]` in `{path}`"));
                            }
                            break;
                        }
                        Some(']') if quote.is_none() => break,
                        Some(ch) => inner.push(ch),
                    }
                }
                out.push((inner, true));
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push((cur, false));
    }
    if out.is_empty() {
        return Err("empty path".into());
    }
    Ok(out)
}

pub struct Doc {
    pub root: Value,
}

impl Doc {
    pub fn parse(src: &str) -> Result<Doc, String> {
        let root: Value = serde_json::from_str(src).map_err(|e| format!("film: {e}"))?;
        if !root.is_object() {
            return Err("film: the top level must be an object".into());
        }
        Ok(Doc { root })
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        write_value(&self.root, 0, 0, &mut out);
        out.push('\n');
        out
    }

    /// Resolve a path to steps. Shots and script actions can be named by `id`; the rest
    /// of a path inside `base`, `modifiers`, a pose or a shot's `set` is one field key,
    /// so `poses.hero.camera.distance` works unquoted. The last step may not exist yet.
    pub fn resolve(&self, path: &str) -> Result<Vec<Step>, String> {
        let segs = segments(path)?;
        let mut steps: Vec<Step> = Vec::new();
        let mut node = Some(&self.root);
        let mut i = 0;
        while i < segs.len() {
            let (seg, bracketed) = &segs[i];
            if is_fields_map(&steps) && !bracketed {
                let rest: Vec<&str> = segs[i..].iter().map(|(s, _)| s.as_str()).collect();
                let joined = rest.join(".");
                let key = if is_field(&joined) || rest.len() == 1 {
                    joined
                } else {
                    // `camera.target.x` and the like: the longest field prefix, then members.
                    return Err(format!(
                        "`{joined}` is not a frame state field{}",
                        crate::model::suggest(&joined, SCALARS.iter().chain(VECTORS).copied())
                    ));
                };
                steps.push(Step::Key(key));
                break;
            }
            match node {
                Some(Value::Array(items)) => {
                    let index = match seg.parse::<usize>() {
                        Ok(n) => n,
                        Err(_) => items
                            .iter()
                            .position(|it| it.get("id").and_then(Value::as_str) == Some(seg))
                            .ok_or_else(|| {
                                let ids: Vec<&str> = items
                                    .iter()
                                    .filter_map(|it| it.get("id").and_then(Value::as_str))
                                    .collect();
                                let at = display(&steps);
                                format!(
                                    "{at}: no item with id `{seg}`{}",
                                    crate::model::suggest(seg, ids.iter().copied())
                                )
                            })?,
                    };
                    let last = i + 1 == segs.len();
                    if index > items.len() || (index == items.len() && !last) {
                        return Err(format!(
                            "{}: index {index} is past the end ({} items)",
                            display(&steps),
                            items.len()
                        ));
                    }
                    node = items.get(index);
                    steps.push(Step::Index(index));
                }
                Some(Value::Object(map)) => {
                    node = map.get(seg.as_str());
                    steps.push(Step::Key(seg.clone()));
                }
                Some(_) => {
                    return Err(format!(
                        "{}: is a value, it has no `{seg}`",
                        display(&steps)
                    ));
                }
                None => steps.push(Step::Key(seg.clone())),
            }
            i += 1;
        }
        Ok(steps)
    }

    pub fn get(&self, steps: &[Step]) -> Option<&Value> {
        let mut node = &self.root;
        for step in steps {
            node = match (step, node) {
                (Step::Key(k), Value::Object(m)) => m.get(k)?,
                (Step::Index(i), Value::Array(a)) => a.get(*i)?,
                _ => return None,
            };
        }
        Some(node)
    }

    /// Set a value, creating missing maps on the way.
    pub fn set(&mut self, steps: &[Step], value: Value) -> Result<Option<Value>, String> {
        let (last, parents) = steps.split_last().ok_or("cannot replace the whole film")?;
        let mut node = &mut self.root;
        for (n, step) in parents.iter().enumerate() {
            node = match step {
                Step::Key(k) => {
                    let map = node
                        .as_object_mut()
                        .ok_or_else(|| format!("{}: not a map", display(&steps[..n])))?;
                    map.entry(k.clone())
                        .or_insert_with(|| Value::Object(Map::new()))
                }
                Step::Index(i) => node
                    .as_array_mut()
                    .and_then(|a| a.get_mut(*i))
                    .ok_or_else(|| format!("{}: no item {i}", display(&steps[..n])))?,
            };
        }
        match (last, node) {
            (Step::Key(k), Value::Object(m)) => Ok(m.insert(k.clone(), value)),
            (Step::Index(i), Value::Array(a)) if *i < a.len() => {
                Ok(Some(std::mem::replace(&mut a[*i], value)))
            }
            (Step::Index(i), Value::Array(a)) if *i == a.len() => {
                a.push(value);
                Ok(None)
            }
            _ => Err(format!("{}: cannot set here", display(steps))),
        }
    }

    pub fn remove(&mut self, steps: &[Step]) -> Result<Value, String> {
        let (last, parents) = steps.split_last().ok_or("cannot remove the whole film")?;
        let mut node = &mut self.root;
        for step in parents {
            node = match step {
                Step::Key(k) => node.get_mut(k.as_str()),
                Step::Index(i) => node.get_mut(*i),
            }
            .ok_or_else(|| format!("{}: nothing there", display(steps)))?;
        }
        let removed = match (last, node) {
            (Step::Key(k), Value::Object(m)) => m.shift_remove(k),
            (Step::Index(i), Value::Array(a)) if *i < a.len() => Some(a.remove(*i)),
            _ => None,
        };
        removed.ok_or_else(|| format!("{}: nothing there", display(steps)))
    }

    /// Append to the array at `steps`, or insert before the item `steps` names.
    pub fn insert(&mut self, steps: &[Step], value: Value) -> Result<(), String> {
        let target = self.get(steps);
        match target {
            Some(Value::Array(_)) | None if !matches!(steps.last(), Some(Step::Index(_))) => {
                if target.is_none() {
                    self.set(steps, Value::Array(Vec::new()))?;
                }
                let Some(Value::Array(_)) = self.get(steps) else {
                    unreachable!()
                };
                let mut path = steps.to_vec();
                let len = self
                    .get(steps)
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                path.push(Step::Index(len));
                self.set(&path, value).map(|_| ())
            }
            _ => {
                let Some((Step::Index(i), parents)) = steps.split_last() else {
                    return Err(format!("{}: not a list", display(steps)));
                };
                let mut node = &mut self.root;
                for step in parents {
                    node = match step {
                        Step::Key(k) => node.get_mut(k.as_str()),
                        Step::Index(i) => node.get_mut(*i),
                    }
                    .ok_or_else(|| format!("{}: nothing there", display(steps)))?;
                }
                let list = node
                    .as_array_mut()
                    .ok_or_else(|| format!("{}: not a list", display(parents)))?;
                list.insert((*i).min(list.len()), value);
                Ok(())
            }
        }
    }

    /// Shots must be in time order; keep them so after any edit.
    pub fn sort_shots(&mut self) {
        if let Some(Value::Array(shots)) = self.root.get_mut("shots") {
            shots.sort_by(|a, b| {
                let start = |v: &Value| v.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                start(a).total_cmp(&start(b))
            });
        }
    }
}

/// A path as `check` prints it: `shots.found.set["camera.distance"]`, `cues[3]`.
pub fn display(steps: &[Step]) -> String {
    let mut out = String::new();
    for step in steps {
        match step {
            Step::Key(k) if k.contains('.') => out.push_str(&format!("[\"{k}\"]")),
            Step::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            Step::Index(i) => out.push_str(&format!("[{i}]")),
        }
    }
    if out.is_empty() { "film".into() } else { out }
}

/// Like `display`, but names shots by id when the document has one.
pub fn display_in(doc: &Doc, steps: &[Step]) -> String {
    let mut out = String::new();
    for (n, step) in steps.iter().enumerate() {
        match step {
            Step::Key(k) if k.contains('.') => out.push_str(&format!("[\"{k}\"]")),
            Step::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            Step::Index(i) => {
                let id = doc
                    .get(&steps[..=n])
                    .and_then(|v| v.get("id"))
                    .and_then(Value::as_str);
                match id {
                    Some(id) if steps.first() == Some(&Step::Key("shots".into())) => {
                        out.push('.');
                        out.push_str(id);
                    }
                    _ => out.push_str(&format!("[{i}]")),
                }
            }
        }
    }
    if out.is_empty() { "film".into() } else { out }
}

const WIDTH: usize = 160;

/// One line: `{ "a": 1, "b": [2, 3] }`.
pub fn compact(v: &Value) -> String {
    match v {
        Value::Object(m) if m.is_empty() => "{}".into(),
        Value::Object(m) => {
            let items: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{}: {}", Value::String(k.clone()), compact(v)))
                .collect();
            format!("{{ {} }}", items.join(", "))
        }
        Value::Array(a) => {
            let items: Vec<String> = a.iter().map(compact).collect();
            format!("[{}]", items.join(", "))
        }
        other => other.to_string(),
    }
}

/// Write `v` one line if it fits after `used` columns, else one item per line.
fn write_value(v: &Value, indent: usize, used: usize, out: &mut String) {
    let line = compact(v);
    let fits = used + line.chars().count() < WIDTH;
    let nested = match v {
        Value::Object(m) => m.values().any(|x| x.is_object() || x.is_array()) && indent == 0,
        _ => false,
    };
    if fits && !nested || !(v.is_object() || v.is_array()) || line.len() <= 2 {
        out.push_str(&line);
        return;
    }
    let pad = " ".repeat(indent + 2);
    match v {
        Value::Object(m) => {
            out.push_str("{\n");
            for (n, (k, x)) in m.iter().enumerate() {
                let key = format!("{pad}{}: ", Value::String(k.clone()));
                out.push_str(&key);
                write_value(x, indent + 2, key.chars().count(), out);
                if n + 1 < m.len() {
                    out.push(',');
                }
                out.push('\n');
            }
        }
        Value::Array(a) => {
            out.push_str("[\n");
            for (n, x) in a.iter().enumerate() {
                out.push_str(&pad);
                write_value(x, indent + 2, pad.len(), out);
                if n + 1 < a.len() {
                    out.push(',');
                }
                out.push('\n');
            }
        }
        _ => unreachable!(),
    }
    out.push_str(&" ".repeat(indent));
    out.push(if v.is_object() { '}' } else { ']' });
}

/// Read a CLI value: a number, `[x, y]` or JSON, else the text itself (an expression).
pub fn cli_value(s: &str) -> Value {
    let t = s.trim();
    if let Ok(n) = t.parse::<f64>()
        && n.is_finite()
    {
        return if n.fract() == 0.0 && n.abs() < 1e15 {
            Value::from(n as i64)
        } else {
            Value::from(n)
        };
    }
    if t.starts_with('[') || t.starts_with('{') || t == "true" || t == "false" {
        if let Ok(v) = serde_json::from_str::<Value>(t) {
            return v;
        }
        if t.starts_with('[') && t.ends_with(']') {
            // `[@card.x, 300]`: items are expressions.
            let items: Vec<Value> = t[1..t.len() - 1].split(',').map(cli_value).collect();
            return Value::Array(items);
        }
    }
    Value::String(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_resolve_through_ids_and_field_keys() {
        let doc = Doc::parse(
            r#"{ "poses": { "hero": { "camera.distance": 1 } },
                 "shots": [ { "id": "a", "set": {} }, { "id": "b" } ] }"#,
        )
        .unwrap();
        assert_eq!(
            doc.resolve("poses.hero.camera.distance").unwrap(),
            [
                Step::Key("poses".into()),
                Step::Key("hero".into()),
                Step::Key("camera.distance".into())
            ]
        );
        assert_eq!(
            doc.resolve("shots.b.start").unwrap(),
            [
                Step::Key("shots".into()),
                Step::Index(1),
                Step::Key("start".into())
            ]
        );
        assert_eq!(
            doc.resolve(r#"shots.a.set["light.centre"]"#).unwrap(),
            doc.resolve("shots.a.set.light.centre").unwrap()
        );
        assert!(
            doc.resolve("shots.c")
                .unwrap_err()
                .contains("no item with id `c`")
        );
    }

    #[test]
    fn writes_back_compactly() {
        let doc = Doc::parse(r#"{"a":{"b":[1,2],"c":"x"},"d":[{"id":"s","start":0}]}"#).unwrap();
        assert_eq!(
            doc.text(),
            "{\n  \"a\": { \"b\": [1, 2], \"c\": \"x\" },\n  \"d\": [{ \"id\": \"s\", \"start\": 0 }]\n}\n"
        );
    }
}
