//! napi-rs bindings.

use napi_derive::napi;

pub mod js;
pub mod implementation;
pub mod wire;

#[allow(unused_imports)]
use serde_json::Value;

/// mimalloc: faster than the system allocator per call, and batches on all cores do not
/// serialize on it.
#[cfg(feature = "global-allocator")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

#[allow(dead_code)]
fn run<T>(f: impl FnOnce() -> Result<T, String>) -> napi::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(napi::Error::from_reason),
        Err(payload) => Err(napi::Error::from_reason(format!(
            "Rust panic: {}",
            panic_message(&*payload)
        ))),
    }
}

/// `debugContainerSpecError`.
#[napi(js_name = "debugContainerSpecError")]
pub fn debug_container_spec_error(
    spec: String,
) -> napi::Result<napi::bindgen_prelude::Either<String, ()>> {
    crate::run(move || {
        let spec = crate::js::from_json(&spec)?;
        let out = implementation::debug_container_spec_error(spec)?;
        Ok(out.map_or(
            napi::bindgen_prelude::Either::B(()),
            napi::bindgen_prelude::Either::A,
        ))
    })
}

/// `debugContainerCreateArgs`.
#[napi(js_name = "debugContainerCreateArgs")]
pub fn debug_container_create_args(
    spec: String,
    custom_file: Option<String>,
) -> napi::Result<String> {
    crate::run(move || {
        let spec = crate::js::from_json(&spec)?;
        let out = implementation::debug_container_create_args(spec, custom_file)?;
        crate::js::to_json(&out)
    })
}

/// `debugContainerAttachArgs`.
#[napi(js_name = "debugContainerAttachArgs")]
pub fn debug_container_attach_args(spec: String) -> napi::Result<String> {
    crate::run(move || {
        let spec = crate::js::from_json(&spec)?;
        let out = implementation::debug_container_attach_args(spec)?;
        crate::js::to_json(&out)
    })
}

/// `debugContainerQuery`.
#[napi(js_name = "debugContainerQuery")]
pub fn debug_container_query(spec: String) -> napi::Result<String> {
    crate::run(move || {
        let spec = crate::js::from_json(&spec)?;
        let out = implementation::debug_container_query(spec)?;
        crate::js::to_json(&out)
    })
}

/// `debugContainerReferenceError`.
#[napi(js_name = "debugContainerReferenceError")]
pub fn debug_container_reference_error(
    reference: String,
) -> napi::Result<napi::bindgen_prelude::Either<String, ()>> {
    crate::run(move || {
        let reference = crate::js::from_json(&reference)?;
        let out = implementation::debug_container_reference_error(reference)?;
        Ok(out.map_or(
            napi::bindgen_prelude::Either::B(()),
            napi::bindgen_prelude::Either::A,
        ))
    })
}

// ---- the binary wire ------------------------------------------------------------------------

type WireBuffers = (
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint32Array,
);

thread_local! {
    static WIRE: std::cell::RefCell<Option<WireBuffers>> = const { std::cell::RefCell::new(None) };
    static PENDING: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Registers the argument, result and argument-length buffers `index.cjs` uses.
#[napi(js_name = "rustAnythingWireInit")]
pub fn rust_anything_wire_init(
    input: napi::bindgen_prelude::Uint8Array,
    output: napi::bindgen_prelude::Uint8Array,
    mut len: napi::bindgen_prelude::Uint32Array,
) {
    WIRE.with(|w| {
        let mut w = w.borrow_mut();
        if let Some((_, _, old)) = w.as_mut() {
            // SAFETY: the call is synchronous; JS does not touch `wLen` until it returns.
            let old = unsafe { old.as_mut() };
            if let Some(owner) = old.get_mut(1) {
                *owner = 0;
            }
        }
        // SAFETY: the call is synchronous; JS does not touch `wLen` until it returns.
        if let Some(owner) = unsafe { len.as_mut() }.get_mut(1) {
            *owner = 1;
        }
        *w = Some((input, output, len));
    });
}

/// Copies a result that did not fit into the (now larger) result buffer.
#[napi(js_name = "rustAnythingWireFlush")]
pub fn rust_anything_wire_flush() -> f64 {
    let bytes = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    WIRE.with(|w| {
        let mut w = w.borrow_mut();
        let Some((_, output, _)) = w.as_mut() else {
            return -1.0;
        };
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
        n as f64
    })
}

/// Reads the argument bytes (`wLen[0]` of them), runs `f`, and writes its result; a negative
/// return is the size of a result that did not fit, kept for `rustAnythingWireFlush`.
fn wire_io(
    f: impl FnOnce(&mut wire::Reader, &mut wire::Writer) -> Result<(), String>,
) -> napi::Result<f64> {
    WIRE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some((input, output, len)) = guard.as_mut() else {
            return Err(napi::Error::from_reason(
                "wire buffers are not registered",
            ));
        };
        let len = (len.first().copied().unwrap_or(0) as usize).min(input.len());
        let mut w = wire::Writer(SCRATCH.with(|s| std::mem::take(&mut *s.borrow_mut())));
        w.0.clear();
        let result = run(|| f(&mut wire::Reader::new(&input[..len]), &mut w));
        let keep = |w: wire::Writer| SCRATCH.with(|s| *s.borrow_mut() = w.0);
        match result {
            // A result of another shape than the expected type: JS runs the call through JSON.
            Err(e) if e.reason.starts_with(wire::MISMATCH) => {
                keep(w);
                return Ok(f64::NAN);
            }
            Err(e) => {
                keep(w);
                let mut m = wire::Writer::default();
                m.string16(&e.reason);
                // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
                let out = unsafe { output.as_mut() };
                if m.0.len() > out.len() {
                    return Err(e);
                }
                out[..m.0.len()].copy_from_slice(&m.0);
                return Ok(f64::INFINITY);
            }
            Ok(()) => {}
        }
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = w.0.len();
        if n > out.len() {
            PENDING.with(|p| *p.borrow_mut() = w.0);
            return Ok(-(n as f64));
        }
        out[..n].copy_from_slice(&w.0);
        keep(w);
        Ok(n as f64)
    })
}

