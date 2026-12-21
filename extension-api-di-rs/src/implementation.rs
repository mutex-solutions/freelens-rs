//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, string_units};
use serde_json::Value;
use std::cell::RefCell;

const MULTIPLE: &str =
    "Tried to get the extension API DI container where there is multiple containers available.";
const NONE: &str =
    "Tried to get the extension API DI container where there is no containers available.";
const MISSING: &str =
    "Tried to get the extension API DI container in environment which doesn't exist";

thread_local! {
    static EXTENSION_API_DIS: RefCell<Vec<(String, Value)>> = const { RefCell::new(Vec::new()) };
}

fn js_truthy(value: &Value) -> bool {
    !is_undefined(value)
        && string_units(value).is_none_or(|units| !units.is_empty())
        && as_number(value).is_none_or(|number| number != 0.0 && !number.is_nan())
        && !matches!(value, Value::Null | Value::Bool(false))
}

/// Mirror of `setDiForExtensionApi`, kept in the JavaScript layer:
/// `Map.set` overwrites an existing key in place and appends a new one.
#[cfg(test)]
fn set_di_for_extension_api(environment: String, di: Value) {
    EXTENSION_API_DIS.with(|state| {
        let mut map = state.borrow_mut();
        if let Some(entry) = map.iter_mut().find(|(key, _)| *key == environment) {
            entry.1 = di;
        } else {
            map.push((environment, di));
        }
    });
}

/// Implementation of `getDiForExtensionApi`.
pub fn get_di_for_extension_api() -> Result<Value, String> {
    EXTENSION_API_DIS.with(|state| {
        let map = state.borrow();
        if map.len() > 1 {
            return Err(MULTIPLE.to_string());
        }
        match map.first() {
            Some((_, di)) if js_truthy(di) => Ok(di.clone()),
            _ => Err(NONE.to_string()),
        }
    })
}

/// Implementation of `getEnvironmentSpecificDiForExtensionApi`.
pub fn get_environment_specific_di_for_extension_api(environment: String) -> Result<Value, String> {
    EXTENSION_API_DIS.with(|state| {
        let map = state.borrow();
        match map.iter().find(|(key, _)| *key == environment) {
            Some((_, di)) if js_truthy(di) => Ok(di.clone()),
            _ => Err(MISSING.to_string()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::{number, undefined};
    use serde_json::json;

    fn reset() {
        EXTENSION_API_DIS.with(|state| state.borrow_mut().clear());
    }

    fn env(name: &str) -> Result<Value, String> {
        get_environment_specific_di_for_extension_api(name.to_string())
    }

    fn set(name: &str, di: Value) {
        set_di_for_extension_api(name.to_string(), di);
    }

    #[test]
    fn empty_map_throws_and_single_container_is_returned() {
        reset();
        assert_eq!(get_di_for_extension_api(), Err(NONE.to_string()));
        for name in ["main", "renderer", "", "MAIN", "__proto__", "main😀"] {
            assert_eq!(env(name), Err(MISSING.to_string()));
        }
        let di = json!({"name": "renderer-di"});
        set("renderer", di.clone());
        assert_eq!(get_di_for_extension_api(), Ok(di.clone()));
        assert_eq!(env("renderer"), Ok(di));
        assert_eq!(env("main"), Err(MISSING.to_string()));
    }

    #[test]
    fn multiple_containers_and_overwrite() {
        reset();
        set("main", json!({"v": 1}));
        set("main", json!({"v": 2}));
        assert_eq!(get_di_for_extension_api(), Ok(json!({"v": 2})));
        set("renderer", json!({"v": 3}));
        assert_eq!(get_di_for_extension_api(), Err(MULTIPLE.to_string()));
        assert_eq!(env("renderer"), Ok(json!({"v": 3})));
        set("main", json!({"v": 4}));
        assert_eq!(env("main"), Ok(json!({"v": 4})));
    }

    #[test]
    fn falsy_values_count_as_absent() {
        let falsy = [
            Value::Null,
            undefined(),
            json!(false),
            json!(0),
            json!(""),
            number(f64::NAN),
            number(-0.0),
        ];
        for value in falsy {
            reset();
            set("main", value);
            assert_eq!(get_di_for_extension_api(), Err(NONE.to_string()));
            assert_eq!(env("main"), Err(MISSING.to_string()));
        }
        for value in [json!({}), json!([]), json!("x"), json!(1), json!(true)] {
            reset();
            set("main", value.clone());
            assert_eq!(get_di_for_extension_api(), Ok(value.clone()));
            assert_eq!(env("main"), Ok(value));
        }
    }
}
