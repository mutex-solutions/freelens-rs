//! Core Rust implementation.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

#[rustfmt::skip] #[derive(Clone)]
enum Name { Str(String), Num(u64) }

#[rustfmt::skip] #[derive(Clone)]
struct Key { name: Name, prefix: String, delimiter: String, optional: bool, repeat: bool, partial: bool, asterisk: bool, pattern: String }

#[rustfmt::skip] impl Key {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("name".into(), match &self.name { Name::Str(s) => Value::String(s.clone()), Name::Num(n) => Value::from(*n) });
        m.insert("prefix".into(), Value::String(self.prefix.clone()));
        m.insert("delimiter".into(), Value::String(self.delimiter.clone()));
        m.insert("optional".into(), Value::Bool(self.optional));
        m.insert("repeat".into(), Value::Bool(self.repeat));
        m.insert("partial".into(), Value::Bool(self.partial));
        m.insert("asterisk".into(), Value::Bool(self.asterisk));
        m.insert("pattern".into(), Value::String(self.pattern.clone()));
        Value::Object(m)
    }
}

#[rustfmt::skip] enum Token { Text(String), Key(Key) }
#[rustfmt::skip] #[derive(Clone)]
struct Opts { strict: bool, end: bool, sensitive: bool, delimiter: String }

#[rustfmt::skip] fn is_undefined_marker(v: &Value) -> bool {
    v.as_object().is_some_and(|o| o.len() == 1 && o.get("$undefined").and_then(Value::as_bool).is_some_and(|b| b))
}

#[rustfmt::skip] fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) => true,
        Value::Object(o) => {
            if is_undefined_marker(v) { return false; }
            if o.len() == 1 && let Some(m) = o.get("$num").and_then(Value::as_str) { return !matches!(m, "NaN" | "-0" | "0"); }
            if o.len() == 1 && let Some(u) = o.get("$utf16").and_then(Value::as_array) { return !u.is_empty(); }
            true
        }
    }
}

#[rustfmt::skip] fn js_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) if o.len() == 1 => {
            let units: Vec<u16> = o.get("$utf16")?.as_array()?.iter().map(|u| u.as_u64().and_then(|n| u16::try_from(n).ok())).collect::<Option<_>>()?;
            String::from_utf16(&units).ok()
        }
        _ => None,
    }
}

#[rustfmt::skip] fn resolve_options(options: &Value) -> Result<(Opts, bool), String> {
    let mut is_array_opts = false;
    let mut props: Vec<(&str, Value)> = Vec::new();
    if !is_undefined_marker(options) && js_truthy(options) {
        match options {
            Value::Array(_) => is_array_opts = true,
            Value::Object(m) => for k in ["strict", "end", "sensitive", "delimiter"] { if let Some(x) = m.get(k) { props.push((k, x.clone())); } },
            _ => {}
        }
    }
    let prop = |key: &str| -> Option<&Value> { props.iter().find(|(k, _)| *k == key).map(|(_, v)| v) };
    let strict = prop("strict").is_some_and(js_truthy);
    let end = !matches!(prop("end"), Some(Value::Bool(false)));
    let sensitive = prop("sensitive").is_some_and(js_truthy);
    let delimiter = match prop("delimiter").filter(|v| js_truthy(v)) {
        None => "/".to_string(),
        Some(v) => match js_string(v) { Some(s) => s, None => return Err("TypeError: str.replace is not a function".to_string()) },
    };
    Ok((Opts { strict, end, sensitive, delimiter }, is_array_opts))
}

#[rustfmt::skip] fn is_line_terminator(c: char) -> bool { matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}') }

#[rustfmt::skip] fn escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '.' | '+' | '*' | '?' | '=' | '^' | '!' | ':' | '$' | '{' | '}' | '(' | ')' | '[' | ']' | '|' | '/' | '\\') { out.push('\\'); }
        out.push(c);
    }
    out
}

#[rustfmt::skip] fn escape_group(group: &str) -> String {
    let mut out = String::with_capacity(group.len());
    for c in group.chars() {
        if matches!(c, '=' | '!' | ':' | '$' | '/' | '(' | ')') { out.push('\\'); }
        out.push(c);
    }
    out
}

