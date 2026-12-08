//! # mandatum
//!
//! A small, runtime-agnostic library for building **tools that AI agents call**.
//!
//! An agent needs three things from every tool it can call, and it needs them in one place:
//!
//! 1. **A typed schema** — a JSON Schema for the tool's inputs and, when declared, its output, so
//!    the agent knows what to send and what it will get back without guessing.
//! 2. **A machine-readable error** — a stable `code` string, a human `message`, and, when the
//!    failure is about one field, a JSON-pointer `path` to it. The agent branches on the `code`,
//!    not on prose.
//! 3. **A deterministic receipt** — [`Tool::call`] returns a [`Receipt`] for every call (within the
//!    panic limits documented there). Its [`Receipt::canonical`] form and id are a function of
//!    the call's canonical content: tool name, input and outcome (output or error), never the
//!    time it ran. Identical canonical content gives a byte-identical canonical form and the
//!    same id; the full serialized receipt also carries `duration_ms`, which can differ between
//!    runs. Output whose canonical value differs gets a different id.
//!
//! ## Example
//!
//! ```
//! use mandatum::{codes, Schema, Tool, ToolError};
//! use serde_json::{json, Value};
//!
//! let add = Tool::builder("add", "Add two integers")
//!     .param("a", "the first addend", Schema::integer(), true)
//!     .param("b", "the second addend", Schema::integer(), true)
//!     .output(Schema::integer(), "the sum")
//!     .build(|input| {
//!         let a = input.get("a").and_then(Value::as_i64);
//!         let b = input.get("b").and_then(Value::as_i64);
//!         match (a, b) {
//!             (Some(a), Some(b)) => match a.checked_add(b) {
//!                 Some(sum) => Ok(json!(sum)),
//!                 None => Err(ToolError::new(
//!                     codes::INTEGER_RANGE,
//!                     "the sum does not fit a 64-bit signed integer",
//!                 )),
//!             },
//!             _ => Err(ToolError::new(
//!                 codes::INTEGER_RANGE,
//!                 "an addend is outside the 64-bit signed integer range",
//!             )),
//!         }
//!     });
//!
//! let receipt = add.call(&json!({"a": 2, "b": 3}));
//! assert_eq!(receipt.output.as_ref().and_then(Value::as_i64), Some(5));
//!
//! // A schema's `integer` kind admits any JSON integer, so range is the handler's job: an
//! // out-of-range or overflowing call becomes an error receipt instead of a silently coerced
//! // or wrapped sum.
//! let rejected = add.call(&json!({"a": 9223372036854775807_i64, "b": 1}));
//! assert_eq!(
//!     rejected.error.as_ref().map(ToolError::code),
//!     Some(codes::INTEGER_RANGE)
//! );
//! ```
//!
//! The library is deliberately **runtime-agnostic**: it has no opinion about which agent harness,
//! protocol, or model calls it. It depends on `serde`, `serde_json`, and `sha2`.
//!
//! ## Error-code vocabulary
//!
//! Errors are machine-readable: a [`ToolError`] carries a stable `code`, a human `message`, and,
//! when the failure is about one field, a JSON-pointer `path`. The full vocabulary of codes lives in [`codes`] — an agent should branch on
//! those constants, never on the message text.

#![deny(missing_docs)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// The JSON type of a [`Schema`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// JSON `null`.
    Null,
    /// JSON `true` / `false`.
    Boolean,
    /// A JSON integer (no fractional part).
    Integer,
    /// A JSON number (integer or float).
    Number,
    /// A JSON string.
    String,
    /// A JSON array.
    Array,
    /// A JSON object.
    Object,
}

impl Kind {
    /// The JSON Schema `type` string for this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Null => "null",
            Kind::Boolean => "boolean",
            Kind::Integer => "integer",
            Kind::Number => "number",
            Kind::String => "string",
            Kind::Array => "array",
            Kind::Object => "object",
        }
    }
}

