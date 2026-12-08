//! Quickstart: one typed tool, its schema, a good call, its receipt, and a rejected call.
//!
//! Run with `cargo run --example quickstart`.

use mandatum::{codes, Schema, Status, Tool, ToolError};
use serde_json::{json, Value};

fn main() {
    // 1. A typed tool: inputs and output carry a JSON Schema.
    let convert = Tool::builder("convert_temperature", "Convert a temperature between units")
        .param(
            "value",
            "the temperature to convert",
            Schema::number(),
            true,
        )
        .param(
            "to",
            "the target unit",
            Schema::string_enum(&["celsius", "fahrenheit"]),
            true,
        )
        .output(Schema::number(), "the converted temperature")
        .build(|input| {
            let value = input["value"].as_f64().ok_or_else(|| {
                ToolError::new(codes::INVALID_TYPE, "value must be a JSON number")
            })?;
            let converted = match input["to"].as_str() {
                Some("fahrenheit") => value * 9.0 / 5.0 + 32.0,
                _ => (value - 32.0) * 5.0 / 9.0,
            };
            Ok(json!(converted))
        });

    // 2. The schema an agent reads before it calls the tool.
    println!("input schema:\n{}\n", convert.input_schema().to_json());

    // 3. A valid call returns an ok receipt. Its canonical form is deterministic.
    let receipt = convert.call(&json!({"value": 100, "to": "fahrenheit"}));
    assert_eq!(receipt.status, Status::Ok);
    assert_eq!(receipt.output.as_ref().and_then(Value::as_f64), Some(212.0));
    println!("receipt:\n{}\n", receipt.canonical());

    // 4. A bad call is not an exception: it is an error receipt with a stable code and a path.
    let rejected = convert.call(&json!({"value": 100, "to": "kelvin"}));
    let error = rejected
        .error
        .as_ref()
        .expect("an error receipt carries its error");
    assert_eq!(error.code(), codes::INVALID_ENUM);
    assert_eq!(error.path(), Some("/to"));
    println!("rejected: {error}");
}
