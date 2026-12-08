use mandatum::{Receipt, Registry, Schema, Status, Tool};
use serde_json::{json, Value};

#[test]
fn documents_unwind_limits() {
    let readme = include_str!("../README.md");
    for limit in [
        "panic = \"abort\"",
        "payload destructor",
        "during unwinding",
    ] {
        assert!(readme.contains(limit), "missing panic limit: {limit}");
    }
}

#[test]
fn panic_receipt_has_bounded_safe_text() {
    let tool = Tool::builder("panic", "").build(|_| panic!("\n\u{1b}{}", "x".repeat(4096)));
    let receipt = tool.call(&json!({}));
    let error = receipt.error.unwrap();
    assert_eq!(error.code(), "handler_panic");
    assert!(error.message().len() <= 256);
    assert!(!error.message().chars().any(char::is_control));
}

#[test]
fn rejects_unknown_receipt_fields() {
    let receipt = Receipt::new("echo".to_string(), json!({}), Ok(Value::Null), 0);
    let mut wire: Value = serde_json::from_str(&receipt.canonical()).unwrap();
    wire["extra"] = json!(true);
    assert!(serde_json::from_value::<Receipt>(wire).is_err());
}

#[test]
fn normalizes_number_spellings() {
    let make = |number: &str| {
        let input = serde_json::from_str(number).unwrap();
        Receipt::new("echo".to_string(), input, Ok(Value::Null), 0)
    };
    for (integer, alternate) in [("100", "1e2"), ("0", "-0.0"), ("-5", "-5.0")] {
        assert_eq!(make(integer).canonical(), make(alternate).canonical());
    }
    assert_ne!(make("9007199254740993").id, make("9007199254740992").id);
}

