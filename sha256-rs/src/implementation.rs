//! Core Rust implementation.

#![forbid(unsafe_code)]

use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn marker<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().filter(|o| o.len() == 1)?.get(key)
}

fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    serde_json::from_value(value.clone()).map_err(|_| "TypeError: invalid marker".to_string())
}

fn to_bytes(data: &Value) -> Result<Vec<u8>, String> {
    if let Value::String(text) = data {
        return Ok(text.as_bytes().to_vec());
    }
    if data.is_null() || marker(data, "$undefined").is_some() {
        let kind = if data.is_null() { "null" } else { "undefined" };
        let msg = format!("TypeError: Cannot read properties of {kind} (reading 'buffer')");
        return Err(msg);
    }
    if let Some(units) = marker(data, "$utf16") {
        let units: Vec<u16> = decode(units)?;
        // TextEncoder replaces each unpaired surrogate with U+FFFD, like from_utf16_lossy.
        return Ok(String::from_utf16_lossy(&units).into_bytes());
    }
    if let Some(bytes) = marker(data, "$bytes").or_else(|| marker(data, "$buffer")) {
        return decode(bytes);
    }
    // Other JS values have no `.buffer`: `new Uint8Array(undefined, undefined, undefined)` is empty.
    Ok(Vec::new())
}

/// Implementation of `sha256Hex`.
pub fn sha256_hex(data: Value) -> Result<String, String> {
    Ok(hex::encode(Sha256::digest(to_bytes(&data)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const UNICODE: &str = "b26d2243b3ca91aa4c8484137a6a0ca5b07436128479ca326e8c9ddfbc1b4745";

    #[test]
    fn hashes_strings_and_unicode() {
        assert_eq!(sha256_hex(json!("")).ok().as_deref(), Some(EMPTY));
        assert_eq!(sha256_hex(json!("abc")).ok().as_deref(), Some(ABC));
        let text = "Grüße 😀 café — 日本語";
        assert_eq!(sha256_hex(json!(text)).ok().as_deref(), Some(UNICODE));
    }

    #[test]
    fn decodes_utf16_and_hashes_bytes() {
        let lone = json!({"$utf16": [97, 0xD800, 98]});
        assert_eq!(sha256_hex(lone), sha256_hex(json!("a\u{FFFD}b")));
        let emoji = json!({"$utf16": [0xD83D, 0xDE00]});
        assert_eq!(sha256_hex(emoji), sha256_hex(json!("😀")));
        let bytes = json!({"$bytes": [104, 101, 108, 108, 111]});
        assert_eq!(sha256_hex(bytes), sha256_hex(json!("hello")));
        assert_eq!(
            sha256_hex(json!({"$buffer": [104]})),
            sha256_hex(json!("h"))
        );
        assert_eq!(sha256_hex(json!({"$bytes": []})), sha256_hex(json!("")));
    }

    #[test]
    fn handles_errors_and_other_values() {
        for value in [json!(null), json!({"$undefined": true})] {
            assert!(matches!(sha256_hex(value), Err(ref e) if e.starts_with("TypeError: ")));
        }
        for value in [json!(0), json!({}), json!([])] {
            assert_eq!(sha256_hex(value), sha256_hex(json!("")));
        }
        assert!(sha256_hex(json!({"$bytes": [256]})).is_err());
    }
}
