//! Embedded CLDR-derived data for compact numbers, exponents, measurement units, and currencies.
use std::collections::HashMap;
use std::sync::OnceLock;

type Data = HashMap<String, Vec<&'static str>>;

fn data() -> &'static Data {
    static DATA: OnceLock<Data> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut map = HashMap::new();
        for line in include_str!("js_locale_data.tsv")
            .lines()
            .chain(include_str!("js_currency_data.tsv").lines())
        {
            let fields: Vec<&'static str> = line.split('\t').collect();
            let key_len = if fields[0] == "E" { 2 } else { 5 };
            map.insert(fields[..key_len].join("\t"), fields[key_len..].to_vec());
        }
        map
    })
}

pub(crate) const UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

pub(crate) fn locale(tag: &str) -> String {
    let lower = tag.to_ascii_lowercase();
    let mut parts = lower.split(['-', '_']);
    let lang = parts.next().unwrap_or("en");
    let region = parts.next().unwrap_or("");
    match (lang, region) {
        ("en", "in") => "en-IN".to_string(),
        ("pt", "pt") => "pt-PT".to_string(),
        _ => {
            if [
                "en", "de", "es", "it", "pt", "nl", "id", "tr", "da", "el", "ro", "hr", "fr", "ru",
                "pl", "uk", "cs", "fi", "sv", "hi", "ja", "zh", "ko",
            ]
            .contains(&lang)
            {
                lang.to_string()
            } else {
                "en".to_string()
            }
        }
    }
}

fn lookup(
    kind: &str,
    loc: &str,
    display: &str,
    plural: &str,
    name: &str,
) -> Option<&'static [&'static str]> {
    let d = data();
    d.get(&format!("{kind}\t{loc}\t{display}\t{plural}\t{name}"))
        .or_else(|| {
            if plural != "other" {
                d.get(&format!("{kind}\t{loc}\t{display}\tother\t{name}"))
            } else {
                None
            }
        })
        .map(Vec::as_slice)
}

pub(crate) fn plural(loc: &str, int: &str, frac: &str) -> &'static str {
    let digits = int.trim_start_matches('0');
    let last = |n: usize| -> u32 {
        let start = digits.len().saturating_sub(n);
        digits[start..].parse().unwrap_or(0)
    };
    let i10 = last(1);
    let i100 = last(2);
    let integer = frac.is_empty();
    let zero = digits.is_empty() && frac.bytes().all(|b| b == b'0');
    let one = digits == "1" && frac.bytes().all(|b| b == b'0');
    let million = integer && !digits.is_empty() && digits.ends_with("000000");
    match loc {
        "id" | "ja" | "zh" | "ko" => "other",
        "fr" => {
            if digits.is_empty() || digits == "1" {
                "one"
            } else if million {
                "many"
            } else {
                "other"
            }
        }
        "pt" => {
            if digits.is_empty() || digits == "1" {
                "one"
            } else if million {
                "many"
            } else {
                "other"
            }
        }
        "es" => {
            if one {
                "one"
            } else if million {
                "many"
            } else {
                "other"
            }
        }
        "it" | "pt-PT" => {
            if one && integer {
                "one"
            } else if million {
                "many"
            } else {
                "other"
            }
        }
        "hi" => {
            if digits.is_empty() || one {
                "one"
            } else {
                "other"
            }
        }
        "tr" | "el" => {
            if one {
                "one"
            } else {
                "other"
            }
        }
        "da" => {
            let trimmed = frac.trim_end_matches('0');
            if one || (!trimmed.is_empty() && (digits.is_empty() || digits == "1")) {
                "one"
            } else {
                "other"
            }
        }
        "ro" => {
            if one && integer {
                "one"
            } else if !integer || zero || (1..=19).contains(&i100) {
                "few"
            } else {
                "other"
            }
        }
        "ru" | "uk" => {
            if !integer {
                "other"
            } else if i10 == 1 && i100 != 11 {
                "one"
            } else if (2..=4).contains(&i10) && !(12..=14).contains(&i100) {
                "few"
            } else {
                "many"
            }
        }
        "pl" => {
            if !integer {
                "other"
            } else if one {
                "one"
            } else if (2..=4).contains(&i10) && !(12..=14).contains(&i100) {
                "few"
            } else {
                "many"
            }
        }
        "cs" => {
            if !integer {
                "many"
            } else if one {
                "one"
            } else if matches!(digits, "2" | "3" | "4") {
                "few"
            } else {
                "other"
            }
        }
        "hr" => {
            let f = frac.replace('.', "");
            let (a, b) = if integer {
                (i10, i100)
            } else {
                let n1 = f[f.len().saturating_sub(1)..].parse().unwrap_or(0);
                let n2 = f[f.len().saturating_sub(2)..].parse().unwrap_or(0);
                (n1, n2)
            };
            if a == 1 && b != 11 {
                "one"
            } else if (2..=4).contains(&a) && !(12..=14).contains(&b) {
                "few"
            } else {
                "other"
            }
        }
        _ => {
            if one && integer {
                "one"
            } else {
                "other"
            }
        }
    }
}

