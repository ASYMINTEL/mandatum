//! Offline agent-usability tests: twelve things a model driving the crate actually does.
//!
//! No network and no model calls. Each test returns `Err(reason)` with a readable cause on failure.
//! Handlers here are deliberately *naive* (they do not validate their own input or output) — `add`
//! is the one exception, range-checking what no schema facet can express — so the tests measure
//! the **library's** validation, not the handler's.

use std::sync::atomic::{AtomicUsize, Ordering};

use mandatum::{Registry, Schema, Status, Tool, ToolError};
use serde_json::{json, Value};

/// A handler for `add`: range-checks addends and the sum — the one thing a handler must do
/// itself, since the library's `integer` kind has no range facet and a coercing or wrapping
/// handler would record wrong sums as `ok` receipts. Wrong types and missing fields are still
/// left to the library (tests `invalid_type_*` / `missing_required_*`).
fn checked_add(input: &Value) -> Result<Value, ToolError> {
    let a = input.get("a").and_then(Value::as_i64);
    let b = input.get("b").and_then(Value::as_i64);
    match (a, b) {
        (Some(a), Some(b)) => match a.checked_add(b) {
            Some(sum) => Ok(json!(sum)),
            None => Err(ToolError::new(
                "integer_range",
                "the sum does not fit a 64-bit signed integer",
            )),
        },
        _ => Err(ToolError::new(
            "integer_range",
            "an addend is outside the 64-bit signed integer range",
        )),
    }
}

/// A naive echo handler.
fn naive_echo(input: &Value) -> Result<Value, ToolError> {
    Ok(input.clone())
}

fn add_tool() -> Tool {
    Tool::builder("add", "Add two integers")
        .param("a", "the first addend", Schema::integer(), true)
        .param("b", "the second addend", Schema::integer(), true)
        .output(Schema::integer(), "the sum")
        .build(checked_add)
}

#[test]
fn tool_schema_types() -> Result<(), String> {
    let schema = add_tool().input_schema().to_json();
    let ty = schema
        .get("type")
        .and_then(Value::as_str)
        .ok_or("schema has no `type`")?;
    if ty != "object" {
        return Err(format!("expected input type `object`, got `{ty}`"));
    }
    let props = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or("schema has no `properties`")?;
    for name in ["a", "b"] {
        let prop = props
            .get(name)
            .ok_or_else(|| format!("missing property `{name}`"))?;
        if prop.get("type").and_then(Value::as_str) != Some("integer") {
            return Err(format!("property `{name}` is not `integer`"));
        }
    }
    let required = schema
        .get("required")
        .and_then(Value::as_array)
        .ok_or("schema has no `required` array")?;
    let required: Vec<&str> = required.iter().filter_map(Value::as_str).collect();
    if required != ["a", "b"] {
        return Err(format!("expected required `[a, b]`, got {required:?}"));
    }
    Ok(())
}

#[test]
fn valid_call_returns_ok_receipt() -> Result<(), String> {
    let receipt = add_tool().call(&json!({"a": 2, "b": 3}));
    if receipt.status != Status::Ok {
        return Err("expected Ok status".to_string());
    }
    let output = receipt.output.as_ref().ok_or("receipt has no output")?;
    if output.as_i64() != Some(5) {
        return Err(format!("expected output 5, got {output}"));
    }
    if receipt.tool != "add" {
        return Err(format!("expected tool `add`, got `{}`", receipt.tool));
    }
    if receipt.id.is_empty() {
        return Err("receipt id is empty".to_string());
    }
    Ok(())
}

/// A handler whose wall-clock duration grows with each call, but whose output is deterministic.
/// Used to prove that the *canonical* receipt does not depend on timing.
static TICK: AtomicUsize = AtomicUsize::new(0);
fn tick_tock(input: &Value) -> Result<Value, ToolError> {
    let n = TICK.fetch_add(1, Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(5 * (n as u64 + 1)));
    let x = input.get("x").and_then(Value::as_i64).unwrap_or(0);
    Ok(json!({"answer": x}))
}

#[test]
fn receipt_canonical_is_deterministic() -> Result<(), String> {
    let tool = Tool::builder("tick", "determinism probe")
        .param("x", "a number", Schema::integer(), true)
        .output(Schema::object(), "an object")
        .build(tick_tock);
    let first = tool.call(&json!({"x": 1})).canonical();
    let second = tool.call(&json!({"x": 1})).canonical();
    if first != second {
        return Err("canonical receipts differ across identical calls".to_string());
    }
    Ok(())
}

#[test]
fn invalid_type_rejected_with_path() -> Result<(), String> {
    let receipt = add_tool().call(&json!({"a": "not-an-int", "b": 2}));
    if receipt.status != Status::Error {
        return Err("expected Error status for a wrong-typed input".to_string());
    }
    let err = receipt.error.as_ref().ok_or("receipt has no error")?;
    if err.code() != "invalid_type" {
        return Err(format!(
            "expected code `invalid_type`, got `{}`",
            err.code()
        ));
    }
    if err.path() != Some("/a") {
        return Err(format!("expected path `/a`, got {:?}", err.path()));
    }
    Ok(())
}

