//! napi-rs bindings.

use napi_derive::napi;

pub mod js;
pub mod implementation;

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

/// Class `WatchFailures`.
#[napi(js_name = "WatchFailures")]
pub struct WatchFailures {
    inner: implementation::WatchFailures,
}

#[napi]
impl WatchFailures {
    #[napi(constructor)]
    pub fn new() -> napi::Result<Self> {
        crate::run(move || {
            let out = implementation::WatchFailures::new()?;
            Ok(Self { inner: out })
        })
    }

    #[napi(js_name = "failed")]
    pub fn failed(&mut self, namespace: String, failure: String) -> napi::Result<bool> {
        let inner = &mut self.inner;
        crate::run(move || {
            let out = inner.failed(namespace, failure)?;
            Ok(out)
        })
    }

    #[napi(js_name = "recovered")]
    pub fn recovered(
        &mut self,
        namespace: String,
    ) -> napi::Result<napi::bindgen_prelude::Either<f64, ()>> {
        let inner = &mut self.inner;
        crate::run(move || {
            let out = inner.recovered(namespace)?;
            Ok(out.map_or(
                napi::bindgen_prelude::Either::B(()),
                napi::bindgen_prelude::Either::A,
            ))
        })
    }

    #[napi(js_name = "stopped")]
    pub fn stopped(&mut self, namespace: String) -> napi::Result<()> {
        let inner = &mut self.inner;
        crate::run(move || {
            inner.stopped(namespace)?;
            Ok(())
        })
    }
}
