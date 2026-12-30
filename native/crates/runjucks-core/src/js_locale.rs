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

/// Digits of the simple numbering systems supported by Intl.NumberFormat.
pub(crate) fn numbering_system(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "adlm" => Some(("adlm", "𞥐𞥑𞥒𞥓𞥔𞥕𞥖𞥗𞥘𞥙")),
        "ahom" => Some(("ahom", "𑜰𑜱𑜲𑜳𑜴𑜵𑜶𑜷𑜸𑜹")),
        "arab" => Some(("arab", "٠١٢٣٤٥٦٧٨٩")),
        "arabext" => Some(("arabext", "۰۱۲۳۴۵۶۷۸۹")),
        "bali" => Some(("bali", "᭐᭑᭒᭓᭔᭕᭖᭗᭘᭙")),
        "beng" => Some(("beng", "০১২৩৪৫৬৭৮৯")),
        "bhks" => Some(("bhks", "𑱐𑱑𑱒𑱓𑱔𑱕𑱖𑱗𑱘𑱙")),
        "brah" => Some(("brah", "𑁦𑁧𑁨𑁩𑁪𑁫𑁬𑁭𑁮𑁯")),
        "cakm" => Some(("cakm", "𑄶𑄷𑄸𑄹𑄺𑄻𑄼𑄽𑄾𑄿")),
        "cham" => Some(("cham", "꩐꩑꩒꩓꩔꩕꩖꩗꩘꩙")),
        "deva" => Some(("deva", "०१२३४५६७८९")),
        "diak" => Some(("diak", "𑥐𑥑𑥒𑥓𑥔𑥕𑥖𑥗𑥘𑥙")),
        "fullwide" => Some(("fullwide", "０１２３４５６７８９")),
        "gara" => Some(("gara", "𐵀𐵁𐵂𐵃𐵄𐵅𐵆𐵇𐵈𐵉")),
        "gong" => Some(("gong", "𑶠𑶡𑶢𑶣𑶤𑶥𑶦𑶧𑶨𑶩")),
        "gonm" => Some(("gonm", "𑵐𑵑𑵒𑵓𑵔𑵕𑵖𑵗𑵘𑵙")),
        "gujr" => Some(("gujr", "૦૧૨૩૪૫૬૭૮૯")),
        "gukh" => Some(("gukh", "𖄰𖄱𖄲𖄳𖄴𖄵𖄶𖄷𖄸𖄹")),
        "guru" => Some(("guru", "੦੧੨੩੪੫੬੭੮੯")),
        "hanidec" => Some(("hanidec", "〇一二三四五六七八九")),
        "hmng" => Some(("hmng", "𖭐𖭑𖭒𖭓𖭔𖭕𖭖𖭗𖭘𖭙")),
        "hmnp" => Some(("hmnp", "𞅀𞅁𞅂𞅃𞅄𞅅𞅆𞅇𞅈𞅉")),
        "java" => Some(("java", "꧐꧑꧒꧓꧔꧕꧖꧗꧘꧙")),
        "kali" => Some(("kali", "꤀꤁꤂꤃꤄꤅꤆꤇꤈꤉")),
        "kawi" => Some(("kawi", "𑽐𑽑𑽒𑽓𑽔𑽕𑽖𑽗𑽘𑽙")),
        "khmr" => Some(("khmr", "០១២៣៤៥៦៧៨៩")),
        "knda" => Some(("knda", "೦೧೨೩೪೫೬೭೮೯")),
        "krai" => Some(("krai", "𖵰𖵱𖵲𖵳𖵴𖵵𖵶𖵷𖵸𖵹")),
        "lana" => Some(("lana", "᪀᪁᪂᪃᪄᪅᪆᪇᪈᪉")),
        "lanatham" => Some(("lanatham", "᪐᪑᪒᪓᪔᪕᪖᪗᪘᪙")),
        "laoo" => Some(("laoo", "໐໑໒໓໔໕໖໗໘໙")),
        "latn" => Some(("latn", "0123456789")),
        "lepc" => Some(("lepc", "᱀᱁᱂᱃᱄᱅᱆᱇᱈᱉")),
        "limb" => Some(("limb", "᥆᥇᥈᥉᥊᥋᥌᥍᥎᥏")),
        "mathbold" => Some(("mathbold", "𝟎𝟏𝟐𝟑𝟒𝟓𝟔𝟕𝟖𝟗")),
        "mathdbl" => Some(("mathdbl", "𝟘𝟙𝟚𝟛𝟜𝟝𝟞𝟟𝟠𝟡")),
        "mathmono" => Some(("mathmono", "𝟶𝟷𝟸𝟹𝟺𝟻𝟼𝟽𝟾𝟿")),
        "mathsanb" => Some(("mathsanb", "𝟬𝟭𝟮𝟯𝟰𝟱𝟲𝟳𝟴𝟵")),
        "mathsans" => Some(("mathsans", "𝟢𝟣𝟤𝟥𝟦𝟧𝟨𝟩𝟪𝟫")),
        "mlym" => Some(("mlym", "൦൧൨൩൪൫൬൭൮൯")),
        "modi" => Some(("modi", "𑙐𑙑𑙒𑙓𑙔𑙕𑙖𑙗𑙘𑙙")),
        "mong" => Some(("mong", "᠐᠑᠒᠓᠔᠕᠖᠗᠘᠙")),
        "mroo" => Some(("mroo", "𖩠𖩡𖩢𖩣𖩤𖩥𖩦𖩧𖩨𖩩")),
        "mtei" => Some(("mtei", "꯰꯱꯲꯳꯴꯵꯶꯷꯸꯹")),
        "mymr" => Some(("mymr", "၀၁၂၃၄၅၆၇၈၉")),
        "mymrepka" => Some(("mymrepka", "𑛚𑛛𑛜𑛝𑛞𑛟𑛠𑛡𑛢𑛣")),
        "mymrpao" => Some(("mymrpao", "𑛐𑛑𑛒𑛓𑛔𑛕𑛖𑛗𑛘𑛙")),
        "mymrshan" => Some(("mymrshan", "႐႑႒႓႔႕႖႗႘႙")),
        "mymrtlng" => Some(("mymrtlng", "꧰꧱꧲꧳꧴꧵꧶꧷꧸꧹")),
        "nagm" => Some(("nagm", "𞓰𞓱𞓲𞓳𞓴𞓵𞓶𞓷𞓸𞓹")),
        "newa" => Some(("newa", "𑑐𑑑𑑒𑑓𑑔𑑕𑑖𑑗𑑘𑑙")),
        "nkoo" => Some(("nkoo", "߀߁߂߃߄߅߆߇߈߉")),
        "olck" => Some(("olck", "᱐᱑᱒᱓᱔᱕᱖᱗᱘᱙")),
        "onao" => Some(("onao", "𞗱𞗲𞗳𞗴𞗵𞗶𞗷𞗸𞗹𞗺")),
        "orya" => Some(("orya", "୦୧୨୩୪୫୬୭୮୯")),
        "osma" => Some(("osma", "𐒠𐒡𐒢𐒣𐒤𐒥𐒦𐒧𐒨𐒩")),
        "outlined" => Some(("outlined", "𜳰𜳱𜳲𜳳𜳴𜳵𜳶𜳷𜳸𜳹")),
        "rohg" => Some(("rohg", "𐴰𐴱𐴲𐴳𐴴𐴵𐴶𐴷𐴸𐴹")),
        "saur" => Some(("saur", "꣐꣑꣒꣓꣔꣕꣖꣗꣘꣙")),
        "segment" => Some(("segment", "🯰🯱🯲🯳🯴🯵🯶🯷🯸🯹")),
        "shrd" => Some(("shrd", "𑇐𑇑𑇒𑇓𑇔𑇕𑇖𑇗𑇘𑇙")),
        "sind" => Some(("sind", "𑋰𑋱𑋲𑋳𑋴𑋵𑋶𑋷𑋸𑋹")),
        "sinh" => Some(("sinh", "෦෧෨෩෪෫෬෭෮෯")),
        "sora" => Some(("sora", "𑃰𑃱𑃲𑃳𑃴𑃵𑃶𑃷𑃸𑃹")),
        "sund" => Some(("sund", "᮰᮱᮲᮳᮴᮵᮶᮷᮸᮹")),
        "sunu" => Some(("sunu", "𑯰𑯱𑯲𑯳𑯴𑯵𑯶𑯷𑯸𑯹")),
        "takr" => Some(("takr", "𑛀𑛁𑛂𑛃𑛄𑛅𑛆𑛇𑛈𑛉")),
        "talu" => Some(("talu", "᧐᧑᧒᧓᧔᧕᧖᧗᧘᧙")),
        "tamldec" => Some(("tamldec", "௦௧௨௩௪௫௬௭௮௯")),
        "telu" => Some(("telu", "౦౧౨౩౪౫౬౭౮౯")),
        "thai" => Some(("thai", "๐๑๒๓๔๕๖๗๘๙")),
        "tibt" => Some(("tibt", "༠༡༢༣༤༥༦༧༨༩")),
        "tirh" => Some(("tirh", "𑓐𑓑𑓒𑓓𑓔𑓕𑓖𑓗𑓘𑓙")),
        "tnsa" => Some(("tnsa", "𖫀𖫁𖫂𖫃𖫄𖫅𖫆𖫇𖫈𖫉")),
        "tols" => Some(("tols", "𑷠𑷡𑷢𑷣𑷤𑷥𑷦𑷧𑷨𑷩")),
        "vaii" => Some(("vaii", "꘠꘡꘢꘣꘤꘥꘦꘧꘨꘩")),
        "wara" => Some(("wara", "𑣠𑣡𑣢𑣣𑣤𑣥𑣦𑣧𑣨𑣩")),
        "wcho" => Some(("wcho", "𞋰𞋱𞋲𞋳𞋴𞋵𞋶𞋷𞋸𞋹")),
        _ => None,
    }
}

