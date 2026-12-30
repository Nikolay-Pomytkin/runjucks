//! Nunjucks/JavaScript regular expressions, including UTF-16 and stateful matching semantics.

use crate::errors::{Result, RunjucksError};
use crate::renderer::RenderState;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub(crate) fn validate_flags(flags: &str) -> Result<()> {
    let mut seen = 0u32;
    for c in flags.chars() {
        let Some(bit) = "dgimsuvy".find(c) else {
            return Err(RunjucksError::new(format!("invalid regex flags: {flags}")));
        };
        if seen & (1 << bit) != 0 {
            return Err(RunjucksError::new(format!(
                "invalid regex: duplicate flag '{c}' in '{flags}'"
            )));
        }
        seen |= 1 << bit;
    }
    if flags.contains('u') && flags.contains('v') {
        return Err(RunjucksError::new(
            "invalid regex: flags 'u' and 'v' cannot be combined",
        ));
    }
    Ok(())
}

pub(crate) struct JsRegex {
    re: regress::Regex,
    global: bool,
    sticky: bool,
    unicode: bool,
}

type Cache = HashMap<String, HashMap<String, Rc<JsRegex>>>;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(HashMap::new());
}

pub(crate) fn compiled(pattern: &str, flags: &str) -> Result<Rc<JsRegex>> {
    if let Some(re) = CACHE.with(|cache| {
        cache
            .borrow()
            .get(pattern)
            .and_then(|m| m.get(flags))
            .cloned()
    }) {
        return Ok(re);
    }
    validate_flags(flags)?;
    // In non-Unicode JavaScript regexes, astral characters are two UTF-16 code units.
    let units = if flags.contains('u') || flags.contains('v') {
        pattern.chars().map(u32::from).collect::<Vec<_>>()
    } else {
        legacy_pattern_units(pattern)
    };
    let re = regress::Regex::from_unicode(units.iter().copied(), flags)
        .map_err(|e| RunjucksError::new(format!("invalid regex: {e}")))?;
    let re = Rc::new(JsRegex {
        re,
        global: flags.contains('g'),
        sticky: flags.contains('y'),
        unicode: flags.contains('u') || flags.contains('v'),
    });
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if pattern.len() <= 4096 {
            let count: usize = cache.values().map(|m| m.len()).sum();
            if count >= 128 {
                cache.clear();
            }
            cache
                .entry(pattern.to_string())
                .or_default()
                .insert(flags.to_string(), Rc::clone(&re));
        }
    });
    Ok(re)
}

fn legacy_pattern_units(pattern: &str) -> Vec<u32> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let escape = |i: usize| -> Option<u32> {
        if chars.get(i) != Some(&'\\') || chars.get(i + 1) != Some(&'u') {
            return None;
        }
        let digits = chars.get(i + 2..i + 6)?;
        if !digits.iter().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(&digits.iter().collect::<String>(), 16).ok()
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if let (Some(h), Some(l)) = (escape(i), escape(i + 6)) {
                if (0xD800..=0xDBFF).contains(&h) && (0xDC00..=0xDFFF).contains(&l) {
                    out.extend([h, l]);
                    i += 12;
                    continue;
                }
            }
            out.push(c as u32);
            if let Some(n) = chars.get(i + 1) {
                if (*n as u32) > 0xFFFF {
                    out.pop();
                    let mut buf = [0u16; 2];
                    let pair = n.encode_utf16(&mut buf);
                    out.push(c as u32);
                    out.push(pair[0] as u32);
                    out.push(pair[1] as u32);
                } else {
                    out.push(*n as u32);
                }
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if (c as u32) > 0xFFFF {
            let mut buf = [0u16; 2];
            out.extend(c.encode_utf16(&mut buf).iter().map(|u| *u as u32));
        } else {
            out.push(c as u32);
        }
        i += 1;
    }
    out
}

pub(crate) fn canonical_flags(flags: &str) -> String {
    "dgimsuvy".chars().filter(|c| flags.contains(*c)).collect()
}