#[rustfmt::skip] fn restrict_backtrack(delimiter: &str, prev_text: &str) -> String {
    let delim = escape_string(delimiter);
    if prev_text.is_empty() || prev_text.contains(delimiter) { format!("[^{}]+?", delim) }
    else { let prev = escape_string(prev_text); format!("{}|(?:(?!{})[^{}])+?", prev, prev, delim) }
}

#[rustfmt::skip] fn match_capture(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut i = start + 1;
    let (mut content, mut count) = (String::new(), 0usize);
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            let next = *chars.get(i + 1)?;
            if is_line_terminator(next) { return None; }
            content.push('\\'); content.push(next); i += 2; count += 1; continue;
        }
        if c == ')' { if count == 0 { return None; } return Some((content, i + 1)); }
        if c == '(' { return None; }
        content.push(c); i += 1; count += 1;
    }
    None
}

#[rustfmt::skip] struct Rest { name: Option<String>, capture: Option<String>, group: Option<String>, modifier: Option<char>, asterisk: bool }

#[rustfmt::skip] fn match_rest(chars: &[char], start: usize) -> Option<(usize, Rest)> {
    let c = *chars.get(start)?;
    if c == ':' {
        let mut i = start + 1;
        let name_start = i;
        while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') { i += 1; }
        if i == name_start { return None; }
        let name: String = chars[name_start..i].iter().collect();
        let mut capture = None;
        if chars.get(i) == Some(&'(') && let Some((cap, end)) = match_capture(chars, i) { capture = Some(cap); i = end; }
        let modifier = if matches!(chars.get(i), Some('+' | '*' | '?')) { let m = chars[i]; i += 1; Some(m) } else { None };
        return Some((i, Rest { name: Some(name), capture, group: None, modifier, asterisk: false }));
    }
    if c == '(' {
        let (group, mut i) = match_capture(chars, start)?;
        let modifier = if matches!(chars.get(i), Some('+' | '*' | '?')) { let m = chars[i]; i += 1; Some(m) } else { None };
        return Some((i, Rest { name: None, capture: None, group: Some(group), modifier, asterisk: false }));
    }
    if c == '*' { return Some((start + 1, Rest { name: None, capture: None, group: None, modifier: None, asterisk: true })); }
    None
}

#[rustfmt::skip] fn parse(source: &str, default_delimiter: &str) -> Vec<Token> {
    let chars: Vec<char> = source.chars().collect();
    let (mut tokens, mut path_buf, mut key, mut index, mut scan) = (Vec::new(), String::new(), 0u64, 0usize, 0usize);
    while scan < chars.len() {
        let c = chars[scan];
        if c == '\\' {
            if let Some(&next) = chars.get(scan + 1) && !is_line_terminator(next) {
                for &ch in &chars[index..scan] { path_buf.push(ch); }
                path_buf.push(next); index = scan + 2; scan = index; continue;
            }
            scan += 1; continue;
        }
        let (prefix, rest_start) = if c == '/' || c == '.' {
            if match_rest(&chars, scan + 1).is_some() { (Some(c), scan + 1) } else { scan += 1; continue; }
        } else { (None, scan) };
        let Some((end, rest)) = match_rest(&chars, rest_start) else { scan += 1; continue; };
        for &ch in &chars[index..scan] { path_buf.push(ch); }
        index = end;
        if !path_buf.is_empty() { tokens.push(Token::Text(std::mem::take(&mut path_buf))); }
        let next = chars.get(index).copied();
        let partial = match prefix { Some(p) => matches!(next, Some(n) if n != p), None => false };
        let repeat = matches!(rest.modifier, Some('+' | '*'));
        let optional = matches!(rest.modifier, Some('?' | '*'));
        let delimiter = match prefix { Some(p) => p.to_string(), None => default_delimiter.to_string() };
        let prev_text = match prefix {
            Some(p) => p.to_string(),
            None => match tokens.last() { Some(Token::Text(s)) => s.clone(), _ => String::new() },
        };
        let pattern = if let Some(cap) = rest.capture { escape_group(&cap) }
            else if let Some(group) = rest.group { escape_group(&group) }
            else if rest.asterisk { ".*".to_string() }
            else { restrict_backtrack(&delimiter, &prev_text) };
        let name = match rest.name { Some(s) => Name::Str(s), None => { let n = key; key += 1; Name::Num(n) } };
        tokens.push(Token::Key(Key { name, prefix: prefix.map(|p| p.to_string()).unwrap_or_default(), delimiter, optional, repeat, partial, asterisk: rest.asterisk, pattern }));
        scan = index;
    }
    if index < chars.len() { for &ch in &chars[index..] { path_buf.push(ch); } }
    if !path_buf.is_empty() { tokens.push(Token::Text(path_buf)); }
    tokens
}