/// A typed JSON Schema (a deliberately small subset) describing one value.
///
/// Build one with the constructors ([`Schema::integer`], [`Schema::object`], …) and refine it with
/// [`Schema::with_property`] and [`Schema::with_description`].
///
/// A schema parsed back through serde is held to the same rules as a constructed one: unknown
/// fields are rejected, and a `default` the schema's own validation would reject (see
/// [`Schema::with_default`]) is rejected at parse time instead of being accepted silently.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Schema {
    kind: Kind,
    description: Option<String>,
    properties: Vec<(String, Schema)>,
    required: Vec<String>,
    items: Option<Box<Schema>>,
    enum_values: Vec<Value>,
    default: Option<Value>,
}

impl Schema {
    /// A `null` schema.
    pub fn null() -> Self {
        Self::base(Kind::Null)
    }

    /// A `boolean` schema.
    pub fn boolean() -> Self {
        Self::base(Kind::Boolean)
    }

    /// An `integer` schema.
    pub fn integer() -> Self {
        Self::base(Kind::Integer)
    }

    /// A `number` schema.
    pub fn number() -> Self {
        Self::base(Kind::Number)
    }

    /// A `string` schema.
    pub fn string() -> Self {
        Self::base(Kind::String)
    }

    /// An `array` schema whose items match `items`.
    pub fn array_of(items: Schema) -> Self {
        Self {
            items: Some(Box::new(items)),
            ..Self::base(Kind::Array)
        }
    }

    /// An `object` schema with no properties yet.
    pub fn object() -> Self {
        Self::base(Kind::Object)
    }

    /// A `string` schema restricted to one of `values` (emitted as a JSON Schema `enum`).
    ///
    /// Each distinct value appears once, in declaration order: JSON Schema requires `enum`
    /// items to be unique, so duplicate values are emitted a single time.
    ///
    /// ```
    /// use mandatum::Schema;
    /// let schema = Schema::string_enum(&["red", "green"]);
    /// let json = schema.to_json();
    /// assert_eq!(json["type"], serde_json::json!("string"));
    /// assert_eq!(json["enum"], serde_json::json!(["red", "green"]));
    /// ```
    pub fn string_enum(values: &[&str]) -> Self {
        let mut enum_values: Vec<Value> = Vec::new();
        for value in values {
            let value = Value::String((*value).to_string());
            if !enum_values.contains(&value) {
                enum_values.push(value);
            }
        }
        Self {
            enum_values,
            ..Self::base(Kind::String)
        }
    }

    /// Attach a default value (emitted as the JSON Schema `default`).
    ///
    /// The default must itself satisfy this schema at the point of declaration: an advertised
    /// default is the example input an agent copies first, so a default the schema's own
    /// validation would reject is rejected here instead.
    ///
    /// # Panics
    ///
    /// Panics when `default` does not validate against this schema (wrong JSON type, outside
    /// the declared `enum` values, or missing a nested constraint).
    pub fn with_default(mut self, default: Value) -> Self {
        if let Err(err) = validate(&self, &default, "") {
            panic!("the default value {default} does not satisfy this schema: {err}");
        }
        self.default = Some(default);
        self
    }

    fn base(kind: Kind) -> Self {
        Self {
            kind,
            description: None,
            properties: Vec::new(),
            required: Vec::new(),
            items: None,
            enum_values: Vec::new(),
            default: None,
        }
    }

    /// Attach a human description (surfaced as the JSON Schema `description`).
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Add one property to an object schema.
    ///
    /// `required` marks the property as required; `description` becomes the property's schema
    /// description. A property carries its own [`Schema`], so object schemas nest.
    ///
    /// Declaring a property that already exists replaces the earlier declaration (last wins):
    /// the property keeps one schema and one required-flag, so the emitted schema and the
    /// enforced validation always describe the same single property.
    pub fn with_property(
        mut self,
        name: impl Into<String>,
        schema: Schema,
        required: bool,
        description: impl Into<String>,
    ) -> Self {
        let name = name.into();
        let schema = schema.with_description(description);
        self.properties
            .retain(|(existing, _)| existing.as_str() != name.as_str());
        self.required
            .retain(|existing| existing.as_str() != name.as_str());
        if required {
            self.required.push(name.clone());
        }
        self.properties.push((name, schema));
        self
    }