pub(crate) fn source(pattern: &str) -> String {
    if pattern.is_empty() {
        return "(?:)".to_string();
    }
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        let (escaped, c) = if c == '\\' {
            match chars.next() {
                Some(n) => (true, n),
                None => {
                    out.push('\\');
                    break;
                }
            }
        } else {
            (false, c)
        };
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            '/' if !escaped && !in_class => out.push_str("\\/"),
            _ => {
                if escaped {
                    out.push('\\');
                } else if c == '[' {
                    in_class = true;
                } else if c == ']' {
                    in_class = false;
                }
                out.push(c);
            }
        }
    }
    out
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

impl JsRegex {
    fn exec(&self, text: &[u16], last_index: &mut usize) -> Option<regress::Match> {
        let stateful = self.global || self.sticky;
        let start = if stateful { *last_index } else { 0 };
        let found = if start > text.len() {
            None
        } else if self.unicode {
            self.re.find_from_utf16(text, start).next()
        } else {
            self.re.find_from_ucs2(text, start).next()
        };
        let found = found.filter(|m| !self.sticky || m.start() == start);
        if stateful {
            *last_index = found.as_ref().map(|m| m.end()).unwrap_or(0);
        }
        found
    }

    fn advance(&self, text: &[u16], index: usize) -> usize {
        if self.unicode
            && index + 1 < text.len()
            && (0xD800..=0xDBFF).contains(&text[index])
            && (0xDC00..=0xDFFF).contains(&text[index + 1])
        {
            index + 2
        } else {
            index + 1
        }
    }

    fn replace(&self, hay: &str, replacement: &str, last_index: &mut usize) -> String {
        let out = self.replace_utf16(utf16(hay), utf16(replacement), last_index);
        String::from_utf16_lossy(&out)
    }

    fn replace_utf16(
        &self,
        text: Vec<u16>,
        replacement: Vec<u16>,
        last_index: &mut usize,
    ) -> Vec<u16> {
        if self.global {
            *last_index = 0;
        }
        let mut out: Vec<u16> = Vec::with_capacity(text.len());
        let mut end = 0usize;
        let mut matched = false;
        while let Some(m) = self.exec(&text, last_index) {
            matched = true;
            out.extend_from_slice(&text[end..m.start()]);
            substitute(&mut out, &text, &m, &replacement);
            end = m.end();
            if !self.global {
                break;
            }
            if m.start() == m.end() {
                *last_index = self.advance(&text, m.end());
            }
        }
        if !matched {
            return text;
        }
        out.extend_from_slice(&text[end..]);
        out
    }
}

/// ECMAScript GetSubstitution.
fn substitute(out: &mut Vec<u16>, text: &[u16], m: &regress::Match, replacement: &[u16]) {
    let digit = |i: usize| -> Option<usize> {
        replacement
            .get(i)
            .filter(|c| (b'0' as u16..=b'9' as u16).contains(c))
            .map(|c| (*c - b'0' as u16) as usize)
    };
    let mut i = 0;
    while i < replacement.len() {
        if replacement[i] != b'$' as u16 || i + 1 == replacement.len() {
            out.push(replacement[i]);
            i += 1;
            continue;
        }
        let next = replacement[i + 1];
        let simple: Option<Vec<u16>> = match u8::try_from(next).unwrap_or(0) {
            b'$' => Some(vec![next]),
            b'&' => Some(text[m.range()].to_vec()),
            96 => Some(text[..m.start()].to_vec()),
            b'\'' => Some(text[m.end()..].to_vec()),
            _ => None,
        };
        if let Some(s) = simple {
            out.extend(s);
            i += 2;
            continue;
        }
        if let Some(first) = digit(i + 1) {
            let two = digit(i + 2).map(|d| first * 10 + d);
            let selected = match two {
                Some(n) if n >= 1 && n <= m.captures.len() => Some((n, 3)),
                _ if first >= 1 && first <= m.captures.len() => Some((first, 2)),
                _ => None,
            };
            if let Some((n, consumed)) = selected {
                if let Some(range) = m.group(n) {
                    out.extend_from_slice(&text[range]);
                }
                i += consumed;
                continue;
            }
        } else if next == b'<' as u16 && m.named_groups().next().is_some() {
            if let Some(offset) = replacement[i + 2..].iter().position(|c| *c == b'>' as u16) {
                let name_end = i + 2 + offset;
                let name = String::from_utf16_lossy(&replacement[i + 2..name_end]);
                if let Some((_, Some(range))) = m.named_groups().find(|(n, _)| *n == name) {
                    out.extend_from_slice(&text[range]);
                }
                i = name_end + 1;
                continue;
            }
        }
        out.push(replacement[i]);
        i += 1;
    }
}