#[rustfmt::skip] fn tokens_to_regexp(tokens: &[Token], opts: &Opts, keys_out: &mut Vec<Key>) -> Result<(String, String), String> {
    let mut route = String::new();
    for token in tokens {
        match token {
            Token::Text(s) => route.push_str(&escape_string(s)),
            Token::Key(k) => {
                keys_out.push(k.clone());
                let prefix = escape_string(&k.prefix);
                let mut capture = format!("(?:{})", k.pattern);
                if k.repeat { capture = format!("{}(?:{}{})*", capture, prefix, capture); }
                if k.optional {
                    capture = if !k.partial { format!("(?:{}({}))?", prefix, capture) } else { format!("{}({})?", prefix, capture) };
                } else { capture = format!("{}({})", prefix, capture); }
                route.push_str(&capture);
            }
        }
    }
    let delimiter = escape_string(&opts.delimiter);
    let ends_with_delimiter = route.ends_with(&delimiter);
    if !opts.strict {
        if ends_with_delimiter { route.truncate(route.len() - delimiter.len()); }
        route.push_str(&format!("(?:{}(?=$))?", delimiter));
    }
    if opts.end { route.push('$'); }
    else if !(opts.strict && ends_with_delimiter) { route.push_str(&format!("(?={}|$)", delimiter)); }
    let source = format!("^{}", route);
    let flags = if opts.sensitive { "" } else { "i" }.to_string();
    validate_js_regex(&source)?;
    Ok((escape_regexp_source(&source), flags))
}

#[rustfmt::skip] fn regex_error(source: &str, reason: &str) -> String {
    format!("SyntaxError: Invalid regular expression: /{source}/: {reason}")
}

#[rustfmt::skip] fn parse_class_item(chars: &[char], at: usize) -> Result<(Option<char>, usize), &'static str> {
    let c = *chars.get(at).ok_or("\\ at end of pattern")?;
    if c != '\\' { return Ok((Some(c), at + 1)); }
    let next = *chars.get(at + 1).ok_or("\\ at end of pattern")?;
    if matches!(next, 'd' | 'D' | 's' | 'S' | 'w' | 'W') { return Ok((None, at + 2)); }
    let simple = match next { 'n' => Some('\n'), 'r' => Some('\r'), 't' => Some('\t'), 'f' => Some('\u{000c}'), 'v' => Some('\u{000b}'), 'b' => Some('\u{0008}'), '0' => Some('\0'), _ => None };
    if let Some(ch) = simple { return Ok((Some(ch), at + 2)); }
    if next == 'x' && let (Some(a), Some(b)) = (chars.get(at + 2).and_then(|c| c.to_digit(16)), chars.get(at + 3).and_then(|c| c.to_digit(16))) {
        return Ok((char::from_u32(a * 16 + b), at + 4));
    }
    if next == 'u' && let (Some(a), Some(b), Some(c), Some(d)) = (
        chars.get(at + 2).and_then(|c| c.to_digit(16)), chars.get(at + 3).and_then(|c| c.to_digit(16)),
        chars.get(at + 4).and_then(|c| c.to_digit(16)), chars.get(at + 5).and_then(|c| c.to_digit(16)),
    ) { return Ok((char::from_u32((a << 12) | (b << 8) | (c << 4) | d), at + 6)); }
    Ok((Some(next), at + 2))
}