    /// The JSON kind.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The schema's description, if set.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Render this schema as a JSON Schema document (`serde_json::Value`).
    ///
    /// Object keys are emitted in sorted order at every depth, so the result is deterministic
    /// even when a dependency turns on `serde_json`'s `preserve_order` feature.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "type".to_string(),
            Value::String(self.kind.as_str().to_string()),
        );
        if let Some(description) = &self.description {
            map.insert(
                "description".to_string(),
                Value::String(description.clone()),
            );
        }
        if self.kind == Kind::Object {
            let mut properties = Map::new();
            for (name, schema) in &self.properties {
                properties.insert(name.clone(), schema.to_json());
            }
            map.insert("properties".to_string(), Value::Object(properties));
            if !self.required.is_empty() {
                let mut required: Vec<String> = self.required.clone();
                required.sort();
                let required: Vec<Value> = required.into_iter().map(Value::String).collect();
                map.insert("required".to_string(), Value::Array(required));
            }
        }
        if self.kind == Kind::Array {
            if let Some(items) = &self.items {
                map.insert("items".to_string(), items.to_json());
            }
        }
        if !self.enum_values.is_empty() {
            map.insert("enum".to_string(), Value::Array(self.enum_values.clone()));
        }
        if let Some(default) = &self.default {
            map.insert("default".to_string(), default.clone());
        }
        canonical_json(&Value::Object(map))
    }
}

/// Parsing a schema back through serde runs the same validation the builders enforce: the
/// declared `default` must satisfy the schema it is attached to (the same check
/// [`Schema::with_default`] performs, rejected here at parse time instead of panicking), and
/// unknown fields are rejected rather than ignored.
impl<'de> Deserialize<'de> for Schema {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            kind: Kind,
            description: Option<String>,
            properties: Vec<(String, Schema)>,
            required: Vec<String>,
            items: Option<Box<Schema>>,
            enum_values: Vec<Value>,
            default: Option<Value>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let schema = Self {
            kind: wire.kind,
            description: wire.description,
            properties: wire.properties,
            required: wire.required,
            items: wire.items,
            enum_values: wire.enum_values,
            default: wire.default,
        };
        if let Some(default) = &schema.default {
            if let Err(err) = validate(&schema, default, "") {
                return Err(serde::de::Error::custom(format!(
                    "the default value {default} does not satisfy this schema: {err}"
                )));
            }
        }
        Ok(schema)
    }
}

/// A machine-readable error: a stable `code`, a human `message`, and an optional JSON-pointer `path`.
///
/// Agents branch on [`ToolError::code`], never on the message. The `path`, when present, is a
/// JSON pointer (e.g. `/b`) to the field that caused the failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolError {
    code: String,
    message: String,
    path: Option<String>,
}

impl ToolError {
    /// Create an error with a machine-readable `code` and a human `message`.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            path: None,
        }
    }

    /// Attach a JSON-pointer path to the error (builder style).
    pub fn at(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// The stable machine-readable code.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The human-readable message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The JSON-pointer path, if set.
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.path {
            Some(path) => write!(f, "[{} @ {}] {}", self.code, path, self.message),
            None => write!(f, "[{}] {}", self.code, self.message),
        }
    }
}

impl std::error::Error for ToolError {}

/// The crate's stable, machine-readable error-code vocabulary.
///
/// An agent branches on these strings (via [`ToolError::code`]); they are additive and never change
/// meaning.
pub mod codes {
    /// The value's JSON type does not match the schema's [`Kind`](crate::Kind).
    pub const INVALID_TYPE: &str = "invalid_type";
    /// A required field is missing from the input object.
    pub const MISSING_FIELD: &str = "missing_field";
    /// The handler's output did not match the declared output schema.
    pub const INVALID_OUTPUT: &str = "invalid_output";
    /// No tool is registered under the requested name.
    pub const UNKNOWN_TOOL: &str = "unknown_tool";
    /// A tool with this name is already registered.
    pub const DUPLICATE_TOOL: &str = "duplicate_tool";
    /// A tool name is empty or uses characters outside ASCII letters, digits, `-` and `_`.
    pub const INVALID_TOOL: &str = "invalid_tool";
    /// A value is outside the schema's declared `enum` values.
    pub const INVALID_ENUM: &str = "invalid_enum";
    /// A handler-reported value is outside the range it accepts: the `add` examples report it
    /// when an addend or the sum leaves the 64-bit signed integer range.
    pub const INTEGER_RANGE: &str = "integer_range";
    /// The handler panicked during the call; the panic was caught and recorded.
    pub const HANDLER_PANIC: &str = "handler_panic";
}

