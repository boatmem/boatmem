use crate::{Result, error, require};
use serde::de::{DeserializeOwned, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;

pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn canonical<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    let value = serde_json::to_value(value).map_err(|e| error("INVALID_JSON", e))?;
    let mut bytes = Vec::new();
    encode(&value, &mut bytes)?;
    Ok(bytes)
}

fn encode(value: &Value, bytes: &mut Vec<u8>) -> Result<()> {
    match value {
        Value::Object(map) => {
            bytes.push(b'{');
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    bytes.push(b',');
                }
                serde_json::to_writer(&mut *bytes, key).map_err(|e| error("INVALID_JSON", e))?;
                bytes.push(b':');
                encode(&map[key], bytes)?;
            }
            bytes.push(b'}');
        }
        Value::Array(values) => {
            bytes.push(b'[');
            for (i, value) in values.iter().enumerate() {
                if i > 0 {
                    bytes.push(b',');
                }
                encode(value, bytes)?;
            }
            bytes.push(b']');
        }
        Value::Number(number) => {
            let safe = number
                .as_i64()
                .is_some_and(|n| n.unsigned_abs() <= integer::MAX_SAFE)
                || number.as_u64().is_some_and(|n| n <= integer::MAX_SAFE);
            require(
                safe,
                "canonical numbers must be safe JSON integers; encode large integers as decimal strings",
            )?;
            bytes.extend_from_slice(number.to_string().as_bytes());
        }
        _ => serde_json::to_writer(bytes, value).map_err(|e| error("INVALID_JSON", e))?,
    }
    Ok(())
}

pub fn strict_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let Strict(value) = serde_json::from_slice(bytes).map_err(|e| error("INVALID_JSON", e))?;
    serde_json::from_value(value).map_err(|e| error("INVALID_JSON", e))
}

struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON without duplicate object keys")
    }
    fn visit_bool<E: serde::de::Error>(self, value: bool) -> std::result::Result<Value, E> {
        Ok(value.into())
    }
    fn visit_i64<E: serde::de::Error>(self, value: i64) -> std::result::Result<Value, E> {
        Ok(value.into())
    }
    fn visit_u64<E: serde::de::Error>(self, value: u64) -> std::result::Result<Value, E> {
        Ok(value.into())
    }
    fn visit_f64<E: serde::de::Error>(self, value: f64) -> std::result::Result<Value, E> {
        Ok(value.into())
    }
    fn visit_str<E: serde::de::Error>(self, value: &str) -> std::result::Result<Value, E> {
        Ok(value.into())
    }
    fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> std::result::Result<Value, M::Error> {
        let mut map = Map::new();
        while let Some((key, Strict(value))) = access.next_entry::<String, Strict>()? {
            if map.insert(key.clone(), value).is_some() {
                return Err(serde::de::Error::custom(format!(
                    "duplicate JSON key: {key}"
                )));
            }
        }
        Ok(Value::Object(map))
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut access: S) -> std::result::Result<Value, S::Error> {
        let mut values = Vec::new();
        while let Some(Strict(value)) = access.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }
}

pub mod integer {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::fmt::Display;
    use std::str::FromStr;

    pub const MAX_SAFE: u64 = (1 << 53) - 1;

    pub fn serialize<T: Copy + Display + Into<i128>, S: Serializer>(
        value: &T,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let number = (*value).into();
        if number.unsigned_abs() > u128::from(MAX_SAFE) {
            serializer.collect_str(value)
        } else {
            serializer.serialize_i64(number as i64)
        }
    }

    pub fn deserialize<'de, T, D>(deserializer: D) -> Result<T, D::Error>
    where
        T: Deserialize<'de> + FromStr + Display,
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire<T> {
            Number(T),
            Decimal(String),
        }
        match Wire::<T>::deserialize(deserializer)? {
            Wire::Number(value) => Ok(value),
            Wire::Decimal(text) => text
                .parse::<T>()
                .ok()
                .filter(|value| value.to_string() == text)
                .ok_or_else(|| serde::de::Error::custom("invalid decimal integer")),
        }
    }

    pub mod optional {
        use super::*;
        use serde::Serialize;

        #[derive(Serialize, Deserialize)]
        #[serde(transparent)]
        struct Wire(#[serde(with = "super")] i64);

        pub fn serialize<S: Serializer>(
            value: &Option<i64>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            value.map(Wire).serialize(serializer)
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<i64>, D::Error> {
            Ok(Option::<Wire>::deserialize(deserializer)?.map(|wire| wire.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Anchor, anchor_quote, verify_anchor};

    #[test]
    fn utf8_raw_coordinates_and_no_normalization() {
        let raw = "A中🙂\r\nB".as_bytes();
        assert_eq!(anchor_quote(raw, 1, 8).unwrap(), "中🙂");
        assert!(anchor_quote(raw, 1, 3).is_err());
        for (original, transformed) in [
            ("A中🙂\r\nB", "A中🙂\nB"),
            ("\u{feff}abc", "abc"),
            ("cafe\u{301}", "café"),
        ] {
            let anchor = Anchor {
                anchor_id: "a".into(),
                revision_id: "r".into(),
                start_byte: 0,
                end_byte: original.len(),
                quote_sha256: sha256(original.as_bytes()),
            };
            verify_anchor(original.as_bytes(), &anchor).unwrap();
            assert!(verify_anchor(transformed.as_bytes(), &anchor).is_err());
        }
    }

    #[test]
    fn canonical_utf16_order_and_exact_large_integer() {
        #[derive(Serialize, Deserialize)]
        struct Number(#[serde(with = "integer")] i64);
        let bytes = canonical(&Number(i64::MIN)).unwrap();
        assert_eq!(bytes, b"\"-9223372036854775808\"");
        assert_eq!(strict_json::<Number>(&bytes).unwrap().0, i64::MIN);
        assert_eq!(
            canonical(&serde_json::json!({"\u{e000}": 2, "🙂": 1})).unwrap(),
            "{\"🙂\":1,\"\u{e000}\":2}".as_bytes()
        );
    }

    #[test]
    fn duplicate_keys_are_rejected_at_all_depths() {
        assert!(strict_json::<Value>(br#"{"x":[{"a":1,"\u0061":2}]}"#).is_err());
    }
}
