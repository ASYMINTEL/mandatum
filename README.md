# mandatum

A small Rust library for building **tools that AI agents call**.

Every tool built with it gives the calling agent three things in one place:

- **A typed schema.** Inputs are described as JSON Schema, and so is the output when the tool declares an output schema, so the agent knows what to send and what comes back.
- **A machine-readable error.** Each failure has a stable `code` and a human `message`, plus a JSON-pointer `path` to the field at fault when the failure is about one field (input and output validation; a handler can attach one with `ToolError::at`). Agents branch on the code, never on the text.
- **A deterministic receipt.** `Tool::call` returns a `Receipt` for every call, within the panic limits below. Its canonical form (`Receipt::canonical`) and `id` are a function of the call's canonical content (tool name, input, and the output or error), never of the time it ran. Identical canonical content gives a byte-identical canonical form and the same `id`; the full serialized receipt also carries `duration_ms`, which can differ between runs. Output whose canonical value differs gets a different `id`.

`Tool::call` returns a receipt for invalid input, for output that breaks the declared schema, and for a panicking handler, so one misbehaving tool cannot unwind into the caller's dispatch loop. The panic guarantee holds within a `panic = "unwind"` build (the default) and covers a panic payload destructor that panics: the payload is dropped inside a second `catch_unwind`. Two limits are Rust semantics, not library behavior: a build with `panic = "abort"` stops at the panic with no receipt, and a panic during unwinding (a destructor that panics while another panic is unwinding) aborts the process, as does a stack overflow. A caught panic's message is recorded bounded (256 bytes, cut at the cap) and stripped of control characters (`Cc`), every Unicode 16.0 format character (`Cf`, including bidi controls, zero-width marks and the Tag block U+E0000-E007F), line and paragraph separators, and every variation selector (U+180B-180D, U+180F, U+FE00-FE0F, U+E0100-E01EF). Blank-rendering letters and private-use characters are not stripped. If that destructor panics, the second panic's own payload is leaked rather than dropped, so it cannot unwind out of the call either.

The library has no opinion about which agent harness, protocol or model calls it. Its dependencies are `serde`, `serde_json`, and `sha2`.

## Quickstart

```toml
[dependencies]
mandatum = "0.1"
serde_json = "1"
```

Define a typed tool, call it, read the receipt, and handle a rejected call:

```rust
use mandatum::{codes, Schema, Status, Tool, ToolError};
use serde_json::{json, Value};

let convert = Tool::builder("convert_temperature", "Convert a temperature between units")
    .param("value", "the temperature to convert", Schema::number(), true)
    .param("to", "the target unit", Schema::string_enum(&["celsius", "fahrenheit"]), true)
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

// The schema an agent reads before calling.
let schema = convert.input_schema().to_json();
assert_eq!(schema["required"], json!(["to", "value"]));

// A valid call returns an ok receipt.
let receipt = convert.call(&json!({"value": 100, "to": "fahrenheit"}));
assert_eq!(receipt.status, Status::Ok);
assert_eq!(receipt.output.as_ref().and_then(Value::as_f64), Some(212.0));

// The same input to a deterministic handler produces the same canonical form and id.
let again = convert.call(&json!({"value": 100, "to": "fahrenheit"}));
assert_eq!(receipt.canonical(), again.canonical());

// A bad call is an error receipt with a stable code and a path.
let rejected = convert.call(&json!({"value": 100, "to": "kelvin"}));
assert_eq!(rejected.status, Status::Error);
let error = rejected.error.as_ref().unwrap();
assert_eq!(error.code(), codes::INVALID_ENUM);
assert_eq!(error.path(), Some("/to"));
```

The same code is in `examples/quickstart.rs`. `cargo run --example quickstart` prints:

```text
input schema:
{"properties":{"to":{"description":"the target unit","enum":["celsius","fahrenheit"],"type":"string"},"value":{"description":"the temperature to convert","type":"number"}},"required":["to","value"],"type":"object"}

receipt:
{"error":null,"id":"bdeeee84e4d8d1bc8e7b78dc7278014b09b4078daf84be9cbc3399225a91d8e9","input":{"to":"fahrenheit","value":100},"output":212,"status":"ok","tool":"convert_temperature"}

rejected: [invalid_enum @ /to] value is outside the schema's declared enum values
```

To serve several tools, put them in a `Registry` and dispatch by name with `registry.call(name, &input)`. Names are kept sorted, so listing order is stable.

## Error codes

The constants live in `mandatum::codes`. Codes are only ever added; an existing code never changes meaning.

| Code | Constant | Meaning |
|---|---|---|
| `invalid_type` | `INVALID_TYPE` | The value's JSON type does not match the schema. |
| `missing_field` | `MISSING_FIELD` | A required field is missing from the input object. |
| `invalid_enum` | `INVALID_ENUM` | The value is not one of the schema's declared `enum` values. |
| `integer_range` | `INTEGER_RANGE` | A handler value is outside the range it accepts (the `add` examples: the 64-bit signed integer range). |
| `invalid_output` | `INVALID_OUTPUT` | The handler's output does not match the declared output schema. |
| `handler_panic` | `HANDLER_PANIC` | The handler panicked. The panic was caught and recorded. |
| `unknown_tool` | `UNKNOWN_TOOL` | No tool is registered under the requested name. |
| `duplicate_tool` | `DUPLICATE_TOOL` | A tool with this name is already registered. |
| `invalid_tool` | `INVALID_TOOL` | The tool name is empty or uses characters outside ASCII letters, digits, `-` and `_`. |

## Notes

- The receipt `id` is a lowercase hex SHA-256 digest of the call’s content. Deserialization checks the id, and `Receipt::verify()` checks it in memory. The check detects tampering or accidental mismatch when the original id is retained. Anyone can recompute the unkeyed digest. Hosts that need authenticity must sign receipts.
- `duration_ms` is recorded on the receipt but left out of the canonical form, so timing never changes the `id`.
- Input validation accepts undeclared properties, and they are part of the hashed input. Two calls that differ only in an undeclared field get different ids, so the `id` identifies a call's content; it is not a replay or deduplication guard. Hosts that need one must key it on the declared fields themselves.
- Canonical forms and ids depend only on the call’s *values*: object keys are sorted at every depth and numbers use one spelling (`100`, `1e2` and `100.0` hash identically). The crate does this itself, so no dependency turning on serde_json’s `preserve_order` feature can change an id.
- The schema support is a deliberately small subset of JSON Schema: types, object properties, `required`, array `items`, string `enum`, `description` and `default`. A `default` that fails its own schema is rejected at declaration and when a schema is parsed back.

## License

MIT. See [LICENSE](LICENSE).