/// The outcome status of a tool call, recorded on the [`Receipt`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The tool call succeeded.
    Ok,
    /// The tool call failed (see the receipt's `error`).
    Error,
}

/// A deterministic, content-addressed receipt of one tool call.
///
/// The [`Receipt::id`] is a stable hash of the call's *content* (`tool`, `status`, `input`,
/// `output`, `error`). Calls with identical canonical content produce identical ids regardless
/// of wall-clock time, of input key order, and of number spelling (`100`, `1e2` and `100.0` are
/// one value). It detects
/// changes to this content when the original id is retained. The hash is unkeyed.
/// Hosts that need authenticity must sign their receipts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Receipt {
    /// SHA-256 digest of this call’s content (lowercase hex).
    pub id: String,
    /// The tool name.
    pub tool: String,
    /// [`Status::Ok`] or [`Status::Error`].
    pub status: Status,
    /// The exact input that was sent.
    pub input: Value,
    /// The tool's output, present when `status` is [`Status::Ok`].
    pub output: Option<Value>,
    /// The tool's error, present when `status` is [`Status::Error`].
    pub error: Option<ToolError>,
    /// Wall-clock duration of the call, in milliseconds. **Not** part of the canonical form.
    ///
    /// When a receipt is parsed back from its canonical form (which omits this field), it
    /// defaults to `0`.
    #[serde(default)]
    pub duration_ms: u64,
}

impl Receipt {
    /// Build a receipt from a tool name, an input, and the handler's outcome.
    pub fn new(
        tool: String,
        input: Value,
        outcome: Result<Value, ToolError>,
        duration_ms: u64,
    ) -> Self {
        let (status, output, error) = match outcome {
            Ok(value) => (Status::Ok, Some(value), None),
            Err(err) => (Status::Error, None, Some(err)),
        };
        let id = Self::compute_id(&tool, status, &input, output.as_ref(), error.as_ref());
        Self {
            id,
            tool,
            status,
            input,
            output,
            error,
            duration_ms,
        }
    }

    /// The canonical, deterministic serialization of this receipt.
    ///
    /// Receipts with identical content (tool, input, outcome) yield byte-identical canonical
    /// strings: object keys are sorted at every
    /// depth and numbers use one spelling before serialising, so neither key order nor
    /// `1e2`-style respellings reach the bytes. The string parses back into a [`Receipt`]
    /// through the crate's public serde impl (duration defaults to `0`), keeping the
    /// distinction between an `ok` receipt that carries a JSON `null` output and an `error`
    /// receipt that carries none.
    pub fn canonical(&self) -> String {
        let value = canonical_json(&json_content(self));
        serde_json::to_string(&value).expect("receipt JSON value must serialize")
    }

    /// Check the receipt shape and whether its id matches its current content.
    ///
    /// This check excludes `duration_ms`. Anyone can recompute the unkeyed id.
    pub fn verify(&self) -> bool {
        let valid_shape = match self.status {
            Status::Ok => self.output.is_some() && self.error.is_none(),
            Status::Error => self.output.is_none() && self.error.is_some(),
        };
        valid_shape
            && self.id
                == Self::compute_id(
                    &self.tool,
                    self.status,
                    &self.input,
                    self.output.as_ref(),
                    self.error.as_ref(),
                )
    }

    fn compute_id(
        tool: &str,
        status: Status,
        input: &Value,
        output: Option<&Value>,
        error: Option<&ToolError>,
    ) -> String {
        let content = canonical_json(&json!({
            "tool": tool,
            "status": status,
            "input": input,
            "output": output,
            "error": error,
        }));
        let bytes = serde_json::to_vec(&content).expect("receipt content must serialize");
        format!("{:x}", Sha256::digest(bytes))
    }
}