fn regex_id(v: &Value) -> Option<usize> {
    v.get("rid").and_then(Value::as_u64).map(|n| n as usize)
}

pub(crate) fn literal_value(
    state: &mut RenderState<'_>,
    pattern: &str,
    flags: &str,
) -> Result<Value> {
    compiled(pattern, flags)?;
    let mut v = json!({
        crate::value::RJ_REGEXP: true,
        "pattern": pattern,
        "flags": canonical_flags(flags),
    });
    if flags.contains('g') || flags.contains('y') {
        let id = state.regex_last_indices.len();
        state.regex_last_indices.push(0);
        v["rid"] = json!(id);
    }
    Ok(v)
}

fn take_index(state: &RenderState<'_>, v: &Value) -> usize {
    regex_id(v)
        .and_then(|id| state.regex_last_indices.get(id).copied())
        .unwrap_or(0)
}

fn store_index(state: &mut RenderState<'_>, v: &Value, index: usize) {
    if let Some(slot) = regex_id(v).and_then(|id| state.regex_last_indices.get_mut(id)) {
        *slot = index;
    }
}

fn regex_utf16(v: &Value) -> Vec<u16> {
    if let Value::Array(items) = v {
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push(b',' as u16);
            }
            if !item.is_null() && !crate::value::is_undefined_value(item) {
                out.extend(regex_utf16(item));
            }
        }
        out
    } else {
        crate::value::filter_utf16(v)
    }
}

pub(crate) fn test_value(state: &mut RenderState<'_>, v: &Value, args: &[Value]) -> Result<Value> {
    let (pattern, flags) = crate::value::regexp_pattern_flags(v)
        .ok_or_else(|| RunjucksError::new("invalid regex value"))?;
    let re = compiled(&pattern, &flags)?;
    let text = match args.first() {
        Some(v) if crate::value::carries_surrogates(v) => regex_utf16(v),
        Some(v) => utf16(&crate::value::js_to_string(v)),
        None => utf16("undefined"),
    };
    let mut index = take_index(state, v);
    let matched = re.exec(&text, &mut index).is_some();
    store_index(state, v, index);
    Ok(Value::Bool(matched))
}

pub(crate) fn property(state: &RenderState<'_>, v: &Value, attr: &str) -> Option<Value> {
    let (pattern, flags) = crate::value::regexp_pattern_flags(v)?;
    Some(match attr {
        "lastIndex" => json!(take_index(state, v)),
        "source" => Value::String(source(&pattern)),
        "flags" => Value::String(canonical_flags(&flags)),
        "global" => Value::Bool(flags.contains('g')),
        "ignoreCase" => Value::Bool(flags.contains('i')),
        "multiline" => Value::Bool(flags.contains('m')),
        "sticky" => Value::Bool(flags.contains('y')),
        "dotAll" => Value::Bool(flags.contains('s')),
        "unicode" => Value::Bool(flags.contains('u')),
        "hasIndices" => Value::Bool(flags.contains('d')),
        "unicodeSets" => Value::Bool(flags.contains('v')),
        _ => crate::value::undefined_value(),
    })
}

