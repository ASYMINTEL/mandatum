use mandatum::Receipt;
use serde_json::{json, Value};

fn payment() -> Receipt {
    Receipt::new("pay".into(), json!({"amount": 1}), Ok(json!(1)), 12)
}

#[test]
fn changed_content_fails_verification_and_deserialization() {
    let mut receipt = payment();
    receipt.input["amount"] = json!(999999);
    receipt.output = Some(json!(999999));

    assert!(!receipt.verify());
    let error = serde_json::from_str::<Receipt>(&receipt.canonical()).unwrap_err();
    assert!(error.to_string().contains("receipt id does not match"));
}

#[test]
fn invented_id_is_rejected() {
    let mut wire = serde_json::to_value(payment()).unwrap();
    wire["id"] = json!("not-even-hex");
    let error = serde_json::from_value::<Receipt>(wire).unwrap_err();
    assert!(error.to_string().contains("receipt id does not match"));
}

#[test]
fn genuine_receipt_round_trips() {
    let receipt = payment();
    let wire = serde_json::to_string(&receipt).unwrap();
    let decoded: Receipt = serde_json::from_str(&wire).unwrap();
    assert_eq!(receipt, decoded);
    assert!(decoded.verify());
    assert_eq!(decoded.id.len(), 64);
    assert!(decoded
        .id
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
}

#[test]
fn previously_colliding_inputs_have_distinct_ids() {
    let receipt = |note| {
        Receipt::new(
            "approve_refund".into(),
            json!({"note": note}),
            Ok(Value::Null),
            0,
        )
    };
    assert_ne!(
        receipt("002e0b0372ca604e").id,
        receipt("8afd2a1c566c628b").id
    );
}

#[test]
fn error_receipt_without_an_error_is_rejected() {
    let mut wire = serde_json::to_value(payment()).unwrap();
    wire["status"] = json!("error");
    wire["output"] = Value::Null;
    let error = serde_json::from_value::<Receipt>(wire).unwrap_err();
    assert!(error
        .to_string()
        .contains("error receipt requires an error"));
}

/// A bounded birthday search over 2^17 calls shaped like the F1 collision.
///
/// The search is real: with this budget it finds collisions on the first 28 bits of the id.
/// It finds no collision on the full 256-bit id. Under the previous 64-bit FNV-1a id, a
/// structured search found a full collision in about 11 seconds.
#[test]
fn bounded_collision_search_finds_no_full_id_collision() {
    use std::collections::{HashMap, HashSet};

    const CALLS: u64 = 1 << 17;
    const PREFIX_HEX: usize = 7;

    let mut full_ids = HashSet::new();
    let mut prefixes: HashMap<String, u64> = HashMap::new();
    let mut prefix_collisions = 0u32;

    for i in 0..CALLS {
        let note = format!("{i:016x}");
        let id = Receipt::new(
            "approve_refund".into(),
            json!({ "note": note }),
            Ok(Value::Null),
            0,
        )
        .id;
        assert_eq!(id.len(), 64);
        if prefixes.insert(id[..PREFIX_HEX].to_string(), i).is_some() {
            prefix_collisions += 1;
        }
        assert!(full_ids.insert(id), "full id collision at call {i}");
    }

    assert!(
        prefix_collisions > 0,
        "the search should find 28-bit prefix collisions with this budget"
    );
}

#[test]
fn forged_receipt_with_reused_id_is_rejected() {
    let genuine = payment();
    let forged = Receipt::new("refund".into(), json!({"amount": 1}), Ok(json!(1)), 12);
    let mut wire = serde_json::to_value(&forged).unwrap();
    wire["id"] = json!(genuine.id);
    let error = serde_json::from_value::<Receipt>(wire).unwrap_err();
    assert!(error.to_string().contains("receipt id does not match"));
}

#[test]
fn ok_receipt_carrying_an_error_is_rejected() {
    let mut wire = serde_json::to_value(payment()).unwrap();
    wire["error"] = json!({"code": "x", "message": "y", "path": null});
    let error = serde_json::from_value::<Receipt>(wire).unwrap_err();
    assert!(error
        .to_string()
        .contains("ok receipt cannot carry an error"));
}

#[test]
fn error_receipt_carrying_an_output_is_rejected() {
    let failed = Receipt::new(
        "pay".into(),
        json!({"amount": 1}),
        Err(mandatum::ToolError::new("boom", "it failed")),
        3,
    );
    let mut wire = serde_json::to_value(&failed).unwrap();
    wire["output"] = json!(1);
    let error = serde_json::from_value::<Receipt>(wire).unwrap_err();
    assert!(error
        .to_string()
        .contains("error receipt cannot carry an output"));
}

#[test]
fn previous_sixteen_character_id_is_rejected() {
    let wire = json!({
        "id": "002e0b0372ca604e",
        "tool": "pay",
        "status": "ok",
        "input": {"amount": 1},
        "output": 1,
        "error": null,
        "duration_ms": 12
    });
    let error = serde_json::from_value::<Receipt>(wire).unwrap_err();
    assert!(error.to_string().contains("receipt id does not match"));
}

#[test]
fn duration_is_not_part_of_the_id() {
    let fast = Receipt::new("t".into(), json!({"x": 1}), Ok(json!(2)), 0);
    let slow = Receipt::new("t".into(), json!({"x": 1}), Ok(json!(2)), 9999);
    assert_eq!(fast.id, slow.id);
}