fn json_content(receipt: &Receipt) -> Value {
    json!({
        "id": receipt.id,
        "tool": receipt.tool,
        "status": receipt.status,
        "input": receipt.input,
        "output": receipt.output,
        "error": receipt.error,
    })
}

/// A canonical copy of a JSON value for receipt ids and canonical forms: object keys in
/// sorted order at every depth, numbers in one spelling.
///
/// Sorting here — rather than trusting `serde_json`'s map order — keeps ids independent of the
/// dependency graph: the `preserve_order` feature of `serde_json`, switched on by any crate in
/// the build, would otherwise reorder every map and change every id. That case is checked by
/// a separate crate that enables the feature; the crate itself declares no cargo features.
fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .iter()
                .map(|(key, value)| (key.clone(), canonical_json(value)))
                .collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        Value::Number(number) => match canonical_number(number) {
            Some(canonical) => Value::Number(canonical),
            None => value.clone(),
        },
        value => value.clone(),
    }
}

/// The one spelling of a number in canonical form.
///
/// Integers keep their exact integer form; a float with no fractional part inside the
/// exactly-representable signed range collapses to that integer (`1e2` and `100.0` become
/// `100`, `-0.0` becomes `0`); other floats keep their float spelling. Returns `None` to keep
/// the number as it is.
fn canonical_number(number: &serde_json::Number) -> Option<serde_json::Number> {
    if number.is_i64() || number.is_u64() {
        return None;
    }
    let float = number.as_f64()?;
    if float == float.trunc() && float.abs() < 9_223_372_036_854_775_808.0 {
        return Some((float as i64).into());
    }
    None
}

/// Parsing a receipt back through serde re-imposes the receipt's own invariants: an `ok`
/// receipt always carries its output — so a JSON `null` output deserializes to
/// `Some(Value::Null)`, not `None` — and an `error` receipt always carries its error and no
/// output. That keeps a canonical string a faithful, replayable record of the call.
impl<'de> Deserialize<'de> for Receipt {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            id: String,
            tool: String,
            status: Status,
            input: Value,
            #[serde(default)]
            output: Option<Value>,
            #[serde(default)]
            error: Option<ToolError>,
            #[serde(default)]
            duration_ms: u64,
        }
        let wire = Wire::deserialize(deserializer)?;
        let output = match wire.status {
            Status::Ok if wire.error.is_none() => Some(wire.output.unwrap_or(Value::Null)),
            Status::Error if wire.output.is_none() && wire.error.is_some() => None,
            Status::Ok => return Err(serde::de::Error::custom("ok receipt cannot carry an error")),
            Status::Error if wire.error.is_none() => {
                return Err(serde::de::Error::custom("error receipt requires an error"));
            }
            Status::Error => {
                return Err(serde::de::Error::custom(
                    "error receipt cannot carry an output",
                ));
            }
        };
        let receipt = Self {
            id: wire.id,
            tool: wire.tool,
            status: wire.status,
            input: wire.input,
            output,
            error: wire.error,
            duration_ms: wire.duration_ms,
        };
        if !receipt.verify() {
            return Err(serde::de::Error::custom(
                "receipt id does not match its content",
            ));
        }
        Ok(receipt)
    }
}

