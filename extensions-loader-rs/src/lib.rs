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

pub mod utf16;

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

/// `developmentBuildSegment`.
#[napi(js_name = "developmentBuildSegment")]
pub fn development_build_segment(token: String) -> napi::Result<String> {
    crate::run(move || {
        let out = implementation::development_build_segment(token)?;
        Ok(out)
    })
}

/// `isDevelopmentBuildSegment`.
#[napi(js_name = "isDevelopmentBuildSegment")]
pub fn is_development_build_segment(segment: String) -> napi::Result<bool> {
    crate::run(move || {
        let out = implementation::is_development_build_segment(segment)?;
        Ok(out)
    })
}

/// `toFileSegments`.
#[napi(js_name = "toFileSegments")]
pub fn to_file_segments(file_path: String) -> napi::Result<Vec<String>> {
    crate::run(move || {
        let out = implementation::to_file_segments(file_path)?;
        Ok(out)
    })
}

/// `extensionFileUrl`.
#[napi(js_name = "extensionFileUrl")]
pub fn extension_file_url(arg0: String) -> napi::Result<String> {
    crate::run(move || {
        let arg0 = crate::js::from_json(&arg0)?;
        let out = implementation::extension_file_url(arg0)?;
        Ok(out)
    })
}

/// `extensionFileProbeUrl`.
#[napi(js_name = "extensionFileProbeUrl")]
pub fn extension_file_probe_url(file_url: String) -> napi::Result<String> {
    crate::run(move || {
        let out = implementation::extension_file_probe_url(file_url)?;
        Ok(out)
    })
}

/// `isExtensionFileProbe`.
#[napi(js_name = "isExtensionFileProbe")]
pub fn is_extension_file_probe(url: String) -> napi::Result<bool> {
    crate::run(move || {
        let out = implementation::is_extension_file_probe(url)?;
        Ok(out)
    })
}

/// `parseExtensionFileUrl`.
#[napi(js_name = "parseExtensionFileUrl")]
pub fn parse_extension_file_url(url: String) -> napi::Result<String> {
    crate::run(move || {
        let out = implementation::parse_extension_file_url(url)?;
        crate::js::to_json(&out)
    })
}

/// `contentTypeForFile`.
#[napi(js_name = "contentTypeForFile")]
pub fn content_type_for_file(file_name: String) -> napi::Result<String> {
    crate::run(move || {
        let out = implementation::content_type_for_file(file_name)?;
        Ok(out)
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

/// `developmentBuildSegment` over the binary wire.
#[napi(js_name = "developmentBuildSegmentWire")]
pub fn development_build_segment_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let token: String = r.string16()?;
        let out = &implementation::development_build_segment(token)?;
        w.string16(out);
        Ok(())
    })
}

/// `isDevelopmentBuildSegment` over the binary wire.
#[napi(js_name = "isDevelopmentBuildSegmentWire")]
pub fn is_development_build_segment_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let segment: String = r.string16()?;
        let out = &implementation::is_development_build_segment(segment)?;
        w.bool(*out);
        Ok(())
    })
}

/// `toFileSegments` over the binary wire.
#[napi(js_name = "toFileSegmentsWire")]
pub fn to_file_segments_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let file_path: String = r.string16()?;
        let out = &implementation::to_file_segments(file_path)?;
        w.tag(1);
        w.count(out.len());
        for x0 in out.iter() {
            w.string16(x0);
        }
        Ok(())
    })
}

static S_EXTENSION_FILE_URL_0: wire::Schema = wire::Schema::Dyn;

/// `extensionFileUrl` over the binary wire.
#[napi(js_name = "extensionFileUrlWire")]
pub fn extension_file_url_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let arg0: serde_json::Value = wire::read_value(r, &S_EXTENSION_FILE_URL_0)?;
        let out = &implementation::extension_file_url(arg0)?;
        w.string16(out);
        Ok(())
    })
}

/// `extensionFileProbeUrl` over the binary wire.
#[napi(js_name = "extensionFileProbeUrlWire")]
pub fn extension_file_probe_url_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let file_url: String = r.string16()?;
        let out = &implementation::extension_file_probe_url(file_url)?;
        w.string16(out);
        Ok(())
    })
}

/// `isExtensionFileProbe` over the binary wire.
#[napi(js_name = "isExtensionFileProbeWire")]
pub fn is_extension_file_probe_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let url: String = r.string16()?;
        let out = &implementation::is_extension_file_probe(url)?;
        w.bool(*out);
        Ok(())
    })
}

static S_PARSE_EXTENSION_FILE_URL_OUT: wire::Schema = wire::Schema::OptJs(&wire::Schema::Obj(&[
    ("sanitizedName", wire::Schema::Str16),
    ("buildSegment", wire::Schema::Str16),
    ("fileSegments", wire::Schema::List(&wire::Schema::Str16)),
]));

/// `parseExtensionFileUrl` over the binary wire.
#[napi(js_name = "parseExtensionFileUrlWire")]
pub fn parse_extension_file_url_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let url: String = r.string16()?;
        let out = &implementation::parse_extension_file_url(url)?;
        match out {
            Some(x0) => {
                w.tag(1);
                wire::write_value(w, x0, S_PARSE_EXTENSION_FILE_URL_OUT.inner())?;
            }
            None => w.tag(0),
        }
        Ok(())
    })
}

/// `contentTypeForFile` over the binary wire.
#[napi(js_name = "contentTypeForFileWire")]
pub fn content_type_for_file_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let file_name: String = r.string16()?;
        let out = &implementation::content_type_for_file(file_name)?;
        w.string16(out);
        Ok(())
    })
}
