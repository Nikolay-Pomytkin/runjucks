//! Expression grammar, literal, and operator parity with Nunjucks 3.2.4.
//! Expected results were recorded from live Nunjucks 3.2.4 (`None` means Nunjucks throws).
//! The Node suite compares the same cases live against Nunjucks.

use runjucks_core::Environment;
use serde_json::json;

fn context() -> serde_json::Value {
    json!({
        "a": "A", "b": "B", "c": "C", "c1": true, "c2": false, "c3": true, "x": 3,
        "n": null, "arr": [1, 2], "arr2": [1, 2], "o": {"k": 1}, "o2": {"k": 1},
        "items": [[1], [2], [3]], "objs": [{"a": 1}, {"a": 2}], "nested": {"inner": {"x": 1}},
        "s": "abc", "t": true, "f": false
    })
}

const CASES: &[(&str, Option<&str>)] = &[
    (r#"{{ 1 if true else 2 }}"#, Some(r#"1"#)),
    (r#"{{ 1 if false else 2 }}"#, Some(r#"2"#)),
    (r#"{{ 1 if false }}"#, Some(r#""#)),
    (r#"{{ 1 if true }}"#, Some(r#"1"#)),
    (r#"{{ "a" if 0 else "b" }}"#, Some(r#"b"#)),
    (r#"{{ "a" if [] else "b" }}"#, Some(r#"a"#)),
    (r#"{{ "a" if "" else "b" }}"#, Some(r#"b"#)),
    (r#"{{ a if c1 else b if c2 else c }}"#, None),
    (r#"{{ a if c1 else (b if c2 else c) }}"#, Some(r#"A"#)),
    (r#"{{ (a if c1 else b) if c2 else c }}"#, Some(r#"C"#)),
    (r#"{{ a or b if c1 else c }}"#, Some(r#"A"#)),
    (r#"{{ a if c1 or c2 else b }}"#, Some(r#"A"#)),
    (r#"{{ a and b if c1 else c }}"#, Some(r#"B"#)),
    (r#"{{ a if c1 and c2 else b }}"#, Some(r#"B"#)),
    (r#"{{ not a if c1 else b }}"#, Some(r#"false"#)),
    (r#"{{ a if not c1 else b }}"#, Some(r#"B"#)),
    (r#"{{ a | upper if c1 else b }}"#, Some(r#"A"#)),
    (r#"{{ a if c1 else b | upper }}"#, Some(r#"A"#)),
    (r#"{{ a ~ b if c1 else c }}"#, Some(r#"AB"#)),
    (r#"{{ a if c1 else b ~ c }}"#, Some(r#"A"#)),
    (r#"{{ x == 1 if c1 else c }}"#, Some(r#"false"#)),
    (r#"{{ a if x == 1 else b }}"#, Some(r#"B"#)),
    (r#"{{ a + 1 if c1 else b }}"#, Some(r#"A1"#)),
    (r#"{{ a if c1 else b + 1 }}"#, Some(r#"A"#)),
    (r#"{{ a if c1 else }}"#, None),
    (r#"{{ if c1 else b }}"#, None),
    (
        r#"{{ [a if c1 else b] | dump }}"#,
        Some(r#"[&quot;A&quot;]"#),
    ),
    (
        r#"{{ {k: a if c1 else b} | dump }}"#,
        Some(r#"{&quot;k&quot;:&quot;A&quot;}"#),
    ),
    (r#"{{ (a, b if c1 else c) }}"#, Some(r#"B"#)),
    (r#"{{ missing if c1 else b }}"#, Some(r#""#)),
    (r#"{{ a if missing else b }}"#, Some(r#"B"#)),
    (r#"{{ a if c1 else missing }}"#, Some(r#"A"#)),
    (
        r#"[{% if false %}{{ 1 if false }}{% endif %}]"#,
        Some(r#"[]"#),
    ),
    (r#"{{ (1 if false) | default("d", true) }}"#, Some(r#"d"#)),
    (r#"{{ [1 if false] | dump }}"#, Some(r#"[&quot;&quot;]"#)),
    (r#"{{ -a if c1 else b }}"#, Some(r#"NaN"#)),
    (r#"{{ a ** 2 if c1 else b }}"#, Some(r#"NaN"#)),
    (r#"{{ a in [1] if c1 else b }}"#, Some(r#"false"#)),
    (r#"{{ a is odd if c1 else b }}"#, Some(r#"false"#)),
    (r#"{{ 7 // 2 }}"#, Some(r#"3"#)),
    (r#"{{ -7 // 2 }}"#, Some(r#"-4"#)),
    (r#"{{ 7 // -2 }}"#, Some(r#"-4"#)),
    (r#"{{ -7 // -2 }}"#, Some(r#"3"#)),
    (r#"{{ 7.5 // 2 }}"#, Some(r#"3"#)),
    (r#"{{ -7.5 // 2 }}"#, Some(r#"-4"#)),
    (r#"{{ 7 // 2.5 }}"#, Some(r#"2"#)),
    (r#"{{ 7 // 0 }}"#, Some(r#"Infinity"#)),
    (r#"{{ -7 // 0 }}"#, Some(r#"-Infinity"#)),
    (r#"{{ 0 // 0 }}"#, Some(r#"NaN"#)),
    (r#"{{ 7 // "2" }}"#, Some(r#"3"#)),
    (r#"{{ "7" // 2 }}"#, Some(r#"3"#)),
    (r#"{{ 8 // 3 % 2 }}"#, Some(r#"0"#)),
    (r#"{{ 7 * 3 % 2 }}"#, Some(r#"1"#)),
    (r#"{{ 6 / 4 % 2 }}"#, Some(r#"1.5"#)),
    (r#"{{ 8 * 4 / 2 }}"#, Some(r#"16"#)),
    (r#"{{ "a" + "b" - 1 }}"#, Some(r#"NaN"#)),
    (r#"{{ 2 ** 3 }}"#, Some(r#"8"#)),
    (r#"{{ 2 ** 3 ** 2 }}"#, Some(r#"64"#)),
    (r#"{{ 2 ** 3 ** 2 ** 1 }}"#, Some(r#"64"#)),
    (r#"{{ -2 ** 2 }}"#, Some(r#"4"#)),
    (r#"{{ (-2) ** 2 }}"#, Some(r#"4"#)),
    (r#"{{ -2 ** -2 }}"#, Some(r#"0.25"#)),
    (r#"{{ 2 ** -1 }}"#, Some(r#"0.5"#)),
    (r#"{{ 2 ** 0.5 }}"#, Some(r#"1.4142135623730951"#)),
    (r#"{{ 0 ** 0 }}"#, Some(r#"1"#)),
    (r#"{{ 0 ** -1 }}"#, Some(r#"Infinity"#)),
    (r#"{{ (-8) ** (1/3) }}"#, Some(r#"NaN"#)),
    (r#"{{ 2 ** 3 * 2 }}"#, Some(r#"16"#)),
    (r#"{{ 2 * 2 ** 3 }}"#, Some(r#"16"#)),
    (r#"{{ -2 ** 2 ** 3 }}"#, Some(r#"64"#)),
    (r#"{{ -(2 ** 2) }}"#, Some(r#"-4"#)),
    (r#"{{ 2 ** (3 ** 2) }}"#, Some(r#"512"#)),
    (r#"{{ (2 ** 3) ** 2 }}"#, Some(r#"64"#)),
    (r#"{{ 7 % 3 }}"#, Some(r#"1"#)),
    (r#"{{ -7 % 3 }}"#, Some(r#"-1"#)),
    (r#"{{ 7 % -3 }}"#, Some(r#"1"#)),
    (r#"{{ -7 % -3 }}"#, Some(r#"-1"#)),
    (r#"{{ 7.5 % 2 }}"#, Some(r#"1.5"#)),
    (r#"{{ -7.5 % 2 }}"#, Some(r#"-1.5"#)),
    (r#"{{ 7 % 2.5 }}"#, Some(r#"2"#)),
    (r#"{{ 7 % 0 }}"#, Some(r#"NaN"#)),
    (r#"{{ "a" + 1 }}"#, Some(r#"a1"#)),
    (r#"{{ 1 + "a" }}"#, Some(r#"1a"#)),
    (r#"{{ 1 + true }}"#, Some(r#"2"#)),
    (r#"{{ true + true }}"#, Some(r#"2"#)),
    (r#"{{ 1 + n }}"#, Some(r#"1"#)),
    (r#"{{ [1] + [2] }}"#, Some(r#"12"#)),
    (r#"{{ o + 1 }}"#, Some(r#"[object Object]1"#)),
    (r#"{{ "5" - 2 }}"#, Some(r#"3"#)),
    (r#"{{ 5 - true }}"#, Some(r#"4"#)),
    (r#"{{ "a" - 1 }}"#, Some(r#"NaN"#)),
    (r#"{{ [5] - 2 }}"#, Some(r#"3"#)),
    (r#"{{ "5" * 2 }}"#, Some(r#"10"#)),
    (r#"{{ "a" * 2 }}"#, Some(r#"NaN"#)),
    (r#"{{ "5" / 2 }}"#, Some(r#"2.5"#)),
    (r#"{{ 1 / 0 }}"#, Some(r#"Infinity"#)),
    (r#"{{ -1 / 0 }}"#, Some(r#"-Infinity"#)),
    (r#"{{ 0 / 0 }}"#, Some(r#"NaN"#)),
    (r#"{{ 5 / o }}"#, Some(r#"NaN"#)),
    (r#"{{ +5 }}"#, Some(r#"5"#)),
    (r#"{{ -5 }}"#, Some(r#"-5"#)),
    (r#"{{ +"5" }}"#, Some(r#"5"#)),
    (r#"{{ -"5" }}"#, Some(r#"-5"#)),
    (r#"{{ +"a" }}"#, Some(r#"NaN"#)),
    (r#"{{ +true }}"#, Some(r#"1"#)),
    (r#"{{ -true }}"#, Some(r#"-1"#)),
    (r#"{{ +n }}"#, Some(r#"0"#)),
    (r#"{{ -n }}"#, Some(r#"0"#)),
    (r#"{{ +"" }}"#, Some(r#"0"#)),
    (r#"{{ -[5] }}"#, Some(r#"-5"#)),
    (r#"{{ +o }}"#, Some(r#"NaN"#)),
    (r#"{{ - -5 }}"#, None),
    (r#"{{ --5 }}"#, None),
    (r#"{{ +-5 }}"#, Some(r#"-5"#)),
    (r#"{{ -+5 }}"#, Some(r#"-5"#)),
    (r#"{{ + +5 }}"#, None),
    (r#"{{ - - -5 }}"#, None),
    (r#"{{ true or - -1 }}"#, None),
    (r#"{% if false %}{{ - -1 }}{% endif %}"#, None),
    (r#"{{ 1 - -1 }}"#, Some(r#"2"#)),
    (r#"{{ 1 + -1 }}"#, Some(r#"0"#)),
    (r#"{{ 1 / -0 }}"#, Some(r#"-Infinity"#)),
    (r#"{{ -0 }}"#, Some(r#"0"#)),
    (r#"{{ 0 - 0 }}"#, Some(r#"0"#)),
    (r#"{{ 1 / (0 - 0) }}"#, Some(r#"Infinity"#)),
    (r#"{{ -0 == 0 }}"#, Some(r#"true"#)),
    (r#"{{ (-0) | dump }}"#, Some(r#"0"#)),
    (r#"{{ n == u }}"#, Some(r#"true"#)),
    (r#"{{ n === u }}"#, Some(r#"false"#)),
    (r#"{{ n != u }}"#, Some(r#"false"#)),
    (r#"{{ n !== u }}"#, Some(r#"true"#)),
    (r#"{{ "0" == 0 }}"#, Some(r#"true"#)),
    (r#"{{ "" == false }}"#, Some(r#"true"#)),
    (r#"{{ "" == 0 }}"#, Some(r#"true"#)),
    (r#"{{ false == 0 }}"#, Some(r#"true"#)),
    (r#"{{ true == 1 }}"#, Some(r#"true"#)),
    (r#"{{ n == false }}"#, Some(r#"false"#)),
    (r#"{{ u == 0 }}"#, Some(r#"false"#)),
    (r#"{{ "1" === 1 }}"#, Some(r#"false"#)),
    (r#"{{ 1 === 1 < 2 }}"#, Some(r#"false"#)),
    (r#"{{ 1 < 2 < 3 }}"#, Some(r#"true"#)),
    (r#"{{ 3 > 2 > 1 }}"#, Some(r#"false"#)),
    (r#"{{ 1 == 1 == true }}"#, Some(r#"true"#)),
    (r#"{{ "2" > "10" }}"#, Some(r#"true"#)),
    (r#"{{ "a" < 1 }}"#, Some(r#"false"#)),
    (r#"{{ (0/0) == (0/0) }}"#, Some(r#"false"#)),
    (r#"{{ (1/0) > 1 }}"#, Some(r#"true"#)),
    (r#"{{ (-1/0) < 0 }}"#, Some(r#"true"#)),
    (r#"{{ n < u }}"#, Some(r#"false"#)),
    (r#"{{ [1] < [2] }}"#, Some(r#"true"#)),
    (r#"{{ 1 and 2 }}"#, Some(r#"2"#)),
    (r#"{{ 0 and 2 }}"#, Some(r#"0"#)),
    (r#"{{ 1 or 2 }}"#, Some(r#"1"#)),
    (r#"{{ 0 or 2 }}"#, Some(r#"2"#)),
    (r#"{{ "" or "x" }}"#, Some(r#"x"#)),
    (r#"{{ u or "d" }}"#, Some(r#"d"#)),
    (r#"{{ n or "d" }}"#, Some(r#"d"#)),
    (r#"{{ [] or "e" }}"#, Some(r#""#)),
    (r#"{{ 0 or "" or n or "last" }}"#, Some(r#"last"#)),
    (r#"{{ not [] }}"#, Some(r#"false"#)),
    (r#"{{ not n }}"#, Some(r#"true"#)),
    (r#"{{ arr and o }}"#, Some(r#"[object Object]"#)),
    (r#"{{ arr == arr }}"#, Some(r#"true"#)),
    (r#"{{ arr === arr }}"#, Some(r#"true"#)),
    (r#"{{ arr != arr }}"#, Some(r#"false"#)),
    (r#"{{ arr !== arr }}"#, Some(r#"false"#)),
    (r#"{{ arr == arr2 }}"#, Some(r#"false"#)),
    (r#"{{ o == o }}"#, Some(r#"true"#)),
    (r#"{{ o == o2 }}"#, Some(r#"false"#)),
    (r#"{{ arr == [1, 2] }}"#, Some(r#"false"#)),
    (r#"{{ [1,2] == [1,2] }}"#, Some(r#"false"#)),
    (r#"{{ {} == {} }}"#, Some(r#"false"#)),
    (r#"{{ arr == o }}"#, Some(r#"false"#)),
    (r#"{% set p = arr %}{{ p == arr }}"#, Some(r#"true"#)),
    (
        r#"{% set p = arr %}{% set q = p %}{{ q === arr }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set p = items[0] %}{{ p == items[0] }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set p = nested.inner %}{{ p == nested.inner }}"#,
        Some(r#"true"#),
    ),
    (r#"{{ [arr][0] == arr }}"#, Some(r#"true"#)),
    (r#"{{ {k: arr}.k == arr }}"#, Some(r#"true"#)),
    (r#"{{ {k: arr}["k"] == arr }}"#, Some(r#"true"#)),
    (r#"{{ [[arr]][0][0] == arr }}"#, Some(r#"true"#)),
    (r#"{{ (arr if true else o) == arr }}"#, Some(r#"true"#)),
    (r#"{{ (o if false else arr) == arr }}"#, Some(r#"true"#)),
    (r#"{{ (false or arr) == arr }}"#, Some(r#"true"#)),
    (r#"{{ (true and arr) == arr }}"#, Some(r#"true"#)),
    (r#"{{ (o, arr) == arr }}"#, Some(r#"true"#)),
    (r#"{{ arr | default(o) == arr }}"#, Some(r#"true"#)),
    (r#"{{ arr | list == arr }}"#, Some(r#"true"#)),
    (r#"{{ items | first == items[0] }}"#, Some(r#"true"#)),
    (r#"{{ items | last == items[2] }}"#, Some(r#"true"#)),
    (r#"{{ (items | reverse)[0] == items[2] }}"#, Some(r#"true"#)),
    (
        r#"{% for i in items %}{{ i == items[loop.index0] }},{% endfor %}"#,
        Some(r#"true,true,true,"#),
    ),
    (
        r#"{% for i in items | reverse %}{{ i == items[loop.revindex0] }},{% endfor %}"#,
        Some(r#"true,true,true,"#),
    ),
    (
        r#"{% for k, v in nested %}{{ v == nested.inner }},{% endfor %}"#,
        Some(r#"true,"#),
    ),
    (
        r#"{% for i in objs %}{{ i == objs[loop.index0] }},{% endfor %}"#,
        Some(r#"true,true,"#),
    ),
    (
        r#"{% for i in items %}{% set p = i %}{{ p == items[loop.index0] }},{% endfor %}"#,
        Some(r#"true,true,true,"#),
    ),
    (r#"{% set a = [arr] %}{{ a[0] == arr }}"#, Some(r#"true"#)),
    (r#"{% set a = {k: arr} %}{{ a.k == arr }}"#, Some(r#"true"#)),
    (
        r#"{% set a = [arr] %}{% set b = a %}{{ b[0] == arr }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set a = [arr] %}{% set b = a[0] %}{{ b == arr }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set a = [[arr]] %}{{ a[0][0] == arr }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set r = items | reverse %}{{ r[0] == items[2] }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% for i in [arr] %}{{ i == arr }}{% endfor %}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% for i in [[arr]] %}{{ i[0] == arr }}{% endfor %}"#,
        Some(r#"true"#),
    ),
    (r#"{{ {k: [arr]}.k[0] == arr }}"#, Some(r#"true"#)),
    (
        r#"{% macro m(a) %}{{ a[0] == arr }}{% endmacro %}{{ m([arr]) }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% macro m(a) %}{{ a == arr }}{% endmacro %}{{ m(arr) }}"#,
        Some(r#"true"#),
    ),
    (r#"{{ arr | safe == arr }}"#, Some(r#"false"#)),
    (r#"{{ "\\n" }}"#, Some(r#"&#92;n"#)),
    (r#"{{ .5 }}"#, None),
    (r#"{{ 5. }}"#, Some(r#"5"#)),
    (r#"{{ -1. }}"#, Some(r#"-1"#)),
    (r#"{{ 1e5 }}"#, Some(r#""#)),
    (r#"{{ 1E3 }}"#, Some(r#""#)),
    (r#"{{ 1e-2 }}"#, Some(r#"NaN"#)),
    (r#"{{ 1.5e-2 }}"#, None),
    (r#"{{ 0x10 }}"#, Some(r#""#)),
    (r#"{{ 1e }}"#, Some(r#""#)),
    (r#"{{ 9007199254740993 }}"#, Some(r#"9007199254740992"#)),
    (r#"{{ 1_000 }}"#, Some(r#""#)),
    (
        r#"{{ 9223372036854775808. }}"#,
        Some(r#"9223372036854776000"#),
    ),
    (r#"{{ [] | dump }}"#, Some(r#"[]"#)),
    (r#"{{ [1,] }}"#, None),
    (r#"{{ [1, 2] | dump }}"#, Some(r#"[1,2]"#)),
    (r#"{{ (1, 2) }}"#, Some(r#"2"#)),
    (r#"{{ (1,) }}"#, None),
    (r#"{{ () }}"#, None),
    (r#"{{ (1, 2, 3) }}"#, Some(r#"3"#)),
    (
        r#"{{ {a: 1, b: 2} | dump }}"#,
        Some(r#"{&quot;a&quot;:1,&quot;b&quot;:2}"#),
    ),
    (r#"{{ {1: 1} }}"#, None),
    (r#"{{ {true: 1} }}"#, None),
    (r#"{{ {"a": 1} | dump }}"#, Some(r#"{&quot;a&quot;:1}"#)),
    (r#"{{ {a: 1,} }}"#, None),
    (r#"{{ {1abc: 2} | dump }}"#, Some(r#"{&quot;1abc&quot;:2}"#)),
    (r#"{{ {$a: 2} | dump }}"#, Some(r#"{&quot;$a&quot;:2}"#)),
    (r#"{{ {none: 1} }}"#, None),
    (r#"{{ x.true }}"#, None),
    (r#"{{ x.false }}"#, None),
    (r#"{{ x.none }}"#, None),
    (r#"{{ x.1 }}"#, None),
    (r#"{{ x.1abc }}"#, Some(r#""#)),
    (r#"{{ x.if }}"#, Some(r#""#)),
    (r#"{% set a = {k: {q: 1}} %}{{ a }}"#, None),
    (r#"{{ {k: {q: 1}} }}"#, None),
    (
        r#"{{ {k: {q: 1} } | dump }}"#,
        Some(r#"{&quot;k&quot;:{&quot;q&quot;:1}}"#),
    ),
    (r#"{{ "\n" }}"#, Some("\n")),
    (r#"{{ "\\" }}"#, Some(r#"&#92;"#)),
    (r#"{{ "\u0041" }}"#, Some(r#"u0041"#)),
    (r#"{{ "\x41" }}"#, Some(r#"x41"#)),
    (r#"{{ "\0" }}"#, Some(r#"0"#)),
    (r#"{{ "\a" }}"#, Some(r#"a"#)),
    // Object identity recovery must not re-evaluate expressions, must reuse recorded
    // member identities for `first`/`last`, and must resolve `{% set %}` identities before
    // the assignment overwrites its source (Codex review of #47).
    (
        r#"{% set c=cycler(true,false) %}{{ (arr if c.next() else o) == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ (c.next() and arr) == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(false,true) %}{{ (c.next() or arr) == arr }}|{{ c.next() }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set c=cycler(0,1) %}{{ items[c.next()] == items[0] }}|{{ c.next() }}"#,
        Some(r#"true|1"#),
    ),
    (
        r#"{% set c=cycler(0,1) %}{{ items[c.next() + 1] == items[1] }}|{{ c.next() }}"#,
        Some(r#"true|1"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ ((arr if c.next() else o) | default(o)) == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ (o if c.next() else arr) | default(arr) == arr }}|{{ c.next() }}"#,
        Some(r#"false|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ ((arr if c.next() else o) | list) == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | first) == items[0] }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | last) == items[2] }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | reverse)[0] == items[2] }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | reverse)[c.next() + 1] == items[0] }}"#,
        Some(r#"false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{% set p = (arr if c.next() else o) %}{{ p == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{% set p = (arr if c.next() else o) | list %}{{ p == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{% set p = (items if c.next() else []) | reverse %}{{ p[0] == items[2] }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{% set p = [(arr if c.next() else o)] %}{{ p[0] == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{% for i in ((items if c.next() else []) | reverse) %}{{ i == items[loop.revindex0] }},{% endfor %}|{{ c.next() }}"#,
        Some(r#"true,true,true,|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{% for i in (items if c.next() else []) %}{{ i == items[loop.index0] }},{% endfor %}|{{ c.next() }}"#,
        Some(r#"true,true,true,|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{% macro m(a) %}{{ a == arr }}{% endmacro %}{{ m(arr if c.next() else o) }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ (arr if c.next() else o) == (arr if c.next() else o) }}|{{ c.next() }}"#,
        Some(r#"false|true"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ [(arr if c.next() else o)][0] == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ {k: (arr if c.next() else o)}.k == arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(0,1) %}{% set k = c.next() %}{{ items[k] == items[0] }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ (arr if c.next() else o) != o }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set c=cycler(true,false) %}{{ (arr if c.next() else o) === arr }}|{{ c.next() }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[a] %}{{ b|first == a }}|{{ b|last == a }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set a={} %}{% set b=[a] %}{{ b|first == a }}|{{ b|last == a }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[o,a] %}{{ b|first == o }}|{{ b|last == a }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[a] %}{% set e=b %}{{ e|first == a }}|{{ e|last == a }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[a] %}{% set d={x: b} %}{{ d.x|first == a }}|{{ d.x|last == a }}|{{ d.x[0] == a }}"#,
        Some(r#"true|true|true"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[a] %}{{ [b][0]|first == a }}|{{ {k: b}.k|last == a }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[a] %}{% for x in [b] %}{{ x|first == a }}{% endfor %}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[a] %}{% macro m(x) %}{{ x|first == a }}{% endmacro %}{{ m(b) }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set a=[] %}{% set b=[[a]] %}{{ b|first|first == a }}|{{ b|last|last == a }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set b=[arr] %}{% set d={x:b} %}{{ d.x|first == arr }}|{{ d.x|last == arr }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=arr[0] %}{{ arr == a[0] }}|{{ arr == a[1] }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set arr=[1,2] %}{% set a=arr %}{% set arr=[arr] %}{{ arr[0] == a }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=[arr[1]] %}{{ arr[0] == a[1] }}|{{ arr[0] == a[0] }}"#,
        Some(r#"true|false"#),
    ),
    (
        r#"{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=arr[1] %}{% set arr=[arr] %}{{ arr[0] == a[1] }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set items=[[1],[2],[3]] %}{% set a=items %}{% set items = items | reverse %}{{ items[0] == a[2] }}|{{ items[2] == a[0] }}"#,
        Some(r#"true|true"#),
    ),
    (
        r#"{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=a[0] if true else arr %}{{ arr == a[0] }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set o={k:1} %}{% set p=o %}{% set o={x: o} %}{{ o.x == p }}"#,
        Some(r#"true"#),
    ),
    (
        r#"{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=arr[0] %}{% set arr=arr %}{{ arr == a[0] }}"#,
        Some(r#"true"#),
    ),
    // Codex follow-up: parenthesized assignments, grouped callees, cycler arguments, branch aliases.
    (r#"{% set p=(arr) %}{{ p == arr }}"#, Some(r#"true"#)),
    (r#"{% set p=((arr)) %}{{ p == arr }}"#, Some(r#"true"#)),
    (r#"{% set q=(o) %}{{ q == o }}"#, Some(r#"true"#)),
    (r#"{% set p=(arr) %}{% set r=p %}{{ r == arr }}"#, Some(r#"true"#)),
    (r#"{{ (range)(3) }}"#, Some(r#"0,1,2"#)),
    (r#"{{ ((range))(3) }}"#, Some(r#"0,1,2"#)),
    (r#"{% set c=cycler(1,2) %}{{ (c.next)() }}|{{ (c.next)() }}"#, Some(r#"1|2"#)),
    (r#"{{ (cycler)(1, 2).next() }}"#, Some(r#"1"#)),
    (r#"{% macro m() %}{{ (caller)() }}{% endmacro %}{% call m() %}hi{% endcall %}"#, Some(r#"hi"#)),
    (r#"{{ (range)(3) | join('-') }}"#, Some(r#"0-1-2"#)),
    (r#"{% set c=cycler(arr,o) %}{{ c.next() == arr }}|{{ c.next() == o }}|{{ c.next() == arr }}"#, Some(r#"true|true|true"#)),
    (r#"{% set e=[] %}{% set c=cycler(e) %}{{ c.next() == e }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{% set x=c.next() %}{{ x == arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(items) %}{{ c.next()[0] == items[0] }}|{{ c.next() == items }}"#, Some(r#"true|true"#)),
    (r#"{% set c=cycler(items) %}{% set x=c.next() %}{{ x[0] == items[0] }}"#, Some(r#"true"#)),
    (r#"{% set al=[arr] %}{% set c=cycler(al) %}{{ c.next()[0] == arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(o) %}{{ c.next().k == o.k }}|{{ c.next() == o }}"#, Some(r#"true|true"#)),
    (r#"{% set e=[] %}{% set b=[e] if true else [] %}{{ b[0]==e }}"#, Some(r#"true"#)),
    (r#"{% set e=[] %}{% set b=false or [e] %}{{ b[0]==e }}"#, Some(r#"true"#)),
    (r#"{% set e=[] %}{% set b=true and [e] %}{{ b[0]==e }}"#, Some(r#"true"#)),
    (r#"{% set e=[] %}{% set b={x:e} if true else {} %}{{ b.x==e }}"#, Some(r#"true"#)),
    (r#"{% set e=[] %}{% set b=[[e]] if true else [] %}{{ b[0][0]==e }}"#, Some(r#"true"#)),
    (r#"{% set e=[] %}{% set b=(0, [e]) %}{{ b[0]==e }}"#, Some(r#"true"#)),
    (r#"{% set e=[] %}{% set b=[e] if false else [e] %}{{ b[0]==e }}"#, Some(r#"true"#)),
    (r#"{% set cy=cycler(true,false) %}{% set e=[] %}{% set b=[e] if cy.next() else [] %}{{ b[0]==e }}|{{ cy.next() }}"#, Some(r#"true|false"#)),
    (r#"{% set e=[] %}{% set b={x:[e]} if true else {} %}{{ b.x[0]==e }}"#, Some(r#"true"#)),
    (r#"{% set e=[] %}{% set b=true and (false or [e]) %}{{ b[0]==e }}"#, Some(r#"true"#)),
    // Codex follow-up: destructured loop cells, cycler.current, boolean default, grouped
    // macro arguments, literal members through filters, and container-producing filters.
    (r#"{% for a,b in [[arr,o]] %}{{ a == arr }}|{{ b == o }}{% endfor %}"#, Some(r#"true|true"#)),
    (r#"{% for a,b in [[arr,o],[o,arr]] %}{{ a == arr }}|{{ b == o }};{% endfor %}"#, Some(r#"true|true;false|false;"#)),
    (r#"{% set rows=[[arr,o]] %}{% for a,b in rows %}{{ a == arr }}|{{ b == o }}{% endfor %}"#, Some(r#"true|true"#)),
    (r#"{% for a,b in [[arr,o]]|reverse %}{{ a == arr }}|{{ b == o }}{% endfor %}"#, Some(r#"true|true"#)),
    (r#"{% set c=cycler(arr) %}{{ c.next() == c.current }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr,o) %}{{ c.current == arr }}|{{ c.next() == c.current }}|{{ c.current == o }}"#, Some(r#"false|true|false"#)),
    (r#"{{ false|default(arr,true) == arr }}"#, Some(r#"true"#)),
    (r#"{% set p=false|default(arr,true) %}{{ p == arr }}"#, Some(r#"true"#)),
    (r#"{{ 0|default(arr,true) == arr }}|{{ ''|default(arr,true) == arr }}"#, Some(r#"true|true"#)),
    (r#"{{ arr|default(o,true) == arr }}|{{ false|default(arr,false) == arr }}|{{ false|default(arr) == false }}"#, Some(r#"true|false|true"#)),
    (r#"{% macro m(p) %}{{ p==arr }}{% endmacro %}{{ m((arr)) }}"#, Some(r#"true"#)),
    (r#"{% macro m(p) %}{{ p==o }}{% endmacro %}{{ m(((o))) }}"#, Some(r#"true"#)),
    (r#"{% macro m(p) %}{{ p[0]==arr }}{% endmacro %}{{ m(([arr])) }}"#, Some(r#"true"#)),
    (r#"{{ ([arr]|list)[0] == arr }}"#, Some(r#"true"#)),
    (r#"{% set p=[arr]|list %}{{ p[0]==arr }}"#, Some(r#"true"#)),
    (r#"{{ ([[arr]]|list)[0][0] == arr }}"#, Some(r#"true"#)),
    (r#"{{ ({k: arr}|list)[0].value == arr }}"#, Some(r#"true"#)),
    (r#"{{ (items | sort)[0] == items[0] }}"#, Some(r#"true"#)),
    (r#"{{ (items | batch(2))[0][0] == items[0] }}"#, Some(r#"true"#)),
    (r#"{% set p=items|sort(true) %}{{ p[0] == items[2] }}"#, Some(r#"true"#)),
    (r#"{% set p=items|slice(2) %}{{ p[0][0] == items[0] }}"#, Some(r#"true"#)),
    (r#"{% set p=items|select %}{{ p[0] == items[0] }}"#, Some(r#"true"#)),
    (r#"{% set p=items|reverse|sort %}{{ p[0] == items[0] }}"#, Some(r#"true"#)),
    (r#"{% set a=[] %}{% set b=[[a]] %}{{ b|first|first == a }}|{{ b|last|last == a }}"#, Some(r#"true|true"#)),
    // Codex follow-up: literal members produced by calls keep the call result's identity.
    (r#"{% set c=cycler(arr) %}{{ [c.next()][0]==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ {k: c.next()}.k==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{% set p=[c.next()] %}{{ p[0]==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{% set p={k: c.next()} %}{{ p.k==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ [c.next()]|first==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{% for x in [c.next()] %}{{ x==arr }}{% endfor %}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ [[c.next()]][0][0]==arr }}"#, Some(r#"true"#)),
    // Codex follow-up: macro default bindings and slice padding identities.
    (r#"{% macro m(p=arr) %}{{ p==arr }}{% endmacro %}{{ m() }}"#, Some(r#"true"#)),
    (r#"{% macro m(p=o) %}{{ p==o }}{% endmacro %}{{ m() }}"#, Some(r#"true"#)),
    (r#"{% macro m(a, p=arr) %}{{ p==arr }}{% endmacro %}{{ m(1) }}"#, Some(r#"true"#)),
    (r#"{% macro m(p=arr, q=p) %}{{ q==arr }}{% endmacro %}{{ m() }}"#, Some(r#"true"#)),
    (r#"{% macro m(p=(arr)) %}{{ p==arr }}{% endmacro %}{{ m() }}"#, Some(r#"true"#)),
    (r#"{% macro m(p=[arr]) %}{{ p[0]==arr }}{% endmacro %}{{ m() }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{% macro m(p=c.next()) %}{{ p==arr }}{% endmacro %}{{ m() }}"#, Some(r#"true"#)),
    (r#"{{ (items|slice(3,o))[1][1]==items[2] }}|{{ (items|slice(3,o))[1][1]==o }}|{{ (items|slice(3,o))[2][0]==items[2] }}|{{ (items|slice(3,o))[2][1]==o }}"#, Some(r#"false|true|true|true"#)),
    (r#"{% set s=items|slice(3,o) %}{{ s[1][1]==items[2] }}|{{ s[1][1]==o }}|{{ s[2][1]==o }}|{{ s[0][0]==items[0] }}"#, Some(r#"false|true|true|true"#)),
    (r#"{{ (items|slice(3,arr))[2][1]==arr }}|{{ (items|slice(3,arr))[2][1]==items[2] }}"#, Some(r#"true|false"#)),
    // Codex follow-up: selected branches, batch padding, and duplicate dictionary keys.
    (r#"{% set c=cycler(arr) %}{{ (c.next() if true else o)==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ (c.next() or o)==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ (o if false else c.next())==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ (true and c.next())==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ (c.next() and arr)==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ (missing or c.next())==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ arr==(c.next() if false else c.next()) }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr,o) %}{{ (c.next() if true else o)==arr }}|{{ (c.next() or arr)==o }}"#, Some(r#"true|true"#)),
    (r#"{% set c=cycler(arr) %}{% set v=c.next() if true else o %}{{ v==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ [(c.next() or o)][0]==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ ((c.next() if true else o) or arr2)==arr2 }}"#, Some(r#"false"#)),
    (r#"{% set c=cycler(arr) %}{{ (o, c.next())==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler(arr) %}{{ (missing|default(c.next()))==arr }}"#, Some(r#"true"#)),
    (r#"{% set c=cycler([]) %}{{ (c.next() if false else o)==o }}|{{ (c.next() and arr)==arr }}"#, Some(r#"true|true"#)),
    (r#"{{ (items|batch(2,o))[1][1]==o }}"#, Some(r#"true"#)),
    (r#"{% set four=[[1],[2],[3],[4]] %}{{ (four|batch(3,o))[1][1]==o }}"#, Some(r#"true"#)),
    (r#"{% set p=items|batch(2,o) %}{{ p[0][0]==items[0] }}|{{ p[1][0]==items[2] }}|{{ p[1][1]==o }}"#, Some(r#"true|true|true"#)),
    (r#"{{ (items|batch(4,arr))[0][3]==arr }}|{{ (items|batch(4,arr))[0][0]==items[0] }}"#, Some(r#"true|true"#)),
    (r#"{% set p=items|batch(4,o) %}{{ p[0][3]==o }}|{{ p[0][3]==o2 }}"#, Some(r#"true|false"#)),
    (r#"{% set c=cycler(o) %}{% set p=items|batch(4,c.next()) %}{{ p[0][3]==o }}"#, Some(r#"true"#)),
    (r#"{% set p=items|batch(3.5,o) %}{{ (p|last)|last==o }}"#, Some(r#"true"#)),
    (r#"{% set p=[arr,o]|batch(4,arr2) %}{{ p[0][0]==arr }}|{{ p[0][1]==o }}|{{ p[0][2]==arr2 }}"#, Some(r#"true|true|true"#)),
    (r#"{% set p=items|batch(2) %}{{ p[1][0]==items[2] }}|{{ p[1]|length }}"#, Some(r#"true|1"#)),
    (r#"{% set p=s|batch(2,o) %}{{ p[1][1]==o }}"#, Some(r#"true"#)),
    (r#"{% set fill={inner:arr} %}{% set p=items|batch(2,fill) %}{{ p[1][1].inner==arr }}"#, Some(r#"true"#)),
    (r#"{% set p={inner:o} %}{% set b=items|batch(4,p.inner) %}{{ b[0][3]==o }}"#, Some(r#"true"#)),
    (r#"{% set p={k:arr,k:o}|list %}{{ p[0].value==o }}|{{ p[0].value==arr }}"#, Some(r#"true|false"#)),
    (r#"{% set a=[] %}{% set p={k:a,k:o}|list %}{{ p[0].value==o }}|{{ p[0].value==a }}"#, Some(r#"true|false"#)),
    (r#"{% set p={k:arr,k:o} %}{{ p.k==o }}|{{ p.k==arr }}"#, Some(r#"true|false"#)),
    (r#"{{ ({k:arr,k:o}|list)[0].value==o }}"#, Some(r#"true"#)),
    (r#"{% set p={k:arr,'k':arr2,j:arr,"k":o} if true else {} %}{{ p.k==o }}|{{ p.j==arr }}"#, Some(r#"true|true"#)),
    (r#"{% set p=[{outer: arr, outer: o}] %}{{ p[0].outer==o }}|{{ p[0].outer==arr }}"#, Some(r#"true|false"#)),
    (r#"{% set p=[{k:arr,k:o}] %}{{ p[0].k==o }}"#, Some(r#"true"#)),
    (r#"{% set p={k: [arr], k: [o]} %}{{ p.k[0]==o }}|{{ p.k[0]==arr }}"#, Some(r#"true|false"#)),
    (r#"{% set c=cycler(arr,o) %}{% set p={k:c.next(),k:c.next()}|list %}{{ p[0].value==o }}"#, Some(r#"true"#)),
    (r#"{% set p={k:arr,k:1}|list %}{{ p[0].value }}"#, Some(r#"1"#)),
    (r#"{% for key,value in {k:arr,k:o} %}{{ value==o }}|{{ value==arr }}{% endfor %}"#, Some(r#"true|false"#)),
    (r#"{% macro m(p={k:arr,k:o}) %}{{ p.k==o }}|{{ p.k==arr }}{% endmacro %}{{ m() }}"#, Some(r#"true|false"#)),
    (r#"{% set a=[] %}{% set b=[a] %}{{ {k: b}.k|last == a }}"#, Some(r#"true"#)),
    // Codex follow-up: retained identities for attribute filters.
    (r#"{{ (objs|selectattr("a"))[0] == objs[0] }}"#, Some(r#"true"#)),
    (r#"{{ (objs|rejectattr("x"))[0] == objs[0] }}"#, Some(r#"true"#)),
    (r#"{% set data=[{k:0},{k:1},{k:0},{k:2}] %}{{ (data|selectattr('k'))[0]==data[1] }}|{{ (data|selectattr('k'))[1]==data[3] }}|{{ (data|rejectattr('k'))[0]==data[0] }}|{{ (data|rejectattr('k'))[1]==data[2] }}"#, Some(r#"true|true|true|true"#)),
    (r#"{% set data=[[0],[1],[2]] %}{% set picked=data|selectattr(0) %}{{ picked[0]==data[1] }}|{{ picked[1]==data[2] }}|{{ picked[0]==data[0] }}"#, Some(r#"true|true|false"#)),
    (r#"{% set picked=[{k:[o]},{k:n}]|selectattr('k') %}{{ picked[0].k[0]==o }}"#, Some(r#"true"#)),
    (r#"{{ (items|selectattr(0))[2]==items[2] }}|{{ (items|rejectattr('missing'))[1]==items[1] }}"#, Some(r#"true|true"#)),
    // Codex follow-up: array slice and random identities.
    (r#"{{ items[:][0]==items[0] }}|{{ items[:] == items }}"#, Some(r#"true|false"#)),
    (r#"{% set p=items[:] %}{{ p[0]==items[0] }}|{{ p[2]==items[2] }}|{{ p==items }}|{{ p[0]==items[1] }}"#, Some(r#"true|true|false|false"#)),
    (r#"{{ items[1:][0]==items[1] }}|{{ items[:2][1]==items[1] }}"#, Some(r#"true|true"#)),
    (r#"{{ items[::2][1]==items[2] }}|{{ items[::-1][0]==items[2] }}|{{ items[::-1][2]==items[0] }}"#, Some(r#"true|true|true"#)),
    (r#"{{ items[-2:][0]==items[1] }}|{{ items[2:0:-1][1]==items[1] }}"#, Some(r#"true|true"#)),
    (r#"{{ [arr,o][:][1]==o }}|{{ {x:items}.x[1:][0]==items[1] }}"#, Some(r#"true|true"#)),
    (r#"{% set p=[arr,o][::-1] %}{{ p[0]==o }}|{{ p[1]==arr }}"#, Some(r#"true|true"#)),
    (r#"{{ items[::-1][1:][0]==items[1] }}"#, Some(r#"true"#)),
    (r#"{% set p=items[:] %}{% for x in p %}{{ x==items[loop.index0] }},{% endfor %}"#, Some(r#"true,true,true,"#)),
    (r#"{{ items[2:1] | length }}"#, Some(r#"0"#)),
    (r#"{% set p=[arr]|random %}{{ p==arr }}"#, Some(r#"true"#)),
    (r#"{{ ([o]|random)==o }}"#, Some(r#"true"#)),
    (r#"{% set data=[o] %}{{ (data|random)==o }}|{{ (data|random)==o2 }}"#, Some(r#"true|false"#)),
    (r#"{% set c=cycler(arr) %}{% set p=[c.next()]|random %}{{ p==arr }}"#, Some(r#"true"#)),
    (r#"{{ ([[arr,o]]|random)[1]==o }}"#, Some(r#"true"#)),
    (r#"{% set data={length:1,'0':o} %}{{ (data|random)==o }}"#, Some(r#"true"#)),
    (r#"{{ 'x'|random }}"#, Some(r#"x"#)),
];

#[test]
fn expr_operator_parity_sync() {
    let env = Environment::default();
    for (template, expected) in CASES {
        let got = env.render_string((*template).to_string(), context());
        match expected {
            Some(want) => assert_eq!(
                got.unwrap_or_else(|e| panic!("{}: {}", template, e)),
                *want,
                "{}",
                template
            ),
            None => assert!(
                got.is_err(),
                "{} should fail like Nunjucks, got {:?}",
                template,
                got
            ),
        }
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn expr_operator_parity_async() {
    let env = Environment::default();
    for (template, expected) in CASES {
        let got = env
            .render_string_async((*template).to_string(), context())
            .await;
        match expected {
            Some(want) => assert_eq!(
                got.unwrap_or_else(|e| panic!("{}: {}", template, e)),
                *want,
                "{}",
                template
            ),
            None => assert!(
                got.is_err(),
                "{} should fail like Nunjucks, got {:?}",
                template,
                got
            ),
        }
    }
}

/// Codex follow-up: an included template runs on a cloned context snapshot, which must
/// keep the caller's alias identities. Expected output recorded from Nunjucks 3.2.4.
fn include_env() -> Environment {
    let mut m = std::collections::HashMap::new();
    m.insert(
        "inner.njk".to_string(),
        "{{ p==arr }}|{{ q==arr }}|{{ b[0]==arr }}|{{ d.k==arr }}".to_string(),
    );
    let mut env = Environment::default();
    env.loader = Some(runjucks_core::loader::map_loader(m));
    env
}

const INCLUDE_CASES: &[(&str, &str)] = &[
    (
        "{% set p=arr %}{% include 'inner.njk' %}",
        "true|false|false|false",
    ),
    (
        "{% set p=arr %}{% set q=p %}{% set b=[arr] %}{% set d={k: arr} %}{% include 'inner.njk' %}",
        "true|true|true|true",
    ),
    ("{% include 'inner.njk' %}", "false|false|false|false"),
];

#[test]
fn include_snapshot_identity_parity() {
    let env = include_env();
    for (template, expected) in INCLUDE_CASES {
        let got = env.render_string((*template).to_string(), context()).unwrap();
        assert_eq!(got, *expected, "{}", template);
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn include_snapshot_identity_parity_async() {
    let env = include_env();
    for (template, expected) in INCLUDE_CASES {
        let got = env
            .render_string_async((*template).to_string(), context())
            .await
            .unwrap();
        assert_eq!(got, *expected, "{}", template);
    }
}

const MODULE_IDENTITY_CASES: &[(&str, &str, &str)] = &[
    (r#"{% set a=[] %}{% set b=a %}{% macro m() %}{{ a==b }}{% endmacro %}"#, r#"{% import 'mod.njk' as mod %}{{ mod.m() }}|{{ mod.m() }}"#, r#"true|true"#),
    (r#"{% set a=[arr] %}{% set b={x:a} %}{% set c=b %}{% macro m() %}{{ b==c }}|{{ b.x==a }}|{{ c.x[0]==a[0] }}{% endmacro %}"#, r#"{% from 'mod.njk' import m %}{{ m() }}"#, r#"true|true|true"#),
    (r#"{% set alias=arr %}{% macro m() %}{{ alias==arr }}|{{ alias==arr2 }}{% endmacro %}"#, r#"{% import 'mod.njk' as mod with context %}{{ mod.m() }}"#, r#"true|false"#),
    (r#"{% set a=[] %}{% set b=a %}{% macro m() %}{{ a==b }}{% endmacro %}"#, r#"{% import 'mod.njk' as mod %}{{ mod.m() }}|{{ mod.a==mod.b }}"#, r#"true|true"#),
];

fn module_identity_env(module: &str) -> Environment {
    let mut m = std::collections::HashMap::new();
    m.insert("mod.njk".to_string(), module.to_string());
    let mut env = Environment::default();
    env.loader = Some(runjucks_core::loader::map_loader(m));
    env
}

#[test]
fn module_snapshot_identity_parity_sync() {
    for (module, template, expected) in MODULE_IDENTITY_CASES {
        let got = module_identity_env(module)
            .render_string((*template).to_string(), context())
            .unwrap();
        assert_eq!(got, *expected, "{}", module);
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn module_snapshot_identity_parity_async() {
    for (module, template, expected) in MODULE_IDENTITY_CASES {
        let got = module_identity_env(module)
            .render_string_async((*template).to_string(), context())
            .await
            .unwrap();
        assert_eq!(got, *expected, "{}", module);
    }
}

const SORTED_GROUPED_IDENTITY_CASES: &[(&str, &str)] = &[
    (r###"{% set a={k:arr} %}{{ (a|dictsort)[0][1]==arr }}"###, r###"true"###),
    (r###"{% set a={k:arr} %}{{ (a|dictsort)[0][1]==arr2 }}"###, r###"false"###),
    (r###"{{ ({z:o,a:arr}|dictsort)[0][1]==arr }}|{{ ({z:o,a:arr}|dictsort(false,'value'))|length }}"###, r###"true|2"###),
    (r###"{{ ({k:arr,k:o}|dictsort)[0][1]==o }}|{{ ({k:arr,k:o}|dictsort)[0][1]==arr }}"###, r###"true|false"###),
    (r###"{% set a={k:arr} %}{% set p=a|dictsort %}{{ p[0][1]==arr }}"###, r###"true"###),
    (r###"{% set a={k:arr,j:items} %}{% for pair in a|dictsort %}{{ pair[0] }}:{{ pair[1]==a[pair[0]] }};{% endfor %}"###, r###"j:true;k:true;"###),
    (r###"{{ ({k:items}|dictsort)[0][1][0]==items[0] }}"###, r###"true"###),
    (r###"{% set c=cycler(arr) %}{{ ({k:c.next()}|dictsort)[0][1]==arr }}"###, r###"true"###),
    (r###"{% set data=[{k:1},{k:2}] %}{{ (data|groupby('k'))['1'][0]==data[0] }}"###, r###"true"###),
    (r###"{% set data=[o,o2,o] %}{{ (data|groupby('k'))['1'][0]==o }}|{{ (data|groupby('k'))['1'][1]==o2 }}|{{ (data|groupby('k'))['1'][2]==o }}"###, r###"true|true|true"###),
    (r###"{{ ([o,o2]|groupby('k'))[1][1]==o2 }}"###, r###"true"###),
    (r###"{% set data=[o,o2] %}{% set g=data|groupby('k') %}{{ g[1][0]==o }}|{{ g[1][1]==o }}|{{ g[1][1]==o2 }}"###, r###"true|false|true"###),
    (r###"{% set data=[arr,arr2] %}{{ (data|groupby)['1,2'][0]==arr }}|{{ (data|groupby)['1,2'][1]==arr }}"###, r###"true|false"###),
    (r###"{% set data=[[{k:1}],[{k:1}]] %}{{ (data|groupby('0.k'))[1][0]==data[0] }}"###, r###"true"###),
    (r###"{% set c=cycler(o,o2) %}{{ ([c.next(),c.next()]|groupby('k'))[1][0]==o }}"###, r###"true"###),
    (r###"{{ (nested|dictsort)[0][1].x }}|{{ ({k:o}|dictsort(true,'key'))[0][1]==o }}"###, r###"1|true"###),
];

#[test]
fn dictsort_groupby_identity_parity_sync() {
    let env = Environment::default();
    for (template, expected) in SORTED_GROUPED_IDENTITY_CASES {
        assert_eq!(
            env.render_string((*template).to_string(), context()).unwrap(),
            *expected,
            "{}",
            template
        );
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn dictsort_groupby_identity_parity_async() {
    let env = Environment::default();
    for (template, expected) in SORTED_GROUPED_IDENTITY_CASES {
        assert_eq!(
            env.render_string_async((*template).to_string(), context())
                .await
                .unwrap(),
            *expected,
            "{}",
            template
        );
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn interleaved_async_renders_isolate_identities() {
    use std::future::Future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::task::Poll;

    fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        std::pin::Pin::new(future).poll(&mut cx)
    }

    let released = Arc::new(AtomicBool::new(false));
    let mut env = Environment::default();
    let release = released.clone();
    env.add_async_filter(
        "pause".to_string(),
        Arc::new(move |input, _args| {
            let input = input.clone();
            let release = release.clone();
            Box::pin(async move {
                std::future::poll_fn(|_| {
                    if input == json!(1) && !release.load(Ordering::SeqCst) {
                        Poll::Pending
                    } else {
                        Poll::Ready(())
                    }
                })
                .await;
                Ok(input)
            })
        }),
    );
    let template = "{{ (arr) == (arr if id|pause else o) }}";
    let mut first_ctx = context();
    first_ctx["id"] = json!(1);
    let mut second_ctx = context();
    second_ctx["id"] = json!(2);

    let mut first = Box::pin(env.render_string_async(template.to_string(), first_ctx.clone()));
    assert!(poll_once(&mut first).is_pending());
    // A cancelled independent render must not affect the suspended one.
    let mut cancelled = Box::pin(env.render_string_async(template.to_string(), first_ctx.clone()));
    assert!(poll_once(&mut cancelled).is_pending());
    drop(cancelled);

    assert_eq!(
        env.render_string("{{ arr == arr2 }}".to_string(), context()).unwrap(),
        "false"
    );
    let other = env
        .render_string_async(
            "{{ (arr if (id|pause) == 1 else o) == o }}|{{ arr == arr2 }}".to_string(),
            second_ctx.clone(),
        )
        .await
        .unwrap();
    assert_eq!(other, "true|false");
    assert_eq!(
        env.render_string_async(template.to_string(), second_ctx)
            .await
            .unwrap(),
        "true"
    );
    released.store(true, Ordering::SeqCst);
    assert_eq!(first.await.unwrap(), "true");
}

const RECURSIVE_REVERSE_IDENTITY_CASES: &[(&str, &str)] = &[
    (r###"{% macro m(p,n) %}{{ (p) == (p if n==0 or m(o,0) else o) }}{% endmacro %}{{ m(arr,1) }}"###, r###"true"###),
    (r###"{% macro m(p,n) %}{{ p == (p if n==0 or m(o,0) else o) }}{% endmacro %}{{ m(arr,1) }}"###, r###"true"###),
    (r###"{% macro m(p,n) %}{{ (p) != (arr2 if n==0 or m(o,0) else o) }}{% endmacro %}{{ m(arr,1) }}"###, r###"true"###),
    (r###"{% macro m(p,n) %}{{ (p) === (p if n==0 or m(p,0) else o) }};{% endmacro %}{{ m(arr,2) }}"###, r###"true;"###),
    (r###"{{ (items|reverse|reverse)[0]==items[0] }}"###, r###"true"###),
    (r###"{{ ([arr,o]|reverse|list)[0]==o }}"###, r###"true"###),
    (r###"{{ ([arr,o]|reverse|list)[1]==arr }}|{{ ([arr,o]|reverse|list)[1]==arr2 }}"###, r###"true|false"###),
    (r###"{% set p=items|reverse|reverse|reverse %}{{ p[0]==items[2] }}|{{ p[2]==items[0] }}"###, r###"true|true"###),
    (r###"{{ (items|reverse|list)[0]==items[2] }}|{{ (items|list|reverse)[0]==items[2] }}"###, r###"true|true"###),
    (r###"{{ (items|reverse|batch(2))[1][0]==items[0] }}"###, r###"true"###),
    (r###"{% for x in items|reverse|reverse %}{{ x==items[loop.index0] }},{% endfor %}"###, r###"true,true,true,"###),
    (r###"{% set c=cycler(arr) %}{{ ([c.next(),o]|reverse|reverse)[0]==arr }}"###, r###"true"###),
    (r###"{{ ('abc'|reverse) }}|{{ ([]|reverse)|length }}|{{ ([1,2,3]|reverse)|dump }}"###, r###"cba|0|[3,2,1]"###),
    (r###"{{ (items|reverse|reverse)[0][0] }}|{{ ((items|reverse)|reverse)[1]==items[1] }}"###, r###"1|true"###),
];

#[test]
fn recursive_comparison_and_reverse_chain_parity_sync() {
    let env = Environment::default();
    for (template, expected) in RECURSIVE_REVERSE_IDENTITY_CASES {
        assert_eq!(
            env.render_string((*template).to_string(), context()).unwrap(),
            *expected,
            "{}",
            template
        );
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn recursive_comparison_and_reverse_chain_parity_async() {
    let env = Environment::default();
    for (template, expected) in RECURSIVE_REVERSE_IDENTITY_CASES {
        assert_eq!(
            env.render_string_async((*template).to_string(), context())
                .await
                .unwrap(),
            *expected,
            "{}",
            template
        );
    }
}

const RECURSIVE_LITERAL_IDENTITY_CASES: &[(&str, &str)] = &[
    (r###"{% macro m(p,n) %}{{ [p, m(o,0) if n else ""][0]==p }}{% endmacro %}{{ m(arr,1) }}"###, r###"true"###),
    (r###"{% macro m(p,n) %}{{ {a:p,b:(m(o,0) if n else '')}.a==p }}{% endmacro %}{{ m(arr,1) }}"###, r###"true"###),
    (r###"{% macro m(p,n) %}{% set q=[p,m(o,0) if n else ''] %}{{ q[0]==p }}{% endmacro %}{{ m(arr,1) }}"###, r###"true"###),
    (r###"{% macro m(p,n) %}{{ (p if n else o)==p }}{% endmacro %}{{ m(arr,1) }}"###, r###"true"###),
    (r###"{% macro outer(p,n) %}{% set q={'k':p} %}{{ [q.k, (outer(o,0) if n else '')] [0] == p }} | x {% endmacro %}{{ outer(arr,1) }}"###, r###"true | x "###),
    (r###"{% macro m(p,n) %}{{ (p if n >= 0 else o) == (o if n==0 else (p if m(o,0) or true else o)) }};{% endmacro %}{{ m(arr,1) }}"###, r###"true;"###),
];

#[test]
fn recursive_literal_identity_parity_sync() {
    let env = Environment::default();
    for (template, expected) in RECURSIVE_LITERAL_IDENTITY_CASES {
        assert_eq!(
            env.render_string((*template).to_string(), context()).unwrap(),
            *expected,
            "{}",
            template
        );
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn recursive_literal_identity_parity_async() {
    let env = Environment::default();
    for (template, expected) in RECURSIVE_LITERAL_IDENTITY_CASES {
        assert_eq!(
            env.render_string_async((*template).to_string(), context())
                .await
                .unwrap(),
            *expected,
            "{}",
            template
        );
    }
}