/// Validate `value` against `schema`, returning a machine-readable error at `path` (a JSON pointer).
///
/// When several fields fail at once, the reported error is independent of declaration order:
/// missing required fields and invalid properties are checked in lexicographic order.
fn validate(schema: &Schema, value: &Value, path: &str) -> Result<(), ToolError> {
    let kind = schema.kind();
    let matches = match kind {
        Kind::Null => value.is_null(),
        Kind::Boolean => value.is_boolean(),
        Kind::Integer => value.is_i64() || value.is_u64(),
        Kind::Number => value.is_number(),
        Kind::String => value.is_string(),
        Kind::Array => value.is_array(),
        Kind::Object => value.is_object(),
    };
    if !matches {
        return Err(ToolError::new(
            codes::INVALID_TYPE,
            format!("expected {} but got {}", kind.as_str(), type_name(value)),
        )
        .at(path));
    }
    if !schema.enum_values.is_empty() && !schema.enum_values.contains(value) {
        return Err(ToolError::new(
            codes::INVALID_ENUM,
            "value is outside the schema's declared enum values".to_string(),
        )
        .at(path));
    }
    match kind {
        Kind::Object => {
            let object = value.as_object().expect("object-ness checked above");
            let mut required: Vec<&String> = schema.required.iter().collect();
            required.sort();
            for required in required {
                if !object.contains_key(required.as_str()) {
                    return Err(ToolError::new(
                        codes::MISSING_FIELD,
                        format!("missing required field `{required}`"),
                    )
                    .at(join_path(path, required)));
                }
            }
            let mut properties: Vec<&(String, Schema)> = schema.properties.iter().collect();
            properties.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, sub_schema) in properties {
                if let Some(sub_value) = object.get(name.as_str()) {
                    validate(sub_schema, sub_value, &join_path(path, name))?;
                }
            }
        }
        Kind::Array => {
            if let Some(items) = schema.items.as_deref() {
                if let Some(array) = value.as_array() {
                    for (index, item) in array.iter().enumerate() {
                        validate(items, item, &format!("{path}/{index}"))?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validate handler output against the declared output schema.
///
/// Enforcement is skipped only when no output schema is declared. A declared output of kind
/// [`Kind::Null`] is enforced like any other kind — the handler must return JSON `null` — and
/// a mismatch becomes an `invalid_output` error.
fn validate_output(schema: &Schema, output: &Value) -> Result<(), ToolError> {
    validate(schema, output, "").map_err(|err| match err.path() {
        Some(path) => ToolError::new(codes::INVALID_OUTPUT, err.message().to_string()).at(path),
        None => ToolError::new(codes::INVALID_OUTPUT, err.message().to_string()),
    })
}

/// The human name of a value's JSON type, used in `invalid_type` messages.
fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                "integer"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Escape a JSON-pointer reference token per RFC 6901 (`~` → `~0`, then `/` → `~1`).
fn escape_pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

/// Append `key` to a JSON-pointer `base`, producing a valid RFC 6901 pointer segment.
fn join_path(base: &str, key: &str) -> String {
    let key = escape_pointer_token(key);
    if base.is_empty() {
        format!("/{key}")
    } else {
        format!("{base}/{key}")
    }
}

/// The largest panic message recorded on a receipt, including its `the handler panicked:` prefix.
const PANIC_MESSAGE_CAP: usize = 256;

/// The message recorded for a caught panic payload.
///
/// Panic text is whatever the handler printed — it can quote internal paths, secrets or
/// instructions — so it is recorded bounded (to [`PANIC_MESSAGE_CAP`] bytes, cut at the cap)
/// with control characters and the invisible characters of [`is_format_char`] stripped: no
/// newlines, no terminal escape sequences, no hidden or reordered text.
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    let text = if let Some(message) = payload.downcast_ref::<&str>() {
        Some((*message).to_string())
    } else {
        payload.downcast_ref::<String>().cloned()
    };
    let Some(text) = text else {
        return "the handler panicked".to_string();
    };
    let mut message = String::from("the handler panicked: ");
    for c in text.chars() {
        if c.is_control() || is_format_char(c) {
            continue;
        }
        if message.len() + c.len_utf8() > PANIC_MESSAGE_CAP {
            break;
        }
        message.push(c);
    }
    message
}

/// Invisible characters stripped from recorded panic text: every Unicode 16.0 format
/// character (general category `Cf`, which includes the bidi controls, zero-width marks, the
/// byte-order mark and the Tag block U+E0000-E007F), the line and paragraph separators
/// (`Zl`, `Zp`), and every variation selector (U+180B-180D, U+180F, U+FE00-FE0F,
/// U+E0100-E01EF). With `char::is_control` (`Cc`) this covers characters that can break lines,
/// reorder text or carry text a human reader does not see, but it is not a complete list of
/// invisible code points: blank-rendering letters (Hangul fillers, U+034F, U+17B4, U+2800) and
/// private-use characters are kept.
fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Convert a caught panic payload into a `handler_panic` error.
///
/// The payload is dropped inside a second `catch_unwind`: the first one has already returned,
/// so a panic payload destructor that panics would otherwise unwind out of [`Tool::call`] and
/// the call would not return its receipt.
fn handler_panic_error(payload: Box<dyn std::any::Any + Send>) -> ToolError {
    let message = panic_message(&payload);
    if let Err(nested) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload))) {
        // The nested payload's destructor could panic too; leak it rather than drop it
        // outside a guard.
        std::mem::forget(nested);
    }
    ToolError::new(codes::HANDLER_PANIC, message)
}

/// A tool handler: takes the raw input [`Value`] and returns the output or a [`ToolError`].
type Handler = Box<dyn Fn(&Value) -> Result<Value, ToolError> + Send + Sync>;

/// A callable tool: a name, a description, a typed input schema, an optional output schema, and a handler.
pub struct Tool {
    name: String,
    description: String,
    input: Schema,
    output: Option<Schema>,
    handler: Handler,
}

impl std::fmt::Debug for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tool")
            .field("name", &self.name)
            .field("description", &self.description)
            .field("input", &self.input)
            .field("output", &self.output)
            .finish_non_exhaustive()
    }
}

