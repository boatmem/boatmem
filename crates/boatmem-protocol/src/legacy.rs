//! M0 wire encoding for reading immutable schema v1 ledgers and verifying their receipts.
use crate::{Result, Row, canonical, error, require};
use serde::Serialize;
use serde_json::{Value, json};

pub const V1: u32 = 1;

pub fn decode_v1_rows(mut value: Value) -> Result<Vec<Row>> {
    let original = canonical(&value)?;
    translate_rows(&mut value, Direction::Decode)?;
    let rows: Vec<Row> = serde_json::from_value(value).map_err(|e| error("INVALID_JSON", e))?;
    require(
        canonical(&encode_v1_rows(&rows)?)? == original,
        "rows differ from the schema v1 encoding",
    )?;
    Ok(rows)
}

pub fn encode_v1_rows(rows: &[Row]) -> Result<Value> {
    let mut value = serde_json::to_value(rows).map_err(|e| error("INVALID_JSON", e))?;
    translate_rows(&mut value, Direction::Encode)?;
    Ok(value)
}

pub(crate) fn encode_with_v1_rows(
    value: &impl Serialize,
    field: &str,
    rows: &[Row],
) -> Result<Value> {
    let mut value = serde_json::to_value(value).map_err(|e| error("INVALID_JSON", e))?;
    value[field] = encode_v1_rows(rows)?;
    Ok(value)
}

#[derive(Clone, Copy)]
enum Direction {
    Encode,
    Decode,
}

fn translate_rows(value: &mut Value, direction: Direction) -> Result<()> {
    let rows = value
        .as_array_mut()
        .ok_or_else(|| error("INVALID_JSON", "expected ledger rows"))?;
    for row in rows {
        match row["table"].as_str() {
            Some("candidate") => {
                let rows = row
                    .pointer_mut("/record/input/rows")
                    .ok_or_else(|| error("INVALID_JSON", "missing candidate rows"))?;
                translate_rows(rows, direction)?;
            }
            Some("event") => {
                let event = row
                    .get_mut("record")
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| error("INVALID_JSON", "missing event record"))?;
                if matches!(direction, Direction::Encode) {
                    require(
                        event.remove("epistemic_level") == Some(json!("formal_evidence"))
                            && event.remove("actor") == Some(Value::Null),
                        "event metadata requires schema v2",
                    )?;
                }
                let payload = event
                    .get_mut("payload")
                    .ok_or_else(|| error("INVALID_JSON", "missing event payload"))?;
                match payload["kind"].as_str() {
                    Some("proposal" | "execution") => translate_terms(payload, direction)?,
                    Some("decision") => {
                        if let Some(action) = payload.get_mut("terms")
                            && matches!(
                                action["action"].as_str(),
                                Some("approve" | "amend" | "reopen")
                            )
                        {
                            translate_terms(action, direction)?;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn translate_terms(value: &mut Value, direction: Direction) -> Result<()> {
    let object = value
        .as_object_mut()
        .ok_or_else(|| error("INVALID_JSON", "expected event terms"))?;
    match direction {
        Direction::Decode => {
            let quantity = object
                .remove("quantity")
                .ok_or_else(|| error("INVALID_JSON", "missing schema v1 quantity"))?;
            require(!object.contains_key("terms"), "unexpected schema v2 terms")?;
            object.insert(
                "terms".into(),
                json!({"term_kind":"quantity", "quantity":quantity}),
            );
        }
        Direction::Encode => {
            let terms = object
                .remove("terms")
                .ok_or_else(|| error("INVALID_JSON", "missing event terms"))?;
            require(
                terms["term_kind"] == "quantity",
                "qualitative terms require schema v2",
            )?;
            let quantity = terms
                .get("quantity")
                .ok_or_else(|| error("INVALID_JSON", "missing quantity"))?;
            object.insert("quantity".into(), quantity.clone());
        }
    }
    Ok(())
}