#[rustfmt::skip] fn code_unit(c: char) -> u32 { let mut buf = [0u16; 2]; let units = c.encode_utf16(&mut buf); u32::from(units[0]) }

#[rustfmt::skip] fn parse_class(chars: &[char], start: usize, source: &str) -> Result<usize, String> {
    let (n, mut i) = (chars.len(), start + 1);
    if i < n && chars[i] == '^' { i += 1; }
    let (mut first, mut prev) = (true, None::<Option<char>>);
    loop {
        if i >= n { return Err(regex_error(source, "Unterminated character class")); }
        let c = chars[i];
        if c == ']' { return Ok(i + 1); }
        if c == '-' && !first && i + 1 < n && chars[i + 1] != ']' {
            let (item, next_i) = parse_class_item(chars, i + 1).map_err(|e| regex_error(source, e))?;
            if let (Some(Some(a)), Some(b)) = (prev, item) && code_unit(a) > code_unit(b) {
                return Err(regex_error(source, "Range out of order in character class"));
            }
            prev = Some(None); i = next_i; first = false; continue;
        }
        let (item, next_i) = parse_class_item(chars, i).map_err(|e| regex_error(source, e))?;
        prev = Some(item); i = next_i; first = false;
    }
}

#[rustfmt::skip] fn parse_brace_quantifier(chars: &[char], start: usize) -> Option<(usize, u64, Option<u64>)> {
    let (n, mut i) = (chars.len(), start + 1);
    let d1 = i;
    while i < n && chars[i].is_ascii_digit() { i += 1; }
    if i == d1 { return None; }
    let nums = |a: &[char]| -> u64 { a.iter().fold(0u64, |x, c| x.saturating_mul(10).saturating_add(u64::from(c.to_digit(10).unwrap_or(0)))) };
    let min = nums(&chars[d1..i]);
    if i < n && chars[i] == '}' { return Some((i + 1, min, Some(min))); }
    if i < n && chars[i] == ',' {
        i += 1; let d2 = i;
        while i < n && chars[i].is_ascii_digit() { i += 1; }
        if i < n && chars[i] == '}' {
            if i == d2 { return Some((i + 1, min, None)); }
            return Some((i + 1, min, Some(nums(&chars[d2..i]))));
        }
    }
    None
}

#[rustfmt::skip] #[derive(Clone, Copy, PartialEq)]
enum QState { Cannot, Can, After }

#[rustfmt::skip] fn validate_js_regex(source: &str) -> Result<(), String> {
    let chars: Vec<char> = source.chars().collect();
    let (n, mut i, mut groups, mut state) = (chars.len(), 0usize, 0usize, QState::Cannot);
    while i < n {
        let c = chars[i];
        match c {
            '\\' => {
                i += 1;
                if i >= n { return Err(regex_error(source, "\\ at end of pattern")); }
                i += 1; state = QState::Can;
            }
            '[' => { i = parse_class(&chars, i, source)?; state = QState::Can; }
            '(' => {
                i += 1;
                if i < n && chars[i] == '?' {
                    i += 1;
                    if i >= n { return Err(regex_error(source, "Invalid group")); }
                    match chars[i] {
                        ':' | '=' | '!' => i += 1,
                        '<' => {
                            i += 1;
                            if i < n && matches!(chars[i], '=' | '!') { i += 1; }
                            else {
                                let start = i;
                                while i < n && chars[i] != '>' { i += 1; }
                                if i >= n || i == start { return Err(regex_error(source, "Invalid capture group name")); }
                                i += 1;
                            }
                        }
                        _ => return Err(regex_error(source, "Invalid group")),
                    }
                }
                groups += 1; state = QState::Cannot;
            }
            ')' => {
                if groups == 0 { return Err(regex_error(source, "Unmatched ')'")); }
                groups -= 1; i += 1; state = QState::Can;
            }
            '|' => { i += 1; state = QState::Cannot; }
            '^' | '$' => { i += 1; state = QState::Cannot; }
            '*' | '+' | '?' => match state {
                QState::Can => { state = QState::After; i += 1; }
                QState::After if c == '?' => i += 1,
                _ => return Err(regex_error(source, "Nothing to repeat")),
            },
            '{' => {
                if let Some((end, min, max)) = parse_brace_quantifier(&chars, i) {
                    if state != QState::Can { return Err(regex_error(source, "Nothing to repeat")); }
                    if max.is_some_and(|m| m < min) { return Err(regex_error(source, "numbers out of order in {} quantifier")); }
                    i = end; state = QState::After;
                } else { i += 1; state = QState::Can; }
            }
            _ => { i += 1; state = QState::Can; }
        }
    }
    if groups != 0 { return Err(regex_error(source, "Unterminated group")); }
    Ok(())
}