impl Tool {
    /// Start building a tool with a `name` and a `description`.
    ///
    /// The name is validated when the tool is registered (see [`Registry::register`]): it must
    /// be non-empty ASCII letters, digits, `-` or `_`.
    pub fn builder(name: impl Into<String>, description: impl Into<String>) -> ToolBuilder {
        ToolBuilder::new(name.into(), description.into())
    }

    /// The tool's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The tool's description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The tool's input schema.
    pub fn input_schema(&self) -> &Schema {
        &self.input
    }

    /// The tool's declared output schema, if any.
    ///
    /// `None` when no output schema was declared: the handler's output is then accepted as-is.
    /// A declared [`Schema::null()`] output is enforced like any other schema — the handler
    /// must return JSON `null`.
    pub fn output_schema(&self) -> Option<&Schema> {
        self.output.as_ref()
    }

    /// Call the tool and record a [`Receipt`].
    ///
    /// The input is validated against the input schema first, then the handler's output is
    /// validated against the declared output schema (when one is declared). A validation
    /// failure is recorded as `status: Error` with a machine-readable error (code + path), not
    /// propagated.
    ///
    /// The call returns a receipt even when the handler panics: the panic is caught and
    /// recorded as an `error` receipt with the [`codes::HANDLER_PANIC`] code, so one
    /// misbehaving tool cannot unwind through the caller's dispatch loop. This holds in a
    /// `panic = "unwind"` build (the default) and extends to a panic payload whose destructor
    /// panics: the payload is dropped inside a second `catch_unwind`, so it cannot unwind out
    /// of the call. Two limits remain, set by Rust itself rather than this crate: a
    /// `panic = "abort"` build stops at the panic with no receipt, and a panic during
    /// unwinding (a destructor that panics while another panic is already unwinding) aborts
    /// the process, as does a stack overflow.
    ///
    /// Two things about a caught panic are worth knowing when the receipt is what a model
    /// reads. The panic's message is recorded bounded (256 bytes, cut at the cap) and stripped
    /// of control characters, Unicode format characters (including the Tag block), line and
    /// paragraph separators, and all variation selectors. And because the handler runs inside
    /// [`std::panic::AssertUnwindSafe`], unwind safety is asserted on the handler author's
    /// behalf: shared state a panicking handler leaves poisoned (a mutex it locked, for
    /// example) is not repaired, and calls that go through the same state may keep failing for
    /// the life of the process.
    pub fn call(&self, input: &Value) -> Receipt {
        let started = std::time::Instant::now();
        let outcome = match validate(&self.input, input, "") {
            Ok(()) => {
                let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    (self.handler)(input)
                }))
                .unwrap_or_else(|payload| Err(handler_panic_error(payload)));
                match handled {
                    Ok(output) => match &self.output {
                        Some(schema) => validate_output(schema, &output).map(|()| output),
                        None => Ok(output),
                    },
                    Err(err) => Err(err),
                }
            }
            Err(err) => Err(err),
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        Receipt::new(self.name.clone(), input.clone(), outcome, duration_ms)
    }
}