/// Replace using the current render's regex state. Returns None for non-regex replacements.
pub(crate) fn replace_value(
    state: Option<&mut RenderState<'_>>,
    input: &Value,
    args: &[Value],
) -> Option<Result<Value>> {
    let from = args.first()?;
    let (pattern, flags) = crate::value::regexp_pattern_flags(from)?;
    Some((|| {
        let re = compiled(&pattern, &flags)?;
        let hay: Vec<u16> = match input {
            Value::String(s) => utf16(s),
            _ if crate::value::encoded_output_of(input).is_some()
                || crate::value::surrogate_unit_of(input).is_some() =>
            {
                crate::value::filter_utf16(input)
            }
            _ if crate::value::is_marked_safe(input) => {
                utf16(&crate::value::value_to_string_raw(input))
            }
            _ => {
                return Err(RunjucksError::new(
                    "replace with a regular expression requires a string",
                ));
            }
        };
        let replacement = args
            .get(1)
            .map(|v| {
                if crate::value::encoded_output_of(v).is_some()
                    || crate::value::surrogate_unit_of(v).is_some()
                {
                    crate::value::filter_utf16(v)
                } else {
                    utf16(&crate::value::js_to_string(v))
                }
            })
            .unwrap_or_else(|| utf16("undefined"));
        let mut index = state.as_deref().map(|s| take_index(s, from)).unwrap_or(0);
        let out = re.replace_utf16(hay, replacement, &mut index);
        if let Some(state) = state {
            store_index(state, from, index);
        }
        Ok(crate::value::filter_value_from_utf16(&out, false))
    })())
}

pub(crate) fn try_stateful_replace(
    env: &crate::environment::Environment,
    state: &mut RenderState<'_>,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Option<Result<Value>> {
    if name == "replace" && !env.custom_filters.contains_key(name) {
        replace_value(Some(state), input, args)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_javascript_flags() {
        for f in [
            "", "g", "i", "m", "s", "u", "y", "d", "v", "dgimsuy", "gimsvy",
        ] {
            assert!(compiled("a", f).is_ok(), "{f}");
        }
        for f in ["gg", "ii", "mm", "ss", "uu", "yy", "uv", "x", "G", "ig "] {
            assert!(compiled("a", f).is_err(), "{f}");
        }
        assert_eq!(canonical_flags("yimsg"), "gimsy");
    }

    fn matches(pattern: &str, flags: &str, text: &str) -> bool {
        compiled(pattern, flags)
            .unwrap()
            .exec(&utf16(text), &mut 0)
            .is_some()
    }

    #[test]
    fn dot_all_and_unicode_flags() {
        assert!(!matches("a.b", "", "a\nb"));
        assert!(matches("a.b", "s", "a\nb"));
        assert!(!matches(r"^\p{L}+$", "", "abc"));
        assert!(matches(r"^\p{L}+$", "u", "абв"));
        assert!(matches("^.$", "u", "😀"));
        assert!(!matches("^.$", "", "😀"));
        assert!(matches("^..$", "", "😀"));
        assert!(matches("😀", "", "😀"));
        assert!(matches("😀", "u", "😀"));
        assert!(compiled(r"[\-]", "u").is_ok());
        assert!(compiled(r"\-", "u").is_err());
        assert!(compiled(r"\a", "u").is_err());
        assert!(compiled(r"\a", "").is_ok());
    }

    #[test]
    fn sticky_and_global_indices_use_utf16() {
        for flags in ["g", "y", "u"] {
            let re = compiled("a", flags).unwrap();
            let text = utf16("😀aa");
            let mut index = 2;
            assert!(re.exec(&text, &mut index).is_some());
            assert_eq!(index, if flags == "u" { 2 } else { 3 });
        }
        let re = compiled("a", "y").unwrap();
        let mut index = 0;
        assert!(re.exec(&utf16("ba"), &mut index).is_none());
        assert_eq!(index, 0);
        index = 99;
        assert!(re.exec(&utf16("a"), &mut index).is_none());
        assert_eq!(index, 0);
    }

    #[test]
    fn unicode_empty_global_replacement() {
        let re = compiled("", "gu").unwrap();
        let mut index = 5;
        assert_eq!(re.replace("😀a", "-", &mut index), "-😀-a-");
        assert_eq!(index, 0);
    }

    #[test]
    fn normalized_regex_source() {
        assert_eq!(source(""), "(?:)");
        assert_eq!(source("a/b"), r"a\/b");
        assert_eq!(source("[/]"), "[/]");
        assert_eq!(source("a\nb"), r"a\nb");
        assert_eq!(source(r"a\/b"), r"a\/b");
    }
}