static S_DEBUG_CONTAINER_SPEC_ERROR_0: wire::Schema = wire::Schema::Dyn;

/// `debugContainerSpecError` over the binary wire.
#[napi(js_name = "debugContainerSpecErrorWire")]
pub fn debug_container_spec_error_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let spec: serde_json::Value = wire::read_value(r, &S_DEBUG_CONTAINER_SPEC_ERROR_0)?;
        let out = &implementation::debug_container_spec_error(spec)?;
        match out {
            Some(x0) => {
                w.tag(1);
                w.string16(x0);
            }
            None => w.tag(0),
        }
        Ok(())
    })
}

static S_DEBUG_CONTAINER_CREATE_ARGS_0: wire::Schema = wire::Schema::Dyn;
static S_DEBUG_CONTAINER_CREATE_ARGS_OUT: wire::Schema = wire::Schema::List(&wire::Schema::Str16);

/// `debugContainerCreateArgs` over the binary wire.
#[napi(js_name = "debugContainerCreateArgsWire")]
pub fn debug_container_create_args_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let spec: serde_json::Value = wire::read_value(r, &S_DEBUG_CONTAINER_CREATE_ARGS_0)?;
        let custom_file: Option<String> = r.opt_js(|r| r.string16())?;
        let out = &implementation::debug_container_create_args(spec, custom_file)?;
        wire::write_value(w, out, &S_DEBUG_CONTAINER_CREATE_ARGS_OUT)?;
        Ok(())
    })
}

static S_DEBUG_CONTAINER_ATTACH_ARGS_0: wire::Schema = wire::Schema::Dyn;
static S_DEBUG_CONTAINER_ATTACH_ARGS_OUT: wire::Schema = wire::Schema::List(&wire::Schema::Str16);

/// `debugContainerAttachArgs` over the binary wire.
#[napi(js_name = "debugContainerAttachArgsWire")]
pub fn debug_container_attach_args_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let spec: serde_json::Value = wire::read_value(r, &S_DEBUG_CONTAINER_ATTACH_ARGS_0)?;
        let out = &implementation::debug_container_attach_args(spec)?;
        wire::write_value(w, out, &S_DEBUG_CONTAINER_ATTACH_ARGS_OUT)?;
        Ok(())
    })
}

static S_DEBUG_CONTAINER_QUERY_0: wire::Schema = wire::Schema::Dyn;
static S_DEBUG_CONTAINER_QUERY_OUT: wire::Schema = wire::Schema::Map16(&wire::Schema::Dyn);

/// `debugContainerQuery` over the binary wire.
#[napi(js_name = "debugContainerQueryWire")]
pub fn debug_container_query_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let spec: serde_json::Value = wire::read_value(r, &S_DEBUG_CONTAINER_QUERY_0)?;
        let out = &implementation::debug_container_query(spec)?;
        wire::write_value(w, out, &S_DEBUG_CONTAINER_QUERY_OUT)?;
        Ok(())
    })
}

static S_DEBUG_CONTAINER_REFERENCE_ERROR_0: wire::Schema = wire::Schema::Dyn;

/// `debugContainerReferenceError` over the binary wire.
#[napi(js_name = "debugContainerReferenceErrorWire")]
pub fn debug_container_reference_error_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let reference: serde_json::Value =
            wire::read_value(r, &S_DEBUG_CONTAINER_REFERENCE_ERROR_0)?;
        let out = &implementation::debug_container_reference_error(reference)?;
        match out {
            Some(x0) => {
                w.tag(1);
                w.string16(x0);
            }
            None => w.tag(0),
        }
        Ok(())
    })
}