fn combining_class_kind(c: char) -> u8 {
    const CLASSES: &[(u32, u32, u8)] = &[
        (0x300, 0x314, 230), (0x315, 0x33C, 1), (0x33D, 0x344, 230), (0x345, 0x345, 1), (0x346, 0x346, 230),
        (0x347, 0x349, 1), (0x34A, 0x34C, 230), (0x34D, 0x34E, 1), (0x350, 0x352, 230), (0x353, 0x356, 1),
        (0x357, 0x357, 230), (0x358, 0x35A, 1), (0x35B, 0x35B, 230), (0x35C, 0x362, 1), (0x363, 0x36F, 230),
        (0x483, 0x487, 230), (0x591, 0x591, 1), (0x592, 0x595, 230), (0x596, 0x596, 1), (0x597, 0x599, 230),
        (0x59A, 0x59B, 1), (0x59C, 0x5A1, 230), (0x5A2, 0x5A7, 1), (0x5A8, 0x5A9, 230), (0x5AA, 0x5AA, 1),
        (0x5AB, 0x5AC, 230), (0x5AD, 0x5AE, 1), (0x5AF, 0x5AF, 230), (0x5B0, 0x5BD, 1), (0x5BF, 0x5BF, 1),
        (0x5C1, 0x5C2, 1), (0x5C4, 0x5C4, 230), (0x5C5, 0x5C5, 1), (0x5C7, 0x5C7, 1), (0x610, 0x617, 230),
        (0x618, 0x61A, 1), (0x64B, 0x652, 1), (0x653, 0x654, 230), (0x655, 0x656, 1), (0x657, 0x65B, 230),
        (0x65C, 0x65C, 1), (0x65D, 0x65E, 230), (0x65F, 0x65F, 1), (0x670, 0x670, 1), (0x6D6, 0x6DC, 230),
        (0x6DF, 0x6E2, 230), (0x6E3, 0x6E3, 1), (0x6E4, 0x6E4, 230), (0x6E7, 0x6E8, 230), (0x6EA, 0x6EA, 1),
        (0x6EB, 0x6EC, 230), (0x6ED, 0x6ED, 1), (0x711, 0x711, 1), (0x730, 0x730, 230), (0x731, 0x731, 1),
        (0x732, 0x733, 230), (0x734, 0x734, 1), (0x735, 0x736, 230), (0x737, 0x739, 1), (0x73A, 0x73A, 230),
        (0x73B, 0x73C, 1), (0x73D, 0x73D, 230), (0x73E, 0x73E, 1), (0x73F, 0x741, 230), (0x742, 0x742, 1),
        (0x743, 0x743, 230), (0x744, 0x744, 1), (0x745, 0x745, 230), (0x746, 0x746, 1), (0x747, 0x747, 230),
        (0x748, 0x748, 1), (0x749, 0x74A, 230), (0x7EB, 0x7F1, 230), (0x7F2, 0x7F2, 1), (0x7F3, 0x7F3, 230),
        (0x7FD, 0x7FD, 1), (0x816, 0x819, 230), (0x81B, 0x823, 230), (0x825, 0x827, 230), (0x829, 0x82D, 230),
        (0x859, 0x85B, 1), (0x898, 0x898, 230), (0x899, 0x89B, 1), (0x89C, 0x89F, 230), (0x8CA, 0x8CE, 230),
        (0x8CF, 0x8D3, 1), (0x8D4, 0x8E1, 230), (0x8E3, 0x8E3, 1), (0x8E4, 0x8E5, 230), (0x8E6, 0x8E6, 1),
        (0x8E7, 0x8E8, 230), (0x8E9, 0x8E9, 1), (0x8EA, 0x8EC, 230), (0x8ED, 0x8F2, 1), (0x8F3, 0x8F5, 230),
        (0x8F6, 0x8F6, 1), (0x8F7, 0x8F8, 230), (0x8F9, 0x8FA, 1), (0x8FB, 0x8FF, 230), (0x93C, 0x93C, 1),
        (0x94D, 0x94D, 1), (0x951, 0x951, 230), (0x952, 0x952, 1), (0x953, 0x954, 230), (0x9BC, 0x9BC, 1),
        (0x9CD, 0x9CD, 1), (0x9FE, 0x9FE, 230), (0xA3C, 0xA3C, 1), (0xA4D, 0xA4D, 1), (0xABC, 0xABC, 1),
        (0xACD, 0xACD, 1), (0xB3C, 0xB3C, 1), (0xB4D, 0xB4D, 1), (0xBCD, 0xBCD, 1), (0xC3C, 0xC3C, 1),
        (0xC4D, 0xC4D, 1), (0xC55, 0xC56, 1), (0xCBC, 0xCBC, 1), (0xCCD, 0xCCD, 1), (0xD3B, 0xD3C, 1),
        (0xD4D, 0xD4D, 1), (0xDCA, 0xDCA, 1), (0xE38, 0xE3A, 1), (0xE48, 0xE4B, 1), (0xEB8, 0xEBA, 1),
        (0xEC8, 0xECB, 1), (0xF18, 0xF19, 1), (0xF35, 0xF35, 1), (0xF37, 0xF37, 1), (0xF39, 0xF39, 1),
        (0xF71, 0xF72, 1), (0xF74, 0xF74, 1), (0xF7A, 0xF7D, 1), (0xF80, 0xF80, 1), (0xF82, 0xF83, 230),
        (0xF84, 0xF84, 1), (0xF86, 0xF87, 230), (0xFC6, 0xFC6, 1), (0x1037, 0x1037, 1), (0x1039, 0x103A, 1),
        (0x108D, 0x108D, 1), (0x135D, 0x135F, 230), (0x1714, 0x1715, 1), (0x1734, 0x1734, 1), (0x17D2, 0x17D2, 1),
        (0x17DD, 0x17DD, 230), (0x18A9, 0x18A9, 1), (0x1939, 0x1939, 1), (0x193A, 0x193A, 230), (0x193B, 0x193B, 1),
        (0x1A17, 0x1A17, 230), (0x1A18, 0x1A18, 1), (0x1A60, 0x1A60, 1), (0x1A75, 0x1A7C, 230), (0x1A7F, 0x1A7F, 1),
        (0x1AB0, 0x1AB4, 230), (0x1AB5, 0x1ABA, 1), (0x1ABB, 0x1ABC, 230), (0x1ABD, 0x1ABD, 1), (0x1ABF, 0x1AC0, 1),
        (0x1AC1, 0x1AC2, 230), (0x1AC3, 0x1AC4, 1), (0x1AC5, 0x1AC9, 230), (0x1ACA, 0x1ACA, 1), (0x1ACB, 0x1ACE, 230),
        (0x1B34, 0x1B34, 1), (0x1B44, 0x1B44, 1), (0x1B6B, 0x1B6B, 230), (0x1B6C, 0x1B6C, 1), (0x1B6D, 0x1B73, 230),
        (0x1BAA, 0x1BAB, 1), (0x1BE6, 0x1BE6, 1), (0x1BF2, 0x1BF3, 1), (0x1C37, 0x1C37, 1), (0x1CD0, 0x1CD2, 230),
        (0x1CD4, 0x1CD9, 1), (0x1CDA, 0x1CDB, 230), (0x1CDC, 0x1CDF, 1), (0x1CE0, 0x1CE0, 230), (0x1CE2, 0x1CE8, 1),
        (0x1CED, 0x1CED, 1), (0x1CF4, 0x1CF4, 230), (0x1CF8, 0x1CF9, 230), (0x1DC0, 0x1DC1, 230), (0x1DC2, 0x1DC2, 1),
        (0x1DC3, 0x1DC9, 230), (0x1DCA, 0x1DCA, 1), (0x1DCB, 0x1DCC, 230), (0x1DCD, 0x1DD0, 1), (0x1DD1, 0x1DF5, 230),
        (0x1DF6, 0x1DFA, 1), (0x1DFB, 0x1DFB, 230), (0x1DFC, 0x1DFD, 1), (0x1DFE, 0x1DFE, 230), (0x1DFF, 0x1DFF, 1),
        (0x20D0, 0x20D1, 230), (0x20D2, 0x20D3, 1), (0x20D4, 0x20D7, 230), (0x20D8, 0x20DA, 1), (0x20DB, 0x20DC, 230),
        (0x20E1, 0x20E1, 230), (0x20E5, 0x20E6, 1), (0x20E7, 0x20E7, 230), (0x20E8, 0x20E8, 1), (0x20E9, 0x20E9, 230),
        (0x20EA, 0x20EF, 1), (0x20F0, 0x20F0, 230), (0x2CEF, 0x2CF1, 230), (0x2D7F, 0x2D7F, 1), (0x2DE0, 0x2DFF, 230),
        (0x302A, 0x302F, 1), (0x3099, 0x309A, 1), (0xA66F, 0xA66F, 230), (0xA674, 0xA67D, 230), (0xA69E, 0xA69F, 230),
        (0xA6F0, 0xA6F1, 230), (0xA806, 0xA806, 1), (0xA82C, 0xA82C, 1), (0xA8C4, 0xA8C4, 1), (0xA8E0, 0xA8F1, 230),
        (0xA92B, 0xA92D, 1), (0xA953, 0xA953, 1), (0xA9B3, 0xA9B3, 1), (0xA9C0, 0xA9C0, 1), (0xAAB0, 0xAAB0, 230),
        (0xAAB2, 0xAAB3, 230), (0xAAB4, 0xAAB4, 1), (0xAAB7, 0xAAB8, 230), (0xAABE, 0xAABF, 230), (0xAAC1, 0xAAC1, 230),
        (0xAAF6, 0xAAF6, 1), (0xABED, 0xABED, 1), (0xFB1E, 0xFB1E, 1), (0xFE20, 0xFE26, 230), (0xFE27, 0xFE2D, 1),
        (0xFE2E, 0xFE2F, 230), (0x101FD, 0x101FD, 1), (0x102E0, 0x102E0, 1), (0x10376, 0x1037A, 230), (0x10A0D, 0x10A0D, 1),
        (0x10A0F, 0x10A0F, 230), (0x10A38, 0x10A38, 230), (0x10A39, 0x10A3A, 1), (0x10A3F, 0x10A3F, 1), (0x10AE5, 0x10AE5, 230),
        (0x10AE6, 0x10AE6, 1), (0x10D24, 0x10D27, 230), (0x10EAB, 0x10EAC, 230), (0x10EFD, 0x10EFF, 1), (0x10F46, 0x10F47, 1),
        (0x10F48, 0x10F4A, 230), (0x10F4B, 0x10F4B, 1), (0x10F4C, 0x10F4C, 230), (0x10F4D, 0x10F50, 1), (0x10F82, 0x10F82, 230),
        (0x10F83, 0x10F83, 1), (0x10F84, 0x10F84, 230), (0x10F85, 0x10F85, 1), (0x11046, 0x11046, 1), (0x11070, 0x11070, 1),
        (0x1107F, 0x1107F, 1), (0x110B9, 0x110BA, 1), (0x11100, 0x11102, 230), (0x11133, 0x11134, 1), (0x11173, 0x11173, 1),
        (0x111C0, 0x111C0, 1), (0x111CA, 0x111CA, 1), (0x11235, 0x11236, 1), (0x112E9, 0x112EA, 1), (0x1133B, 0x1133C, 1),
        (0x1134D, 0x1134D, 1), (0x11366, 0x1136C, 230), (0x11370, 0x11374, 230), (0x11442, 0x11442, 1), (0x11446, 0x11446, 1),
        (0x1145E, 0x1145E, 230), (0x114C2, 0x114C3, 1), (0x115BF, 0x115C0, 1), (0x1163F, 0x1163F, 1), (0x116B6, 0x116B7, 1),
        (0x1172B, 0x1172B, 1), (0x11839, 0x1183A, 1), (0x1193D, 0x1193E, 1), (0x11943, 0x11943, 1), (0x119E0, 0x119E0, 1),
        (0x11A34, 0x11A34, 1), (0x11A47, 0x11A47, 1), (0x11A99, 0x11A99, 1), (0x11C3F, 0x11C3F, 1), (0x11D42, 0x11D42, 1),
        (0x11D44, 0x11D45, 1), (0x11D97, 0x11D97, 1), (0x11F41, 0x11F42, 1), (0x16AF0, 0x16AF4, 1), (0x16B30, 0x16B36, 230),
        (0x16FF0, 0x16FF1, 1), (0x1BC9E, 0x1BC9E, 1), (0x1D165, 0x1D169, 1), (0x1D16D, 0x1D172, 1), (0x1D17B, 0x1D182, 1),
        (0x1D185, 0x1D189, 230), (0x1D18A, 0x1D18B, 1), (0x1D1AA, 0x1D1AD, 230), (0x1D242, 0x1D244, 230), (0x1E000, 0x1E006, 230),
        (0x1E008, 0x1E018, 230), (0x1E01B, 0x1E021, 230), (0x1E023, 0x1E024, 230), (0x1E026, 0x1E02A, 230), (0x1E08F, 0x1E08F, 230),
        (0x1E130, 0x1E136, 230), (0x1E2AE, 0x1E2AE, 230), (0x1E2EC, 0x1E2EF, 230), (0x1E4EC, 0x1E4EE, 1), (0x1E4EF, 0x1E4EF, 230),
        (0x1E8D0, 0x1E8D6, 1), (0x1E944, 0x1E949, 230), (0x1E94A, 0x1E94A, 1),
    ];
    let cp = c as u32;
    match CLASSES.binary_search_by(|&(start, end, _)| {
        if end < cp {
            std::cmp::Ordering::Less
        } else if start > cp {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(i) => CLASSES[i].2,
        Err(_) => 0,
    }
}

/// Turkic lowercase: I followed by a combining dot above becomes i.
pub(crate) fn turkic_lowercase(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            'I' => {
                let mut j = i + 1;
                while j < chars.len() && combining_class_kind(chars[j]) == 1 {
                    j += 1;
                }
                if chars.get(j) == Some(&'\u{0307}') {
                    out.push('i');
                    out.extend(&chars[i + 1..j]);
                    i = j + 1;
                    continue;
                }
                out.push('ı');
            }
            'İ' => out.push('i'),
            c => out.push(c),
        }
        i += 1;
    }
    // Lowercase the whole string to preserve contextual mappings such as final sigma.
    out.to_lowercase()
}
