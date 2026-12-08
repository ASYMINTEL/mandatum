//! Smoke tests: a typed tool call produces the right output, and the registry dispatches by name.

use mandatum::{codes, Registry, Schema, Tool, ToolError};
use serde_json::{json, Value};

fn add_tool() -> Tool {
    Tool::builder("add", "Add two integers")
        .param("a", "the first addend", Schema::integer(), true)
        .param("b", "the second addend", Schema::integer(), true)
        .output(Schema::integer(), "the sum")
        .build(|input| {
            let a = input.get("a").and_then(Value::as_i64);
            let b = input.get("b").and_then(Value::as_i64);
            match (a, b) {
                (Some(a), Some(b)) => match a.checked_add(b) {
                    Some(sum) => Ok(json!(sum)),
                    None => Err(ToolError::new(
                        codes::INTEGER_RANGE,
                        "the sum does not fit a 64-bit signed integer",
                    )),
                },
                _ => Err(ToolError::new(
                    codes::INTEGER_RANGE,
                    "an addend is outside the 64-bit signed integer range",
                )),
            }
        })
}

#[test]
fn smoke_add_produces_sum() {
    let receipt = add_tool().call(&json!({"a": 1, "b": 2}));
    assert_eq!(receipt.output.as_ref().and_then(Value::as_i64), Some(3));
    assert_eq!(receipt.tool, "add");
    assert!(!receipt.id.is_empty());
}

#[test]
fn registry_registers_and_dispatches() {
    let mut registry = Registry::new();
    registry
        .register(
            Tool::builder("echo", "echo the input")
                .param("v", "a value", Schema::integer(), true)
                .output(Schema::object(), "the input, echoed")
                .build(|input| Ok(input.clone())),
        )
        .unwrap();
    assert!(registry.get("echo").is_some());
    assert_eq!(registry.names(), vec!["echo".to_string()]);
    let receipt = registry.call("echo", &json!({"v": 7})).unwrap();
    assert_eq!(
        receipt
            .output
            .as_ref()
            .and_then(|out| out.get("v"))
            .and_then(Value::as_i64),
        Some(7)
    );
}

#[test]
fn add_rejects_out_of_range_and_overflow() {
    for a in [json!(u64::MAX), json!(i64::MAX)] {
        let receipt = add_tool().call(&json!({"a": a, "b": 1}));
        assert_eq!(
            receipt.error.as_ref().map(|error| error.code()),
            Some("integer_range")
        );
    }
}
