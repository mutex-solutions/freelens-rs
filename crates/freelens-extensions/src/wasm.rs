//! Sandboxed, deterministic WebAssembly runtime for pure-compute extensions.
//!
//! WASM extensions are pure sandboxed compute: they get no WASI, no host
//! imports, no filesystem/network/cluster access and no clock or randomness.
//! All input arrives in the request JSON passed to [`run_wasm_module`] and all
//! output is the JSON value it returns. Broker host calls remain available only
//! to web-frame/UI extensions through the host, never to WASM modules.
//!
//! # JSON ABI
//!
//! A module must export:
//!
//! * `memory` — a linear memory;
//! * `freelens_alloc(len: i32) -> i32` — returns a pointer into guest memory
//!   where the host writes `len` bytes of request JSON;
//! * `freelens_handle(ptr: i32, len: i32) -> i32` — receives the request JSON
//!   bytes as `{ "method": "<string>", "params": <value> }` and returns a
//!   pointer to the response block in guest memory.
//!
//! The response block is a 4-byte little-endian length followed by that many
//! bytes of UTF-8 JSON. The host parses it with `serde_json` and returns the
//! resulting [`serde_json::Value`].
//!
//! Modules declaring any import are rejected. Execution is bounded by a fuel
//! budget, a guest-memory cap, and input/output byte limits (see
//! [`WasmLimits`]); traps and fuel exhaustion map to
//! [`ExtensionError::Wasm`].

use std::fs;

use serde_json::Value;
use wasmi::core::TrapCode;
use wasmi::{Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

use crate::error::ExtensionError;
use crate::registry::ExtensionRegistry;

/// Default fuel budget for one WASM invocation.
pub const DEFAULT_WASM_FUEL: u64 = 50_000_000;
/// Default maximum guest linear memory size (64 MiB).
pub const DEFAULT_WASM_MAX_MEMORY_BYTES: u32 = 64 * 1024 * 1024;
/// Default maximum request or response JSON size (8 MiB).
pub const DEFAULT_WASM_MAX_IO_BYTES: usize = 8 * 1024 * 1024;
/// Maximum accepted WASM module size (16 MiB).
pub const MAX_WASM_MODULE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum table elements per table in the sandbox.
const MAX_TABLE_ELEMENTS: usize = 10_000;
/// Maximum number of tables in the sandbox.
const MAX_TABLES: usize = 4;

/// Resource limits applied to one sandboxed WASM invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmLimits {
    /// Fuel budget consumed by guest execution (including `start` and both
    /// exported calls).
    pub fuel: u64,
    /// Maximum linear memory size in bytes.
    pub max_memory_bytes: u32,
    /// Maximum request or response JSON payload size in bytes.
    pub max_io_bytes: usize,
}

impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            fuel: DEFAULT_WASM_FUEL,
            max_memory_bytes: DEFAULT_WASM_MAX_MEMORY_BYTES,
            max_io_bytes: DEFAULT_WASM_MAX_IO_BYTES,
        }
    }
}

struct WasmStoreState {
    limits: StoreLimits,
}

fn map_wasm_error(context: &str, error: wasmi::Error) -> ExtensionError {
    if error.as_trap_code() == Some(TrapCode::OutOfFuel) {
        ExtensionError::Wasm(format!("{context}: fuel exhausted ({error})"))
    } else {
        ExtensionError::Wasm(format!("{context}: {error}"))
    }
}

fn checked_memory_range(
    memory_size: usize,
    raw_ptr: i32,
    len: usize,
    what: &str,
) -> Result<usize, ExtensionError> {
    if raw_ptr < 0 {
        return Err(ExtensionError::Wasm(format!(
            "{what}: negative guest pointer {raw_ptr}"
        )));
    }
    let ptr = usize::try_from(raw_ptr)
        .map_err(|_| ExtensionError::Wasm(format!("{what}: pointer {raw_ptr} is invalid")))?;
    let end = ptr
        .checked_add(len)
        .ok_or_else(|| ExtensionError::Wasm(format!("{what}: pointer arithmetic overflow")))?;
    if end > memory_size {
        return Err(ExtensionError::Wasm(format!(
            "{what}: guest memory range {ptr}..{end} exceeds guest memory size {memory_size}"
        )));
    }
    Ok(ptr)
}