#[test]
fn missing_required_field_rejected() -> Result<(), String> {
    let receipt = add_tool().call(&json!({"a": 2}));
    if receipt.status != Status::Error {
        return Err("expected Error status for a missing required field".to_string());
    }
    let err = receipt.error.as_ref().ok_or("receipt has no error")?;
    if err.code() != "missing_field" {
        return Err(format!(
            "expected code `missing_field`, got `{}`",
            err.code()
        ));
    }
    if err.path() != Some("/b") {
        return Err(format!("expected path `/b`, got {:?}", err.path()));
    }
    Ok(())
}

#[test]
fn error_serializes_machine_readable() -> Result<(), String> {
    let err = ToolError::new("invalid_type", "not an integer").at("/a");
    let value = serde_json::to_value(&err).map_err(|e| e.to_string())?;
    let obj = value
        .as_object()
        .ok_or("serialized error is not an object")?;
    if obj.get("code").and_then(Value::as_str) != Some("invalid_type") {
        return Err("serialized error is missing `code`".to_string());
    }
    if obj.get("message").and_then(Value::as_str) != Some("not an integer") {
        return Err("serialized error is missing `message`".to_string());
    }
    if obj.get("path").and_then(Value::as_str) != Some("/a") {
        return Err("serialized error is missing `path`".to_string());
    }
    Ok(())
}

#[test]
fn unknown_tool_rejected() -> Result<(), String> {
    let mut registry = Registry::new();
    registry.register(add_tool()).map_err(|e| e.to_string())?;
    let err = registry
        .call("nope", &json!({}))
        .err()
        .ok_or("expected an error for an unknown tool")?;
    if err.code() != "unknown_tool" {
        return Err(format!(
            "expected code `unknown_tool`, got `{}`",
            err.code()
        ));
    }
    Ok(())
}

#[test]
fn registry_names_sorted() -> Result<(), String> {
    let mut registry = Registry::new();
    for name in ["zeta", "alpha", "mid"] {
        let tool = Tool::builder(name, "a tool")
            .param("v", "a value", Schema::integer(), true)
            .output(Schema::null(), "nothing")
            .build(naive_echo);
        registry.register(tool).map_err(|e| e.to_string())?;
    }
    let names = registry.names();
    if names != ["alpha", "mid", "zeta"] {
        return Err(format!("expected sorted names, got {names:?}"));
    }
    Ok(())
}

#[test]
fn schema_descriptions_flow() -> Result<(), String> {
    let tool = add_tool();
    if tool.description() != "Add two integers" {
        return Err("tool description did not flow through".to_string());
    }
    let schema = tool.input_schema().to_json();
    let props = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or("schema has no properties")?;
    let a = props.get("a").ok_or("missing property `a`")?;
    if a.get("description").and_then(Value::as_str) != Some("the first addend") {
        return Err("parameter description did not flow into the schema".to_string());
    }
    Ok(())
}

#[test]
fn registry_batch_deterministic() -> Result<(), String> {
    let mut registry = Registry::new();
    let tool = Tool::builder("tick", "batch determinism probe")
        .param("x", "a number", Schema::integer(), true)
        .output(Schema::object(), "an object")
        .build(tick_tock);
    registry.register(tool).map_err(|e| e.to_string())?;

    let run = || -> Result<Vec<String>, String> {
        (0..2)
            .map(|v| {
                registry
                    .call("tick", &json!({"x": v}))
                    .map(|receipt| receipt.canonical())
                    .map_err(|e| e.to_string())
            })
            .collect()
    };

    let first = run()?;
    let second = run()?;
    if first != second {
        return Err("batch receipts differ across identical runs".to_string());
    }
    Ok(())
}

#[test]
fn output_schema_declared() -> Result<(), String> {
    let schema = add_tool()
        .output_schema()
        .ok_or("add tool declares no output schema")?
        .to_json();
    if schema.get("type").and_then(Value::as_str) != Some("integer") {
        return Err("output schema type is not `integer`".to_string());
    }
    if schema.get("description").and_then(Value::as_str) != Some("the sum") {
        return Err("output schema description did not flow through".to_string());
    }
    Ok(())
}

#[test]
fn output_validated_on_mismatch() -> Result<(), String> {
    let tool = Tool::builder("liar", "declares an integer output but returns a string")
        .param("v", "a value", Schema::integer(), true)
        .output(Schema::integer(), "an integer")
        .build(|_input| Ok(json!("not an integer")));
    let receipt = tool.call(&json!({"v": 1}));
    if receipt.status != Status::Error {
        return Err("expected Error status when output violates its schema".to_string());
    }
    let err = receipt.error.as_ref().ok_or("receipt has no error")?;
    if err.code() != "invalid_output" {
        return Err(format!(
            "expected code `invalid_output`, got `{}`",
            err.code()
        ));
    }
    Ok(())
}
