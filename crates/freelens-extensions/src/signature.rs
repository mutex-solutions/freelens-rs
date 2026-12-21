//! Manifest signature canonicalization and Ed25519 verification.

use std::collections::BTreeMap;
use std::path::Path;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::Serialize;

use crate::error::ExtensionError;
use crate::manifest::{ExtensionManifest, Permission};

#[derive(Serialize)]
struct UnsignedManifest<'a> {
    name: &'a str,
    version: &'a str,
    description: &'a str,
    author: Option<&'a str>,
    homepage: Option<&'a str>,
    permissions: &'a [Permission],
    ui: Option<&'a str>,
    wasm: Option<&'a str>,
    checksums: &'a BTreeMap<String, String>,
}

/// Deterministic bytes signed by extension authors.
///
/// The manifest is cloned with `signature` set to `None` and serialized as
/// compact UTF-8 JSON using the struct field order:
/// `name`, `version`, `description`, `author`, `homepage`, `permissions`,
/// `ui`, `wasm`, `checksums`, `signature` (where `signature` is `null`).
/// Optional fields are always present as `null` and `BTreeMap` keys are sorted.
pub fn canonical_manifest_bytes(manifest: &ExtensionManifest) -> Result<Vec<u8>, ExtensionError> {
    let mut unsigned = manifest.clone();
    unsigned.signature = None;
    Ok(serde_json::to_vec(&unsigned)?)
}

fn canonical_candidates(manifest: &ExtensionManifest) -> Result<Vec<Vec<u8>>, ExtensionError> {
    let mut unsigned = manifest.clone();
    unsigned.signature = None;
    let mut candidates = vec![serde_json::to_vec(&unsigned)?];

    let unsigned_without_field = UnsignedManifest {
        name: &unsigned.name,
        version: &unsigned.version,
        description: &unsigned.description,
        author: unsigned.author.as_deref(),
        homepage: unsigned.homepage.as_deref(),
        permissions: &unsigned.permissions,
        ui: unsigned.ui.as_deref(),
        wasm: unsigned.wasm.as_deref(),
        checksums: &unsigned.checksums,
    };
    candidates.push(serde_json::to_vec(&unsigned_without_field)?);

    let value = serde_json::to_value(&unsigned)?;
    if let serde_json::Value::Object(object) = value {
        let sorted_with_null: BTreeMap<String, serde_json::Value> = object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        candidates.push(serde_json::to_vec(&sorted_with_null)?);
        let sorted_without_field: BTreeMap<String, serde_json::Value> = object
            .into_iter()
            .filter(|(key, _)| key != "signature")
            .collect();
        candidates.push(serde_json::to_vec(&sorted_without_field)?);
    }
    let mut deduped: Vec<Vec<u8>> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        if !deduped.contains(&candidate) {
            deduped.push(candidate);
        }
    }
    Ok(deduped)
}

/// Verify `manifest.signature` (hex Ed25519 signature) over
/// [`canonical_manifest_bytes`] using `public_key_hex` (32-byte hex key).
///
/// For interoperability the verifier also accepts compact struct-order JSON
/// with `signature` omitted and compact sorted-key JSON with `signature`
/// omitted or set to `null`; every accepted form binds all manifest fields
/// except the signature itself.
///
/// The `dir` parameter is accepted for ABI symmetry with installed extensions
/// and is currently unused: verification is purely over the manifest bytes.
pub fn verify_manifest_signature(
    _dir: &Path,
    manifest: &ExtensionManifest,
    public_key_hex: &str,
) -> Result<(), ExtensionError> {
    let signature_hex = manifest
        .signature
        .as_deref()
        .ok_or(ExtensionError::MissingSignature)?;
    let public_key_bytes = hex::decode(public_key_hex.trim())
        .map_err(|_| ExtensionError::InvalidSignature("public key is not hex".to_string()))?;
    let public_key_array: [u8; 32] = public_key_bytes
        .try_into()
        .map_err(|_| ExtensionError::InvalidSignature("public key must be 32 bytes".to_string()))?;
    let verifying_key = VerifyingKey::from_bytes(&public_key_array)
        .map_err(|err| ExtensionError::InvalidSignature(format!("invalid public key: {err}")))?;
    let signature_bytes = hex::decode(signature_hex.trim())
        .map_err(|_| ExtensionError::InvalidSignature("signature is not hex".to_string()))?;
    let signature_array: [u8; 64] = signature_bytes
        .try_into()
        .map_err(|_| ExtensionError::InvalidSignature("signature must be 64 bytes".to_string()))?;
    let signature = Signature::from_bytes(&signature_array);
    let candidates = canonical_candidates(manifest)?;
    for message in &candidates {
        if verifying_key.verify(message, &signature).is_ok() {
            return Ok(());
        }
    }
    Err(ExtensionError::InvalidSignature(
        "signature verification failed".to_string(),
    ))
}