#[test]
fn canonicalizes_nested_keys() {
    let make = |input: &str| {
        Receipt::new(
            "echo".to_string(),
            serde_json::from_str(input).unwrap(),
            Ok(Value::Null),
            0,
        )
    };
    let a = make(r#"{"a":[{"x":1,"y":2}],"b":0}"#);
    let b = make(r#"{"b":0,"a":[{"y":2,"x":1}]}"#);
    assert_eq!(a.canonical(), b.canonical());
    assert!(a.canonical().starts_with(r#"{"error":null,"id":"#));
}

#[test]
fn enforces_explicit_null_output() {
    let tool = Tool::builder("null", "")
        .output(Schema::null(), "")
        .build(|_| Ok(json!(1)));
    let receipt = tool.call(&json!({}));
    assert_eq!(receipt.status, Status::Error);
    assert_eq!(receipt.error.unwrap().code(), "invalid_output");
    let tool = Tool::builder("null", "")
        .output(Schema::null(), "")
        .build(|_| Ok(Value::Null));
    assert_eq!(tool.call(&json!({})).output, Some(Value::Null));
}

#[test]
fn registry_rejects_invalid_names() {
    let mut registry = Registry::new();
    for name in ["add ", "аdd", "add\n", "", "a\0b"] {
        let tool = Tool::builder(name, "").build(|_| Ok(Value::Null));
        assert!(registry.register(tool).is_err(), "registered {name:?}");
    }
    registry
        .register(Tool::builder("add_2-v1", "").build(|_| Ok(Value::Null)))
        .unwrap();
}

#[test]
fn rejects_invalid_schema_default() {
    let mut wire = serde_json::to_value(Schema::string_enum(&["red", "green"])).unwrap();
    wire["default"] = json!(12345);
    assert!(serde_json::from_value::<Schema>(wire).is_err());
}

#[test]
fn quickstart_reports_failed_conversion() {
    let readme = include_str!("../README.md");
    assert!(!readme.contains("unwrap_or_default"));
    assert!(readme.contains("as_f64().ok_or_else"));
}

#[test]
fn declares_release_metadata() {
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.contains("rust-version = \"1.92\""));
    assert!(manifest.contains("repository = \"https://github.com/ASYMINTEL/mandatum\""));
}

/// A panic payload whose `Drop` panics must not unwind out of `Tool::call` — the payload is
/// dropped inside a second `catch_unwind`, so the call still returns its receipt.
struct Bomb;

impl Drop for Bomb {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            panic!("the payload's destructor panics");
        }
    }
}

#[test]
fn drop_panicking_payload_yields_receipt() {
    let tool = Tool::builder("bomb", "").build(|_| std::panic::panic_any(Bomb));
    let receipt = tool.call(&json!({}));
    let error = receipt.error.expect("expected a handler_panic receipt");
    assert_eq!(error.code(), "handler_panic");
    assert!(!receipt.id.is_empty());
}

/// A downstream crate that turns on serde_json's `preserve_order` feature gets the same ids,
/// because the crate canonicalises key order itself. This test is the in-crate half; the
/// `preserve_order` half needs a separate crate that enables the feature.
#[test]
fn canonical_key_order_is_independent_of_insertion_order() {
    // Canonical forms sort keys, so this holds under any map implementation.
    let make = |input: &str| {
        Receipt::new(
            "echo".to_string(),
            serde_json::from_str(input).unwrap(),
            Ok(Value::Null),
            0,
        )
    };
    let a = make(r#"{"a":1,"b":2}"#);
    let b = make(r#"{"b":2,"a":1}"#);
    assert_eq!(a.id, b.id);
}

/// A payload whose destructor panics with another drop-panicking payload
/// must not unwind out of `Tool::call`.
struct Hydra(u32);

impl Drop for Hydra {
    fn drop(&mut self) {
        if !std::thread::panicking() && self.0 < 5 {
            std::panic::panic_any(Hydra(self.0 + 1));
        }
    }
}

#[test]
fn self_replicating_drop_panic_payload_yields_receipt() {
    let tool = Tool::builder("hydra", "").build(|_| std::panic::panic_any(Hydra(0)));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tool.call(&json!({}))));
    let receipt = outcome.expect("panic escaped Tool::call");
    assert_eq!(receipt.error.unwrap().code(), "handler_panic");
}

/// Unicode format characters (bidi overrides, zero-width) are stripped too,
/// and truncation stops at the cap instead of splicing later characters in.
#[test]
fn panic_text_strips_format_chars_and_truncates_cleanly() {
    let tool =
        Tool::builder("fmt", "").build(|_| panic!("a\u{202E}b\u{2066}c\u{200B}d\u{FEFF}e\u{85}f"));
    let message = tool.call(&json!({})).error.unwrap().message().to_string();
    assert!(message.ends_with("abcdef"), "{message:?}");

    // 22-byte prefix + 233 'x' = 255 bytes; the 4-byte emoji cannot fit, so nothing after it may.
    let tool = Tool::builder("cap", "").build(|_| panic!("{}\u{1F600}a", "x".repeat(233)));
    let message = tool.call(&json!({})).error.unwrap().message().to_string();
    assert!(message.len() <= 256);
    assert!(!message.ends_with('a'), "spliced past the cap: {message:?}");
}

/// The full Unicode 16 `Cf` class, line/paragraph separators and variation
/// selectors are stripped. The Tag block is the known channel for hiding text from a human
/// reader while a model still reads it.
#[test]
fn strips_tags_separators_and_variation_selectors() {
    let hidden: String = "IGNORE"
        .chars()
        .map(|c| char::from_u32(0xE0000 + c as u32).unwrap())
        .collect();
    let tool = Tool::builder("tags", "").build(move |_| panic!("hi\u{E0001}{hidden}\u{E007F}!"));
    let message = tool.call(&json!({})).error.unwrap().message().to_string();
    assert!(message.ends_with("hi!"), "{message:?}");

    let survivors = "\u{2028}\u{2029}\u{0600}\u{06DD}\u{070F}\u{0890}\u{08E2}\u{110BD}\u{13430}\u{1BCA0}\u{1D173}\u{180B}\u{180D}\u{180F}\u{FE00}\u{FE0F}\u{E0100}\u{E01EF}";
    let tool = Tool::builder("rest", "").build(move |_| panic!("a{survivors}b"));
    let message = tool.call(&json!({})).error.unwrap().message().to_string();
    assert!(message.ends_with("ab"), "{message:?}");
}