/// Builder returned by [`Tool::builder`].
pub struct ToolBuilder {
    name: String,
    description: String,
    input: Schema,
    output: Option<Schema>,
}

impl ToolBuilder {
    fn new(name: String, description: String) -> Self {
        Self {
            name,
            description,
            input: Schema::object(),
            output: None,
        }
    }

    /// Add an input parameter (a property of the input object schema).
    pub fn param(mut self, name: &str, description: &str, schema: Schema, required: bool) -> Self {
        self.input = self
            .input
            .with_property(name, schema, required, description);
        self
    }

    /// Declare the output schema.
    ///
    /// Every declared kind is enforced: [`Schema::null()`] declares a JSON `null` output (the
    /// handler must return `null`), just as [`Schema::integer()`] declares an integer. A tool
    /// built without this call declares no output schema and accepts any handler output.
    pub fn output(mut self, schema: Schema, description: &str) -> Self {
        self.output = Some(schema.with_description(description));
        self
    }

    /// Finish the tool with its handler. The handler receives the raw input [`Value`] and returns
    /// the output [`Value`] or a [`ToolError`].
    pub fn build<F>(self, handler: F) -> Tool
    where
        F: Fn(&Value) -> Result<Value, ToolError> + Send + Sync + 'static,
    {
        Tool {
            name: self.name,
            description: self.description,
            input: self.input,
            output: self.output,
            handler: Box::new(handler),
        }
    }
}

/// Tool names are dispatched by string and shown to agents, so registration accepts only a
/// stated charset: non-empty, ASCII letters, digits, `-` and `_`. Whitespace, control
/// characters, newlines and homoglyphs from other scripts are rejected.
fn is_valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// A deterministic registry of tools, dispatched by name.
///
/// Tools are stored in a `BTreeMap`, so [`Registry::names`] is sorted and iteration order is stable.
#[derive(Default)]
pub struct Registry {
    tools: BTreeMap<String, Tool>,
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool. Fails with a machine-readable error if the name is invalid (empty, or
    /// outside ASCII letters, digits, `-` and `_`) or already taken.
    pub fn register(&mut self, tool: Tool) -> Result<(), ToolError> {
        if !is_valid_tool_name(tool.name()) {
            return Err(ToolError::new(
                codes::INVALID_TOOL,
                "a tool name must be non-empty and use only ASCII letters, digits, `-` or `_`",
            ));
        }
        if self.tools.contains_key(tool.name()) {
            return Err(ToolError::new(
                codes::DUPLICATE_TOOL,
                "a tool with this name is already registered",
            ));
        }
        self.tools.insert(tool.name().to_string(), tool);
        Ok(())
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }

    /// All registered tool names, in sorted order.
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Dispatch a call to the named tool, returning its [`Receipt`].
    ///
    /// Returns a machine-readable `unknown_tool` error if no such tool is registered.
    pub fn call(&self, name: &str, input: &Value) -> Result<Receipt, ToolError> {
        match self.tools.get(name) {
            Some(tool) => Ok(tool.call(input)),
            None => Err(ToolError::new(
                codes::UNKNOWN_TOOL,
                "no tool is registered under this name",
            )),
        }
    }
}

/// Compiles and runs the README's code blocks as doctests, so the quickstart cannot drift from the API.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;

#[cfg(test)]
mod tests {
    use super::*;

    /// `verify` rejects an invalid shape even when the id matches the content.
    #[test]
    fn verify_rejects_invalid_shape_with_matching_id() {
        let input = json!({"amount": 1});
        let error_without_error = Receipt {
            id: Receipt::compute_id("pay", Status::Error, &input, None, None),
            tool: "pay".into(),
            status: Status::Error,
            input: input.clone(),
            output: None,
            error: None,
            duration_ms: 0,
        };
        assert!(!error_without_error.verify());

        let ok_without_output = Receipt {
            id: Receipt::compute_id("pay", Status::Ok, &input, None, None),
            tool: "pay".into(),
            status: Status::Ok,
            input,
            output: None,
            error: None,
            duration_ms: 0,
        };
        assert!(!ok_without_output.verify());
    }
}