/// Run a WASM module with the documented JSON ABI against `method`/`params`.
///
/// The module is validated and executed in a fresh sandboxed store with no
/// host imports. Any import declaration, trap, fuel exhaustion, memory-limit
/// violation, invalid pointer, oversized payload or invalid JSON response is
/// returned as [`ExtensionError::Wasm`].
pub fn run_wasm_module(
    module_bytes: &[u8],
    method: &str,
    params: Value,
    limits: &WasmLimits,
) -> Result<Value, ExtensionError> {
    if method.trim().is_empty() {
        return Err(ExtensionError::Wasm("method must not be empty".to_string()));
    }
    if module_bytes.len() > MAX_WASM_MODULE_BYTES {
        return Err(ExtensionError::Wasm(format!(
            "wasm module is {} bytes, exceeding the {MAX_WASM_MODULE_BYTES}-byte limit",
            module_bytes.len()
        )));
    }
    let request = serde_json::to_vec(&serde_json::json!({
        "method": method,
        "params": params,
    }))
    .map_err(|err| ExtensionError::Wasm(format!("failed to encode request JSON: {err}")))?;
    if request.len() > limits.max_io_bytes {
        return Err(ExtensionError::Wasm(format!(
            "request JSON is {} bytes, exceeding the max_io_bytes limit of {}",
            request.len(),
            limits.max_io_bytes
        )));
    }
    let request_len = i32::try_from(request.len())
        .map_err(|_| ExtensionError::Wasm("request JSON length exceeds i32".to_string()))?;

    let mut config = Config::default();
    config.consume_fuel(true);
    config.wasm_memory64(false);
    config.wasm_multi_memory(false);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, module_bytes)
        .map_err(|err| map_wasm_error("failed to parse or validate wasm module", err))?;

    let mut imports = Vec::new();
    for import in module.imports() {
        imports.push(format!("{}::{}", import.module(), import.name()));
    }
    if !imports.is_empty() {
        return Err(ExtensionError::Wasm(format!(
            "wasm module declares unsupported imports: {}",
            imports.join(", ")
        )));
    }

    let max_memory = usize::try_from(limits.max_memory_bytes).unwrap_or(usize::MAX);
    let store_limits = StoreLimitsBuilder::new()
        .memory_size(max_memory)
        .table_elements(MAX_TABLE_ELEMENTS)
        .instances(1)
        .tables(MAX_TABLES)
        .memories(1)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(
        &engine,
        WasmStoreState {
            limits: store_limits,
        },
    );
    store.limiter(|state| &mut state.limits);
    store
        .set_fuel(limits.fuel)
        .map_err(|err| map_wasm_error("failed to configure wasm fuel", err))?;

    let linker = Linker::new(&engine);
    let instance = linker
        .instantiate(&mut store, &module)
        .and_then(|pre| pre.start(&mut store))
        .map_err(|err| map_wasm_error("failed to instantiate wasm module", err))?;

    let memory = instance.get_memory(&store, "memory").ok_or_else(|| {
        ExtensionError::Wasm("wasm module does not export a memory named \"memory\"".to_string())
    })?;
    if memory.data_size(&store) > max_memory {
        return Err(ExtensionError::Wasm(format!(
            "guest memory is {} bytes, exceeding the max_memory_bytes limit of {}",
            memory.data_size(&store),
            limits.max_memory_bytes
        )));
    }

    let alloc = instance
        .get_typed_func::<i32, i32>(&store, "freelens_alloc")
        .map_err(|err| {
            map_wasm_error(
                "wasm module does not export freelens_alloc(len: i32) -> i32",
                err,
            )
        })?;
    let handle = instance
        .get_typed_func::<(i32, i32), i32>(&store, "freelens_handle")
        .map_err(|err| {
            map_wasm_error(
                "wasm module does not export freelens_handle(ptr: i32, len: i32) -> i32",
                err,
            )
        })?;

    let allocated_ptr = alloc
        .call(&mut store, request_len)
        .map_err(|err| map_wasm_error("freelens_alloc trapped", err))?;
    let memory_size = memory.data_size(&store);
    let request_ptr = checked_memory_range(
        memory_size,
        allocated_ptr,
        request.len(),
        "freelens_alloc returned an invalid pointer",
    )?;
    memory
        .write(&mut store, request_ptr, &request)
        .map_err(|err| {
            ExtensionError::Wasm(format!(
                "failed to write request JSON into guest memory: {err}"
            ))
        })?;

    let response_raw_ptr = handle
        .call(&mut store, (allocated_ptr, request_len))
        .map_err(|err| map_wasm_error("freelens_handle trapped", err))?;
    let memory_size = memory.data_size(&store);
    let response_ptr = checked_memory_range(
        memory_size,
        response_raw_ptr,
        4,
        "freelens_handle returned an invalid response pointer",
    )?;
    let mut length_bytes = [0_u8; 4];
    memory
        .read(&store, response_ptr, &mut length_bytes)
        .map_err(|err| {
            ExtensionError::Wasm(format!(
                "failed to read response length from guest memory: {err}"
            ))
        })?;
    let response_len = u32::from_le_bytes(length_bytes) as usize;
    if response_len > limits.max_io_bytes {
        return Err(ExtensionError::Wasm(format!(
            "wasm response is {response_len} bytes, exceeding the max_io_bytes limit of {}",
            limits.max_io_bytes
        )));
    }
    let data_ptr = response_ptr
        .checked_add(4)
        .ok_or_else(|| ExtensionError::Wasm("response pointer arithmetic overflow".to_string()))?;
    let data_end = data_ptr
        .checked_add(response_len)
        .ok_or_else(|| ExtensionError::Wasm("response length arithmetic overflow".to_string()))?;
    if data_end > memory_size {
        return Err(ExtensionError::Wasm(format!(
            "wasm response block {data_ptr}..{data_end} exceeds guest memory size {memory_size}"
        )));
    }
    let mut response = vec![0_u8; response_len];
    memory
        .read(&store, data_ptr, &mut response)
        .map_err(|err| {
            ExtensionError::Wasm(format!("failed to read response from guest memory: {err}"))
        })?;
    serde_json::from_slice(&response).map_err(|err| {
        ExtensionError::Wasm(format!("wasm response is not valid UTF-8 JSON: {err}"))
    })
}

impl ExtensionRegistry {
    /// Run the installed, enabled extension's verified WASM module with the
    /// documented JSON ABI and default [`WasmLimits`].
    pub fn run_wasm(
        &self,
        name: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, ExtensionError> {
        let path = self.wasm_path(name)?;
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(ExtensionError::UnsafePath(format!(
                "wasm module {} is not a regular non-symlink file",
                path.display()
            )));
        }
        let bytes = fs::read(&path)?;
        run_wasm_module(&bytes, method, params, &WasmLimits::default())
    }
}
