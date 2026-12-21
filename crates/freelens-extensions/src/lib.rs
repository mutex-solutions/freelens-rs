//! Sandboxed extension host, capability broker, WASM runtime, catalog/trust
//! store and CLI/TUI plugin system.
//!
//! See `README.md` in this crate for the manifest formats, broker ABI, plugin
//! ABI and security model.

pub mod broker;
pub mod catalog;
pub mod error;
pub mod manifest;
pub mod plugin;
pub mod registry;
pub mod signature;
mod util;
pub mod wasm;

pub use broker::{BrokerContext, handle_broker_request};
pub use catalog::{
    CatalogEntry, ExtensionCatalog, MAX_CATALOG_ARCHIVE_BYTES, MAX_CATALOG_ENTRIES,
    default_trusted_keys_path, load_catalog, load_trusted_keys, sha256_directory,
};
pub use error::{ExtensionError, Result};
pub use manifest::{
    EXTENSION_MANIFEST_FILE, ExtensionManifest, MAX_UI_HTML_BYTES, Permission,
    validate_extension_name, validate_manifest,
};
pub use plugin::{
    DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES, DEFAULT_PLUGIN_TIMEOUT_SECONDS, MAX_PLUGIN_TIMEOUT_SECONDS,
    PluginManifest, PluginPlaceholder, PluginRegistry, PluginRisk, PluginRunResult,
    render_plugin_args, run_plugin, validate_plugin_manifest,
};
pub use registry::{ExtensionRegistry, InstalledExtension, UI_HTML_CSP};
pub use signature::{canonical_manifest_bytes, verify_manifest_signature};
pub use util::sha256_hex;
pub use wasm::{
    DEFAULT_WASM_FUEL, DEFAULT_WASM_MAX_IO_BYTES, DEFAULT_WASM_MAX_MEMORY_BYTES,
    MAX_WASM_MODULE_BYTES, WasmLimits, run_wasm_module,
};