#[rustfmt::skip] fn escape_regexp_source(source: &str) -> String {
    if source.is_empty() { return "(?:)".to_string(); }
    let chars: Vec<char> = source.chars().collect();
    let (mut out, mut i) = (String::with_capacity(source.len()), 0usize);
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if let Some(&next) = chars.get(i + 1) {
                match next {
                    '\n' => out.push_str("\\n"), '\r' => out.push_str("\\r"),
                    '\u{2028}' => out.push_str("\\u2028"), '\u{2029}' => out.push_str("\\u2029"),
                    '/' => out.push_str("\\/"), _ => { out.push('\\'); out.push(next); }
                }
                i += 2;
            } else { out.push('\\'); i += 1; }
            continue;
        }
        match c {
            '/' => out.push_str("\\/"), '\n' => out.push_str("\\n"), '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"), '\u{2029}' => out.push_str("\\u2029"), _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// Implementation of `compileRoutePath`.
///
/// When `options` is an array it is treated as the `keys` array
/// and appends key objects to it; this implementation takes it by `&mut` and does the same.
#[rustfmt::skip]
pub fn compile_route_path(path: String, options: &mut serde_json::Value) -> Result<crate::js::RegExp, String> {
    let (opts, is_array_opts) = resolve_options(options)?;
    let tokens = parse(&path, &opts.delimiter);
    let mut keys = Vec::new();
    let result = tokens_to_regexp(&tokens, &opts, &mut keys);
    if is_array_opts && let Value::Array(arr) = options { for k in &keys { arr.push(k.to_json()); } }
    let (source, flags) = result?;
    Ok(crate::js::RegExp { source, flags })
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use super::*;
    fn opt(v: Option<Value>) -> Value { match v { Some(x) => x, None => serde_json::json!({"$undefined": true}) } }
    fn ok(path: &str, opts: Option<Value>) -> crate::js::RegExp {
        let mut o = opt(opts);
        let r = compile_route_path(path.to_string(), &mut o);
        assert!(r.is_ok(), "unexpected error: {:?}", r.as_ref().err());
        let mut out = crate::js::RegExp::default();
        if let Ok(x) = r { out = x; }
        out
    }
    fn err(path: &str, opts: Option<Value>) -> String {
        let mut o = opt(opts);
        let r = compile_route_path(path.to_string(), &mut o);
        assert!(r.is_err());
        let mut out = String::new();
        if let Err(e) = r { out = e; }
        out
    }
    #[test] fn basic_optional_and_repeat_params() {
        let r = ok("/user/:id?/:name+", None);
        assert_eq!(r.flags, "i");
        assert_eq!(r.source, "^\\/user(?:\\/((?:[^\\/]+?)))?\\/((?:[^\\/]+?)(?:\\/(?:[^\\/]+?))*)(?:\\/(?=$))?$");
    }
    #[test] fn options_flags_and_delimiter() {
        let r = ok("/user/:id", Some(serde_json::json!({"strict": true, "end": false, "sensitive": true, "delimiter": "."})));
        assert_eq!(r.flags, "");
        assert_eq!(r.source, "^\\/user\\/((?:[^\\/]+?))(?=\\.|$)");
        assert_eq!(ok(":id", Some(serde_json::json!({"delimiter": "."}))).source, "^((?:[^\\.]+?))(?:\\.(?=$))?$");
        assert_eq!(ok(":id", Some(serde_json::json!({"strict": 1}))).source, "^((?:[^\\/]+?))$");
        assert!(ok(":id", Some(serde_json::json!({"end": 0}))).source.ends_with('$'));
    }
    #[test] fn restrict_backtrack_and_escapes() {
        assert_eq!(ok("a:b:c", None).source, "^a((?:a|(?:(?!a)[^\\/])+?))((?:[^\\/]+?))(?:\\/(?=$))?$");
        assert_eq!(ok("\\:id", None).source, "^\\:id(?:\\/(?=$))?$");
        assert_eq!(ok("\\a", None).source, "^a(?:\\/(?=$))?$");
        assert_eq!(ok("\\", None).source, "^\\\\(?:\\/(?=$))?$");
        assert_eq!(ok("\\\n", None).source, "^\\\\\\n(?:\\/(?=$))?$");
        assert_eq!(ok("\u{2028}", None).source, "^\\u2028(?:\\/(?=$))?$");
    }
    #[test] fn inline_patterns_and_astral_text() {
        assert_eq!(ok("/:publisher(@[A-Za-z0-9_]+)?/:name", None).source, "^(?:\\/((?:@[A-Za-z0-9_]+)))?\\/((?:[^\\/]+?))(?:\\/(?=$))?$");
        assert_eq!(ok("/:x(a=b)", None).source, "^\\/((?:a\\=b))(?:\\/(?=$))?$");
        assert_eq!(ok("/:x(a\\/b)", None).source, "^\\/((?:a\\\\\\/b))(?:\\/(?=$))?$");
        assert_eq!(ok("\\\u{1f600}/:x", None).source, "^😀\\/((?:[^\\/]+?))(?:\\/(?=$))?$");
        assert_eq!(ok("", None).source, "^(?:\\/(?=$))?$");
        assert_eq!(ok("", Some(serde_json::json!({"strict": true}))).source, "^$");
    }
    #[test] fn option_shapes_and_markers() {
        assert_eq!(ok("/user/:id", Some(serde_json::json!({"$undefined": true}))).source, "^\\/user\\/((?:[^\\/]+?))(?:\\/(?=$))?$");
        assert_eq!(ok("/user/:id", Some(Value::Bool(true))).source, "^\\/user\\/((?:[^\\/]+?))(?:\\/(?=$))?$");
        assert_eq!(ok("/user/:id", Some(serde_json::json!({"strict": {"$undefined": true}}))).source, "^\\/user\\/((?:[^\\/]+?))(?:\\/(?=$))?$");
        assert_eq!(ok("/user/:id", Some(Value::Null)).source, "^\\/user\\/((?:[^\\/]+?))(?:\\/(?=$))?$");
    }
    #[test] fn mutates_array_options() {
        let mut opts = serde_json::json!(["keep", 1]);
        assert!(compile_route_path("/a/:b?/:c*".to_string(), &mut opts).is_ok());
        assert!(matches!(opts, Value::Array(_)));
        let Value::Array(arr) = opts else { return; };
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[2]["name"], serde_json::json!("b"));
        assert_eq!(arr[2]["optional"], serde_json::json!(true));
        assert_eq!(arr[3]["repeat"], serde_json::json!(true));
        assert_eq!(arr[3]["pattern"], serde_json::json!("[^\\/]+?"));
        let mut star = serde_json::json!([]);
        let _ = compile_route_path("/*".to_string(), &mut star);
        assert!(matches!(star, Value::Array(_)));
        let Value::Array(arr) = star else { return; };
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["name"], serde_json::json!(0));
        assert_eq!(arr[0]["asterisk"], serde_json::json!(true));
    }
    #[test] fn errors_match_expected_classes() {
        assert!(err("/x/:id([abc)", None).starts_with("SyntaxError: "));
        assert!(err(":id", Some(serde_json::json!({"delimiter": "z-a"}))).contains("Range out of order"));
        assert!(err("/x/:id(a{2,1})", None).contains("numbers out of order"));
        assert!(err("/x/:id(a**)b", None).contains("Nothing to repeat"));
        assert!(err("/x/:id(a\\)b)", None).contains("Unmatched ')'"));
        assert_eq!(err("", Some(serde_json::json!({"delimiter": 5}))), "TypeError: str.replace is not a function");
    }
}
