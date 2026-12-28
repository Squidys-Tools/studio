//! `studio api odin`: Odin types for every method's params and result, from the schema, so
//! the UI's client cannot drift from the server. `ui/api/api.odin` is its output; a test in
//! `crates/studio` fails when that file is stale.

use serde_json::{Map, Value};
use std::fmt::Write as _;

/// Words Odin keeps for itself that a JSON key can be.
const KEYWORDS: [&str; 16] = [
    "in", "do", "for", "if", "map", "or", "when", "case", "enum", "proc", "using", "import",
    "return", "struct", "union", "context",
];

/// `StageFrameParams` or `stage.frame` as Odin names a type: `Stage_Frame_Params`.
fn type_name(name: &str) -> String {
    let snake = snake(name);
    let words = snake.split('_').filter(|w| !w.is_empty()).map(|w| {
        let (first, rest) = w.split_at(1);
        first.to_uppercase() + rest
    });
    words.collect::<Vec<_>>().join("_")
}

/// `borderBox` as Odin names a field: `border_box`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 && !out.ends_with('_') {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    out
}

/// A schema's Odin type, and whether the schema also allows null.
fn odin_type(schema: &Value, defs: &Map<String, Value>) -> (String, bool) {
    // A schema with no simple Odin type stays JSON: any value, a mixed tuple, a choice.
    let any = || "json.Value".to_string();
    if let Some(name) = schema["$ref"].as_str().and_then(|r| r.rsplit('/').next()) {
        // Only an object becomes a struct; use anything else where it stands.
        return match defs.get(name) {
            Some(def) if is_struct(def) => (type_name(name), false),
            Some(def) => odin_type(def, defs),
            None => (any(), false),
        };
    }
    if let Some(choices) = schema["anyOf"].as_array().or(schema["oneOf"].as_array()) {
        let is_null = |c: &&Value| c["type"] == "null";
        let nullable = choices.iter().any(|c| is_null(&c));
        let mut types: Vec<String> =
            choices.iter().filter(|c| !is_null(c)).map(|c| odin_type(c, defs).0).collect();
        types.dedup();
        return match types.as_slice() {
            [one] => (one.clone(), nullable),
            _ => (any(), false),
        };
    }
    let (kind, nullable) = match &schema["type"] {
        Value::Array(kinds) => {
            let nullable = kinds.iter().any(|k| k == "null");
            let mut kinds = kinds.iter().filter(|k| *k != "null");
            match (kinds.next(), kinds.next()) {
                (Some(kind), None) => (kind.as_str().unwrap_or(""), nullable),
                _ => return (any(), false),
            }
        }
        kind => (kind.as_str().unwrap_or(""), false),
    };
    let name = match kind {
        "string" => "string".into(),
        "boolean" => "bool".into(),
        "number" => if schema["format"] == "float" { "f32" } else { "f64" }.into(),
        "integer" => match schema["format"].as_str() {
            Some("uint8") => "u8",
            Some("uint16") => "u16",
            Some("uint32") => "u32",
            Some("uint64") => "u64",
            Some("int32") => "i32",
            Some("int64") => "i64",
            _ => "int",
        }
        .into(),
        "array" if schema["items"].is_object() => {
            let item = odin_type(&schema["items"], defs).0;
            match (schema["minItems"].as_u64(), schema["maxItems"].as_u64()) {
                (Some(min), Some(max)) if min == max => format!("[{min}]{item}"),
                _ => format!("[]{item}"),
            }
        }
        "object" if schema["additionalProperties"].is_object() => {
            format!("map[string]{}", odin_type(&schema["additionalProperties"], defs).0)
        }
        _ => any(),
    };
    (name, nullable)
}

fn is_struct(schema: &Value) -> bool {
    schema["type"] == "object" && !schema["additionalProperties"].is_object()
}

fn comment(out: &mut String, indent: &str, schema: &Value) {
    for line in schema["description"].as_str().unwrap_or("").lines() {
        writeln!(out, "{}", format!("{indent}// {line}").trim_end()).unwrap();
    }
}

fn field(out: &mut String, key: &str, schema: &Value, required: bool, defs: &Map<String, Value>) {
    comment(out, "\t", schema);
    let (mut ty, nullable) = odin_type(schema, defs);
    // Absent and zero differ, except where empty already says absent.
    let empties = ty.starts_with("[]") || ty.starts_with("map[") || ty == "json.Value";
    if (nullable || !required) && !empties {
        ty = format!("Maybe({ty})");
    }
    let mut name = snake(key);
    if KEYWORDS.contains(&name.as_str()) {
        name.push('_');
    }
    let omit = if required && !nullable { "" } else { ",omitempty" };
    writeln!(out, "\t{name}: {ty} `json:\"{key}{omit}\"`,").unwrap();
}

fn required(schema: &Value, key: &str) -> bool {
    schema["required"].as_array().is_some_and(|r| r.iter().any(|k| k == key))
}

/// The event's variants as one struct: `kind` says which fields it has.
fn event(out: &mut String, schema: &Value, defs: &Map<String, Value>) {
    comment(out, "", schema);
    out.push_str("Event :: struct {\n\tkind: string `json:\"kind\"`,\n");
    let mut seen = vec!["kind".to_string()];
    for variant in schema["oneOf"].as_array().into_iter().flatten() {
        for (key, property) in variant["properties"].as_object().into_iter().flatten() {
            if !seen.contains(key) {
                seen.push(key.clone());
                field(out, key, property, false, defs);
            }
        }
    }
    out.push_str("}\n");
}

/// The Odin source for `schema`, as `Registry::schema` makes it.
pub fn client_types(schema: &Value) -> String {
    let empty = Map::new();
    let defs = schema["$defs"].as_object().unwrap_or(&empty);
    let mut out = String::from(
        "// Generated by `studio api odin > ui/api/api.odin`; do not edit.\npackage api\n\n\
         import \"core:encoding/json\"\n\n",
    );
    writeln!(out, "// The version of the API these types are for.").unwrap();
    writeln!(out, "VERSION :: {}\n", schema["version"]).unwrap();
    out.push_str("// Each method's name.\n");
    for (name, method) in schema["methods"].as_object().into_iter().flatten() {
        comment(&mut out, "", method);
        writeln!(out, "{} :: \"{name}\"", snake(name).to_uppercase()).unwrap();
    }
    for (name, def) in defs {
        if name == "Event" {
            out.push('\n');
            event(&mut out, def, defs);
        } else if is_struct(def) {
            out.push('\n');
            comment(&mut out, "", def);
            writeln!(out, "{} :: struct {{", type_name(name)).unwrap();
            for (key, property) in def["properties"].as_object().into_iter().flatten() {
                field(&mut out, key, property, required(def, key), defs);
            }
            out.push_str("}\n");
        }
    }
    out
}