pub(crate) fn compact(
    loc: &str,
    display: &str,
    magnitude: Option<i32>,
    plural: &str,
) -> Option<(i32, &'static str)> {
    let m = magnitude?;
    if m < 0 {
        return None;
    }
    let name = m.min(20).to_string();
    let row = lookup("C", loc, display, plural, &name)?;
    Some((row[0].parse().ok()?, row[1]))
}

pub(crate) fn exponent(loc: &str, exp: i32) -> String {
    let (sep, minus) = data()
        .get(&format!("E\t{loc}"))
        .map(|r| (r[0], r[1]))
        .unwrap_or(("E", "-"));
    if exp < 0 {
        format!("{sep}{minus}{}", exp.unsigned_abs())
    } else {
        format!("{sep}{exp}")
    }
}

/// Localized currency-name pattern and the name for the displayed plural category.
pub(crate) fn currency_name(
    loc: &str,
    tag: &str,
    plural: &str,
    code: &str,
    compact: bool,
) -> (&'static str, String) {
    let loc = if tag.to_ascii_lowercase().replace('_', "-") == "tr-tr" {
        "tr-TR"
    } else {
        loc
    };
    let parent = match loc {
        "en-IN" => "en",
        "pt-PT" => "pt",
        "tr-TR" => "tr",
        _ => loc,
    };
    let name = lookup("N", loc, "name", plural, code)
        .or_else(|| lookup("N", parent, "name", plural, code))
        .map(|r| r[0].to_string())
        .unwrap_or_else(|| {
            // Romanian inserts a connective before unknown currency codes for some counts.
            if loc == "ro" && plural == "other" {
                format!("de {code}")
            } else {
                code.to_string()
            }
        });
    let pattern = if compact {
        let base = if loc == "tr-TR" { "tr" } else { loc };
        lookup_exact("P", base, "standard", "other", "currency")
    } else {
        lookup_exact("P", loc, "name", plural, code)
            .or_else(|| lookup_exact("P", loc, "name", "other", code))
            .or_else(|| lookup_exact("P", loc, "standard", "other", "currency"))
    }
    .map(|r| r[0])
    .unwrap_or("{0} {1}");
    let name = if compact {
        lookup("N", loc, "compact", plural, code)
            .map(|r| r[0].to_string())
            .unwrap_or(name)
    } else {
        name
    };
    (pattern, name)
}

pub(crate) fn valid_unit(unit: &str) -> bool {
    if UNITS.contains(&unit) {
        return true;
    }
    match unit.split_once("-per-") {
        Some((a, b)) => UNITS.contains(&a) && UNITS.contains(&b),
        None => false,
    }
}

pub(crate) fn unit_pattern(loc: &str, display: &str, plural: &str, unit: &str) -> String {
    if UNITS.contains(&unit) {
        return lookup("U", loc, display, plural, unit)
            .map(|r| r[0].to_string())
            .unwrap_or_else(|| format!("{{0}} {unit}"));
    }
    if let Some(row) = lookup_exact("X", loc, display, plural, unit) {
        return row[0].to_string();
    }
    let Some((a, b)) = unit.split_once("-per-") else {
        return format!("{{0}} {unit}");
    };
    let numerator = lookup("U", loc, display, plural, a);
    let denominator = lookup("D", loc, display, plural, b);
    match (numerator, denominator) {
        (Some(n), Some(d)) => {
            let prefix = if n[1].is_empty() { n[0] } else { n[1] };
            format!("{prefix}{}", d[0])
        }
        _ => format!("{{0}} {unit}"),
    }
}

fn lookup_exact(
    kind: &str,
    loc: &str,
    display: &str,
    plural: &str,
    name: &str,
) -> Option<&'static [&'static str]> {
    data()
        .get(&format!("{kind}\t{loc}\t{display}\t{plural}\t{name}"))
        .map(Vec::as_slice)
}

pub(crate) fn magnitude(int: &str, frac: &str) -> Option<i32> {
    let int = int.trim_start_matches('0');
    if !int.is_empty() {
        Some(int.len() as i32 - 1)
    } else {
        frac.bytes()
            .position(|b| b != b'0')
            .map(|p| -(p as i32) - 1)
    }
}

/// Multiply a decimal string by 10^places.
pub(crate) fn scale(int: &str, frac: &str, places: i32) -> (String, String) {
    let mut digits = String::with_capacity(int.len() + frac.len());
    digits.push_str(int);
    digits.push_str(frac);
    let mut point = int.len() as i32 + places;
    if point < 0 {
        digits.insert_str(0, &"0".repeat((-point) as usize));
        point = 0;
    }
    if point as usize > digits.len() {
        digits.push_str(&"0".repeat(point as usize - digits.len()));
    }
    let (i, f) = digits.split_at(point as usize);
    let i = i.trim_start_matches('0');
    (
        if i.is_empty() {
            "0".to_string()
        } else {
            i.to_string()
        },
        f.to_string(),
    )
}
