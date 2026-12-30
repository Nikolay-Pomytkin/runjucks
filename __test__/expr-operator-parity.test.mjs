/**
 * Expression grammar, literals, and operator parity against live Nunjucks 3.2.4,
 * for both the sync and async runjucks renderers.
 */
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import runjucks from '../api.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

async function outcome(fn) {
  try {
    return { ok: true, value: await fn() }
  } catch {
    return { ok: false }
  }
}

const context = () => ({
  a: 'A', b: 'B', c: 'C', c1: true, c2: false, c3: true, x: 3,
  n: null, arr: [1, 2], arr2: [1, 2], o: { k: 1 }, o2: { k: 1 },
  items: [[1], [2], [3]], objs: [{ a: 1 }, { a: 2 }], nested: { inner: { x: 1 } },
  s: 'abc', t: true, f: false,
})

const groups = {
  'inline if expressions': [
    '{{ 1 if true else 2 }}', '{{ 1 if false else 2 }}', '{{ 1 if false }}', '{{ 1 if true }}',
    '{{ "a" if 0 else "b" }}', '{{ "a" if [] else "b" }}', '{{ "a" if "" else "b" }}',
    '{{ a if c1 else b if c2 else c }}', '{{ a if c1 else (b if c2 else c) }}', '{{ (a if c1 else b) if c2 else c }}',
    '{{ a or b if c1 else c }}', '{{ a if c1 or c2 else b }}', '{{ a and b if c1 else c }}', '{{ a if c1 and c2 else b }}',
    '{{ not a if c1 else b }}', '{{ a if not c1 else b }}', '{{ a | upper if c1 else b }}', '{{ a if c1 else b | upper }}',
    '{{ a ~ b if c1 else c }}', '{{ a if c1 else b ~ c }}', '{{ x == 1 if c1 else c }}', '{{ a if x == 1 else b }}',
    '{{ a + 1 if c1 else b }}', '{{ a if c1 else b + 1 }}', '{{ a if c1 else }}', '{{ if c1 else b }}',
    '{{ [a if c1 else b] | dump }}', '{{ {k: a if c1 else b} | dump }}', '{{ (a, b if c1 else c) }}',
    '{{ missing if c1 else b }}', '{{ a if missing else b }}', '{{ a if c1 else missing }}',
    '[{% if false %}{{ 1 if false }}{% endif %}]', '{{ (1 if false) | default("d", true) }}', '{{ [1 if false] | dump }}',
    '{{ -a if c1 else b }}', '{{ a ** 2 if c1 else b }}', '{{ a in [1] if c1 else b }}', '{{ a is odd if c1 else b }}',
  ],
  'arithmetic, unary, and floor division': [
    '{{ 7 // 2 }}', '{{ -7 // 2 }}', '{{ 7 // -2 }}', '{{ -7 // -2 }}', '{{ 7.5 // 2 }}', '{{ -7.5 // 2 }}',
    '{{ 7 // 2.5 }}', '{{ 7 // 0 }}', '{{ -7 // 0 }}', '{{ 0 // 0 }}', '{{ 7 // "2" }}', '{{ "7" // 2 }}',
    '{{ 8 // 3 % 2 }}', '{{ 7 * 3 % 2 }}', '{{ 6 / 4 % 2 }}', '{{ 8 * 4 / 2 }}', '{{ "a" + "b" - 1 }}',
    '{{ 2 ** 3 }}', '{{ 2 ** 3 ** 2 }}', '{{ 2 ** 3 ** 2 ** 1 }}', '{{ -2 ** 2 }}', '{{ (-2) ** 2 }}', '{{ -2 ** -2 }}',
    '{{ 2 ** -1 }}', '{{ 2 ** 0.5 }}', '{{ 0 ** 0 }}', '{{ 0 ** -1 }}', '{{ (-8) ** (1/3) }}', '{{ 2 ** 3 * 2 }}',
    '{{ 2 * 2 ** 3 }}', '{{ -2 ** 2 ** 3 }}', '{{ -(2 ** 2) }}', '{{ 2 ** (3 ** 2) }}', '{{ (2 ** 3) ** 2 }}',
    '{{ 7 % 3 }}', '{{ -7 % 3 }}', '{{ 7 % -3 }}', '{{ -7 % -3 }}', '{{ 7.5 % 2 }}', '{{ -7.5 % 2 }}', '{{ 7 % 2.5 }}', '{{ 7 % 0 }}',
    '{{ "a" + 1 }}', '{{ 1 + "a" }}', '{{ 1 + true }}', '{{ true + true }}', '{{ 1 + n }}', '{{ [1] + [2] }}', '{{ o + 1 }}',
    '{{ "5" - 2 }}', '{{ 5 - true }}', '{{ "a" - 1 }}', '{{ [5] - 2 }}', '{{ "5" * 2 }}', '{{ "a" * 2 }}', '{{ "5" / 2 }}',
    '{{ 1 / 0 }}', '{{ -1 / 0 }}', '{{ 0 / 0 }}', '{{ 5 / o }}',
    '{{ +5 }}', '{{ -5 }}', '{{ +"5" }}', '{{ -"5" }}', '{{ +"a" }}', '{{ +true }}', '{{ -true }}', '{{ +n }}', '{{ -n }}',
    '{{ +"" }}', '{{ -[5] }}', '{{ +o }}', '{{ - -5 }}', '{{ --5 }}', '{{ +-5 }}', '{{ -+5 }}', '{{ + +5 }}', '{{ - - -5 }}',
    '{{ true or - -1 }}', '{% if false %}{{ - -1 }}{% endif %}', '{{ 1 - -1 }}', '{{ 1 + -1 }}',
    '{{ 1 / -0 }}', '{{ -0 }}', '{{ 0 - 0 }}', '{{ 1 / (0 - 0) }}', '{{ -0 == 0 }}', '{{ (-0) | dump }}',
  ],
  'comparisons and boolean operators': [
    '{{ n == u }}', '{{ n === u }}', '{{ n != u }}', '{{ n !== u }}', '{{ "0" == 0 }}', '{{ "" == false }}', '{{ "" == 0 }}',
    '{{ false == 0 }}', '{{ true == 1 }}', '{{ n == false }}', '{{ u == 0 }}', '{{ "1" === 1 }}',
    '{{ 1 === 1 < 2 }}', '{{ 1 < 2 < 3 }}', '{{ 3 > 2 > 1 }}', '{{ 1 == 1 == true }}', '{{ "2" > "10" }}', '{{ "a" < 1 }}',
    '{{ (0/0) == (0/0) }}', '{{ (1/0) > 1 }}', '{{ (-1/0) < 0 }}', '{{ n < u }}', '{{ [1] < [2] }}',
    '{{ 1 and 2 }}', '{{ 0 and 2 }}', '{{ 1 or 2 }}', '{{ 0 or 2 }}', '{{ "" or "x" }}', '{{ u or "d" }}', '{{ n or "d" }}',
    '{{ [] or "e" }}', '{{ 0 or "" or n or "last" }}', '{{ not [] }}', '{{ not n }}', '{{ arr and o }}',
  ],
  'object and array reference equality': [
    '{{ arr == arr }}', '{{ arr === arr }}', '{{ arr != arr }}', '{{ arr !== arr }}', '{{ arr == arr2 }}', '{{ o == o }}', '{{ o == o2 }}',
    '{{ arr == [1, 2] }}', '{{ [1,2] == [1,2] }}', '{{ {} == {} }}', '{{ arr == o }}',
    '{% set p = arr %}{{ p == arr }}', '{% set p = arr %}{% set q = p %}{{ q === arr }}',
    '{% set p = items[0] %}{{ p == items[0] }}', '{% set p = nested.inner %}{{ p == nested.inner }}',
    '{{ [arr][0] == arr }}', '{{ {k: arr}.k == arr }}', '{{ {k: arr}["k"] == arr }}', '{{ [[arr]][0][0] == arr }}',
    '{{ (arr if true else o) == arr }}', '{{ (o if false else arr) == arr }}', '{{ (false or arr) == arr }}', '{{ (true and arr) == arr }}',
    '{{ (o, arr) == arr }}', '{{ arr | default(o) == arr }}', '{{ arr | list == arr }}',
    '{{ items | first == items[0] }}', '{{ items | last == items[2] }}', '{{ (items | reverse)[0] == items[2] }}',
    '{% for i in items %}{{ i == items[loop.index0] }},{% endfor %}',
    '{% for i in items | reverse %}{{ i == items[loop.revindex0] }},{% endfor %}',
    '{% for k, v in nested %}{{ v == nested.inner }},{% endfor %}',
    '{% for i in objs %}{{ i == objs[loop.index0] }},{% endfor %}',
    '{% for i in items %}{% set p = i %}{{ p == items[loop.index0] }},{% endfor %}',
    '{% set a = [arr] %}{{ a[0] == arr }}', '{% set a = {k: arr} %}{{ a.k == arr }}',
    '{% set a = [arr] %}{% set b = a %}{{ b[0] == arr }}', '{% set a = [arr] %}{% set b = a[0] %}{{ b == arr }}',
    '{% set a = [[arr]] %}{{ a[0][0] == arr }}', '{% set r = items | reverse %}{{ r[0] == items[2] }}',
    '{% for i in [arr] %}{{ i == arr }}{% endfor %}', '{% for i in [[arr]] %}{{ i[0] == arr }}{% endfor %}',
    '{{ {k: [arr]}.k[0] == arr }}', '{% macro m(a) %}{{ a[0] == arr }}{% endmacro %}{{ m([arr]) }}',
    '{% macro m(a) %}{{ a == arr }}{% endmacro %}{{ m(arr) }}', '{{ arr | safe == arr }}',
  ],
  'literals, escapes, and aggregates': [
    '{{ "\\\\n" }}',
    '{{ .5 }}', '{{ 5. }}', '{{ -1. }}', '{{ 1e5 }}', '{{ 1E3 }}', '{{ 1e-2 }}', '{{ 1.5e-2 }}', '{{ 0x10 }}', '{{ 1e }}',
    '{{ 9007199254740993 }}', '{{ 1_000 }}', '{{ 9223372036854775808. }}',
    '{{ [] | dump }}', '{{ [1,] }}', '{{ [1, 2] | dump }}', '{{ (1, 2) }}', '{{ (1,) }}', '{{ () }}', '{{ (1, 2, 3) }}',
    '{{ {a: 1, b: 2} | dump }}', '{{ {1: 1} }}', '{{ {true: 1} }}', '{{ {"a": 1} | dump }}', '{{ {a: 1,} }}',
    '{{ {1abc: 2} | dump }}', '{{ {$a: 2} | dump }}', '{{ {none: 1} }}',
    '{{ x.true }}', '{{ x.false }}', '{{ x.none }}', '{{ x.1 }}', '{{ x.1abc }}', '{{ x.if }}',
    '{% set a = {k: {q: 1}} %}{{ a }}', '{{ {k: {q: 1}} }}', '{{ {k: {q: 1} } | dump }}',
  ],
}

// String escapes are easier to spell with raw strings.
groups['literals, escapes, and aggregates'].push(
  '{{ "' + '\\n' + '" }}',
  '{{ "' + '\\\\' + '" }}',
  '{{ "' + '\\u0041' + '" }}',
  '{{ "' + '\\x41' + '" }}',
  '{{ "' + '\\0' + '" }}',
  '{{ "' + '\\a' + '" }}',
  '{{ "' + '\\t' + '" }}|{{ "' + '\\r' + '" }}',
  "{{ '" + '\\\'' + "' }}",
)


// Identity recovery regressions: no re-evaluation of stateful operands, recorded member
// identities for `first`/`last`, and `{% set %}` identity resolved before overwriting.
groups['object identity recovery'] = [
  "{% set c=cycler(true,false) %}{{ (arr if c.next() else o) == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ (c.next() and arr) == arr }}|{{ c.next() }}",
  "{% set c=cycler(false,true) %}{{ (c.next() or arr) == arr }}|{{ c.next() }}",
  "{% set c=cycler(0,1) %}{{ items[c.next()] == items[0] }}|{{ c.next() }}",
  "{% set c=cycler(0,1) %}{{ items[c.next() + 1] == items[1] }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ ((arr if c.next() else o) | default(o)) == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ (o if c.next() else arr) | default(arr) == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ ((arr if c.next() else o) | list) == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | first) == items[0] }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | last) == items[2] }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | reverse)[0] == items[2] }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ ((items if c.next() else []) | reverse)[c.next() + 1] == items[0] }}",
  "{% set c=cycler(true,false) %}{% set p = (arr if c.next() else o) %}{{ p == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{% set p = (arr if c.next() else o) | list %}{{ p == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{% set p = (items if c.next() else []) | reverse %}{{ p[0] == items[2] }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{% set p = [(arr if c.next() else o)] %}{{ p[0] == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{% for i in ((items if c.next() else []) | reverse) %}{{ i == items[loop.revindex0] }},{% endfor %}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{% for i in (items if c.next() else []) %}{{ i == items[loop.index0] }},{% endfor %}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{% macro m(a) %}{{ a == arr }}{% endmacro %}{{ m(arr if c.next() else o) }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ (arr if c.next() else o) == (arr if c.next() else o) }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ [(arr if c.next() else o)][0] == arr }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ {k: (arr if c.next() else o)}.k == arr }}|{{ c.next() }}",
  "{% set c=cycler(0,1) %}{% set k = c.next() %}{{ items[k] == items[0] }}",
  "{% set c=cycler(true,false) %}{{ (arr if c.next() else o) != o }}|{{ c.next() }}",
  "{% set c=cycler(true,false) %}{{ (arr if c.next() else o) === arr }}|{{ c.next() }}",
  "{% set a=[] %}{% set b=[a] %}{{ b|first == a }}|{{ b|last == a }}",
  "{% set a={} %}{% set b=[a] %}{{ b|first == a }}|{{ b|last == a }}",
  "{% set a=[] %}{% set b=[o,a] %}{{ b|first == o }}|{{ b|last == a }}",
  "{% set a=[] %}{% set b=[a] %}{% set e=b %}{{ e|first == a }}|{{ e|last == a }}",
  "{% set a=[] %}{% set b=[a] %}{% set d={x: b} %}{{ d.x|first == a }}|{{ d.x|last == a }}|{{ d.x[0] == a }}",
  "{% set a=[] %}{% set b=[a] %}{{ [b][0]|first == a }}|{{ {k: b}.k|last == a }}",
  "{% set a=[] %}{% set b=[a] %}{% for x in [b] %}{{ x|first == a }}{% endfor %}",
  "{% set a=[] %}{% set b=[a] %}{% macro m(x) %}{{ x|first == a }}{% endmacro %}{{ m(b) }}",
  "{% set a=[] %}{% set b=[[a]] %}{{ b|first|first == a }}|{{ b|last|last == a }}",
  "{% set b=[arr] %}{% set d={x:b} %}{{ d.x|first == arr }}|{{ d.x|last == arr }}",
  "{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=arr[0] %}{{ arr == a[0] }}|{{ arr == a[1] }}",
  "{% set arr=[1,2] %}{% set a=arr %}{% set arr=[arr] %}{{ arr[0] == a }}",
  "{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=[arr[1]] %}{{ arr[0] == a[1] }}|{{ arr[0] == a[0] }}",
  "{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=arr[1] %}{% set arr=[arr] %}{{ arr[0] == a[1] }}",
  "{% set items=[[1],[2],[3]] %}{% set a=items %}{% set items = items | reverse %}{{ items[0] == a[2] }}|{{ items[2] == a[0] }}",
  "{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=a[0] if true else arr %}{{ arr == a[0] }}",
  "{% set o={k:1} %}{% set p=o %}{% set o={x: o} %}{{ o.x == p }}",
  "{% set arr=[[1],[2]] %}{% set a=arr %}{% set arr=arr[0] %}{% set arr=arr %}{{ arr == a[0] }}",
]

// Codex follow-up: parenthesized assignment aliases, grouped callees, cycler argument
// identities, and literal member aliases through branch / `and` / `or` / comma expressions.
groups['object identity follow-up'] = [
  "{% set p=(arr) %}{{ p == arr }}",
  "{% set p=((arr)) %}{{ p == arr }}",
  "{% set q=(o) %}{{ q == o }}",
  "{% set p=(arr) %}{% set r=p %}{{ r == arr }}",
  "{{ (range)(3) }}",
  "{{ ((range))(3) }}",
  "{% set c=cycler(1,2) %}{{ (c.next)() }}|{{ (c.next)() }}",
  "{{ (cycler)(1, 2).next() }}",
  "{% macro m() %}{{ (caller)() }}{% endmacro %}{% call m() %}hi{% endcall %}",
  "{{ (range)(3) | join('-') }}",
  "{% set c=cycler(arr,o) %}{{ c.next() == arr }}|{{ c.next() == o }}|{{ c.next() == arr }}",
  "{% set e=[] %}{% set c=cycler(e) %}{{ c.next() == e }}",
  "{% set c=cycler(arr) %}{% set x=c.next() %}{{ x == arr }}",
  "{% set c=cycler(items) %}{{ c.next()[0] == items[0] }}|{{ c.next() == items }}",
  "{% set c=cycler(items) %}{% set x=c.next() %}{{ x[0] == items[0] }}",
  "{% set al=[arr] %}{% set c=cycler(al) %}{{ c.next()[0] == arr }}",
  "{% set c=cycler(o) %}{{ c.next().k == o.k }}|{{ c.next() == o }}",
  "{% set e=[] %}{% set b=[e] if true else [] %}{{ b[0]==e }}",
  "{% set e=[] %}{% set b=false or [e] %}{{ b[0]==e }}",
  "{% set e=[] %}{% set b=true and [e] %}{{ b[0]==e }}",
  "{% set e=[] %}{% set b={x:e} if true else {} %}{{ b.x==e }}",
  "{% set e=[] %}{% set b=[[e]] if true else [] %}{{ b[0][0]==e }}",
  "{% set e=[] %}{% set b=(0, [e]) %}{{ b[0]==e }}",
  "{% set e=[] %}{% set b=[e] if false else [e] %}{{ b[0]==e }}",
  "{% set cy=cycler(true,false) %}{% set e=[] %}{% set b=[e] if cy.next() else [] %}{{ b[0]==e }}|{{ cy.next() }}",
  "{% set e=[] %}{% set b={x:[e]} if true else {} %}{{ b.x[0]==e }}",
  "{% set e=[] %}{% set b=true and (false or [e]) %}{{ b[0]==e }}",
  // Codex follow-up: destructured loop cells, cycler.current, boolean default, grouped
  // macro arguments, literal members through filters, and container-producing filters.
  "{% for a,b in [[arr,o]] %}{{ a == arr }}|{{ b == o }}{% endfor %}",
  "{% for a,b in [[arr,o],[o,arr]] %}{{ a == arr }}|{{ b == o }};{% endfor %}",
  "{% set rows=[[arr,o]] %}{% for a,b in rows %}{{ a == arr }}|{{ b == o }}{% endfor %}",
  "{% for a,b in [[arr,o]]|reverse %}{{ a == arr }}|{{ b == o }}{% endfor %}",
  "{% set c=cycler(arr) %}{{ c.next() == c.current }}",
  "{% set c=cycler(arr,o) %}{{ c.current == arr }}|{{ c.next() == c.current }}|{{ c.current == o }}",
  "{{ false|default(arr,true) == arr }}",
  "{% set p=false|default(arr,true) %}{{ p == arr }}",
  "{{ 0|default(arr,true) == arr }}|{{ ''|default(arr,true) == arr }}",
  "{{ arr|default(o,true) == arr }}|{{ false|default(arr,false) == arr }}|{{ false|default(arr) == false }}",
  "{% macro m(p) %}{{ p==arr }}{% endmacro %}{{ m((arr)) }}",
  "{% macro m(p) %}{{ p==o }}{% endmacro %}{{ m(((o))) }}",
  "{% macro m(p) %}{{ p[0]==arr }}{% endmacro %}{{ m(([arr])) }}",
  "{{ ([arr]|list)[0] == arr }}",
  "{% set p=[arr]|list %}{{ p[0]==arr }}",
  "{{ ([[arr]]|list)[0][0] == arr }}",
  "{{ ({k: arr}|list)[0].value == arr }}",
  "{{ (items | sort)[0] == items[0] }}",
  "{{ (items | batch(2))[0][0] == items[0] }}",
  "{% set p=items|sort(true) %}{{ p[0] == items[2] }}",
  "{% set p=items|slice(2) %}{{ p[0][0] == items[0] }}",
  "{% set p=items|select %}{{ p[0] == items[0] }}",
  "{% set p=items|reverse|sort %}{{ p[0] == items[0] }}",
  "{% set a=[] %}{% set b=[[a]] %}{{ b|first|first == a }}|{{ b|last|last == a }}",
  // Codex follow-up: literal members produced by calls keep the call result's identity.
  "{% set c=cycler(arr) %}{{ [c.next()][0]==arr }}",
  "{% set c=cycler(arr) %}{{ {k: c.next()}.k==arr }}",
  "{% set c=cycler(arr) %}{% set p=[c.next()] %}{{ p[0]==arr }}",
  "{% set c=cycler(arr) %}{% set p={k: c.next()} %}{{ p.k==arr }}",
  "{% set c=cycler(arr) %}{{ [c.next()]|first==arr }}",
  "{% set c=cycler(arr) %}{% for x in [c.next()] %}{{ x==arr }}{% endfor %}",
  "{% set c=cycler(arr) %}{{ [[c.next()]][0][0]==arr }}",
  // Codex follow-up: macro default bindings and slice padding identities.
  "{% macro m(p=arr) %}{{ p==arr }}{% endmacro %}{{ m() }}",
  "{% macro m(p=o) %}{{ p==o }}{% endmacro %}{{ m() }}",
  "{% macro m(a, p=arr) %}{{ p==arr }}{% endmacro %}{{ m(1) }}",
  "{% macro m(p=arr, q=p) %}{{ q==arr }}{% endmacro %}{{ m() }}",
  "{% macro m(p=(arr)) %}{{ p==arr }}{% endmacro %}{{ m() }}",
  "{% macro m(p=[arr]) %}{{ p[0]==arr }}{% endmacro %}{{ m() }}",
  "{% set c=cycler(arr) %}{% macro m(p=c.next()) %}{{ p==arr }}{% endmacro %}{{ m() }}",
  "{{ (items|slice(3,o))[1][1]==items[2] }}|{{ (items|slice(3,o))[1][1]==o }}|{{ (items|slice(3,o))[2][0]==items[2] }}|{{ (items|slice(3,o))[2][1]==o }}",
  "{% set s=items|slice(3,o) %}{{ s[1][1]==items[2] }}|{{ s[1][1]==o }}|{{ s[2][1]==o }}|{{ s[0][0]==items[0] }}",
  "{{ (items|slice(3,arr))[2][1]==arr }}|{{ (items|slice(3,arr))[2][1]==items[2] }}",
]

groups['recorded identities of selected branches'] = [
  '{% set c=cycler(arr) %}{{ (c.next() if true else o)==arr }}',
  '{% set c=cycler(arr) %}{{ (c.next() or o)==arr }}',
  '{% set c=cycler(arr) %}{{ (o if false else c.next())==arr }}',
  '{% set c=cycler(arr) %}{{ (true and c.next())==arr }}',
  '{% set c=cycler(arr) %}{{ (c.next() and arr)==arr }}',
  '{% set c=cycler(arr) %}{{ (missing or c.next())==arr }}',
  '{% set c=cycler(arr) %}{{ arr==(c.next() if false else c.next()) }}',
  '{% set c=cycler(arr,o) %}{{ (c.next() if true else o)==arr }}|{{ (c.next() or arr)==o }}',
  '{% set c=cycler(arr) %}{% set v=c.next() if true else o %}{{ v==arr }}',
  '{% set c=cycler(arr) %}{{ [(c.next() or o)][0]==arr }}',
  '{% set c=cycler(arr) %}{{ ((c.next() if true else o) or arr2)==arr2 }}',
  '{% set c=cycler(arr) %}{{ (o, c.next())==arr }}',
  '{% set c=cycler(arr) %}{{ (missing|default(c.next()))==arr }}',
  '{% set c=cycler([]) %}{{ (c.next() if false else o)==o }}|{{ (c.next() and arr)==arr }}',
]

groups['batch padding identities'] = [
  '{{ (items|batch(2,o))[1][1]==o }}',
  '{% set four=[[1],[2],[3],[4]] %}{{ (four|batch(3,o))[1][1]==o }}',
  '{% set p=items|batch(2,o) %}{{ p[0][0]==items[0] }}|{{ p[1][0]==items[2] }}|{{ p[1][1]==o }}',
  '{{ (items|batch(4,arr))[0][3]==arr }}|{{ (items|batch(4,arr))[0][0]==items[0] }}',
  '{% set p=items|batch(4,o) %}{{ p[0][3]==o }}|{{ p[0][3]==o2 }}',
  '{% set c=cycler(o) %}{% set p=items|batch(4,c.next()) %}{{ p[0][3]==o }}',
  '{% set p=items|batch(3.5,o) %}{{ (p|last)|last==o }}',
  '{% set p=[arr,o]|batch(4,arr2) %}{{ p[0][0]==arr }}|{{ p[0][1]==o }}|{{ p[0][2]==arr2 }}',
  '{% set p=items|batch(2) %}{{ p[1][0]==items[2] }}|{{ p[1]|length }}',
  '{% set p=s|batch(2,o) %}{{ p[1][1]==o }}',
  '{% set fill={inner:arr} %}{% set p=items|batch(2,fill) %}{{ p[1][1].inner==arr }}',
  '{% set p={inner:o} %}{% set b=items|batch(4,p.inner) %}{{ b[0][3]==o }}',
]

groups['duplicate dictionary key identities'] = [
  '{% set p={k:arr,k:o}|list %}{{ p[0].value==o }}|{{ p[0].value==arr }}',
  '{% set a=[] %}{% set p={k:a,k:o}|list %}{{ p[0].value==o }}|{{ p[0].value==a }}',
  '{% set p={k:arr,k:o} %}{{ p.k==o }}|{{ p.k==arr }}',
  '{{ ({k:arr,k:o}|list)[0].value==o }}',
  '{% set p={k:arr,\'k\':arr2,j:arr,"k":o} if true else {} %}{{ p.k==o }}|{{ p.j==arr }}',
  '{% set p=[{outer: arr, outer: o}] %}{{ p[0].outer==o }}|{{ p[0].outer==arr }}',
  '{% set p=[{k:arr,k:o}] %}{{ p[0].k==o }}',
  '{% set p={k: [arr], k: [o]} %}{{ p.k[0]==o }}|{{ p.k[0]==arr }}',
  '{% set c=cycler(arr,o) %}{% set p={k:c.next(),k:c.next()}|list %}{{ p[0].value==o }}',
  '{% set p={k:arr,k:1}|list %}{{ p[0].value }}',
  '{% for key,value in {k:arr,k:o} %}{{ value==o }}|{{ value==arr }}{% endfor %}',
  '{% macro m(p={k:arr,k:o}) %}{{ p.k==o }}|{{ p.k==arr }}{% endmacro %}{{ m() }}',
  '{% set a=[] %}{% set b=[a] %}{{ {k: b}.k|last == a }}',
]

groups['attribute filter identities'] = [
  '{{ (objs|selectattr("a"))[0] == objs[0] }}',
  '{{ (objs|rejectattr("x"))[0] == objs[0] }}',
  '{% set data=[{k:0},{k:1},{k:0},{k:2}] %}{{ (data|selectattr(\'k\'))[0]==data[1] }}|{{ (data|selectattr(\'k\'))[1]==data[3] }}|{{ (data|rejectattr(\'k\'))[0]==data[0] }}|{{ (data|rejectattr(\'k\'))[1]==data[2] }}',
  '{% set data=[[0],[1],[2]] %}{% set picked=data|selectattr(0) %}{{ picked[0]==data[1] }}|{{ picked[1]==data[2] }}|{{ picked[0]==data[0] }}',
  '{% set picked=[{k:[o]},{k:n}]|selectattr(\'k\') %}{{ picked[0].k[0]==o }}',
  '{{ (items|selectattr(0))[2]==items[2] }}|{{ (items|rejectattr(\'missing\'))[1]==items[1] }}',
]

for (const [name, templates] of Object.entries(groups)) {
  test(`expression parity: ${name}`, async () => {
    for (const autoescape of [true, false]) {
      const nj = new nunjucks.Environment(null, { autoescape })
      const rj = new runjucks.Environment(null, { autoescape })
      for (const template of templates) {
        const expected = await outcome(() => nj.renderString(template, context()))
        const sync = await outcome(() => rj.renderString(template, context()))
        const asyncOut = await outcome(() => rj.renderStringAsync(template, context()))
        const label = `autoescape=${autoescape} ${JSON.stringify(template)}`
        assert.deepEqual(sync, expected, 'sync: ' + label)
        assert.deepEqual(asyncOut, expected, 'async: ' + label)
      }
    }
  })
}

test('expression parity: include context snapshots keep alias identities', async () => {
  const fs = await import('node:fs')
  const os = await import('node:os')
  const path = await import('node:path')
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'runjucks-include-identity-'))
  try {
    fs.writeFileSync(path.join(dir, 'inner.njk'), '{{ p==arr }}|{{ q==arr }}|{{ b[0]==arr }}|{{ d.k==arr }}')
    const templates = [
      "{% set p=arr %}{% include 'inner.njk' %}",
      "{% set p=arr %}{% set q=p %}{% set b=[arr] %}{% set d={k: arr} %}{% include 'inner.njk' %}",
      "{% include 'inner.njk' %}",
    ]
    for (const autoescape of [true, false]) {
      const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(dir), { autoescape })
      const rj = new runjucks.Environment(null, { autoescape })
      rj.setLoaderRoot(dir)
      for (const template of templates) {
        const expected = nj.renderString(template, context())
        assert.equal(rj.renderString(template, context()), expected, `sync: ${template}`)
        assert.equal(await rj.renderStringAsync(template, context()), expected, `async: ${template}`)
      }
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('expression parity: imported module snapshots keep alias identities', async () => {
  const fs = await import('node:fs')
  const os = await import('node:os')
  const path = await import('node:path')
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'runjucks-module-identity-'))
  try {
    const cases = [{"mod": "{% set a=[] %}{% set b=a %}{% macro m() %}{{ a==b }}{% endmacro %}", "t": "{% import 'mod.njk' as mod %}{{ mod.m() }}|{{ mod.m() }}", "e": "true|true"}, {"mod": "{% set a=[arr] %}{% set b={x:a} %}{% set c=b %}{% macro m() %}{{ b==c }}|{{ b.x==a }}|{{ c.x[0]==a[0] }}{% endmacro %}", "t": "{% from 'mod.njk' import m %}{{ m() }}", "e": "true|true|true"}, {"mod": "{% set alias=arr %}{% macro m() %}{{ alias==arr }}|{{ alias==arr2 }}{% endmacro %}", "t": "{% import 'mod.njk' as mod with context %}{{ mod.m() }}", "e": "true|false"}, {"mod": "{% set a=[] %}{% set b=a %}{% macro m() %}{{ a==b }}{% endmacro %}", "t": "{% import 'mod.njk' as mod %}{{ mod.m() }}|{{ mod.a==mod.b }}", "e": "true|true"}]
    for (const c of cases) {
      fs.writeFileSync(path.join(dir, 'mod.njk'), c.mod)
      const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(dir, { noCache: true }), { autoescape: false })
      const expected = nj.renderString(c.t, context())
      assert.equal(expected, c.e)
      const rj = new runjucks.Environment(null, { autoescape: false })
      rj.setLoaderRoot(dir)
      assert.equal(rj.renderString(c.t, context()), expected, 'sync: ' + c.mod)
      const asyncRj = new runjucks.Environment(null, { autoescape: false })
      asyncRj.setLoaderRoot(dir)
      assert.equal(await asyncRj.renderStringAsync(c.t, context()), expected, 'async: ' + c.mod)
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('expression parity: array slices and random preserve element identities', async () => {
  const { installJinjaCompat } = await import('../install-jinja-compat.js')
  const uninstallNj = nunjucks.installJinjaCompat()
  const uninstallRj = installJinjaCompat()
  try {
    const cases = [
      '{{ items[:][0]==items[0] }}|{{ items[:] == items }}',
      '{% set p=items[:] %}{{ p[0]==items[0] }}|{{ p[2]==items[2] }}|{{ p==items }}|{{ p[0]==items[1] }}',
      '{{ items[1:][0]==items[1] }}|{{ items[:2][1]==items[1] }}',
      '{{ items[::2][1]==items[2] }}|{{ items[::-1][0]==items[2] }}|{{ items[::-1][2]==items[0] }}',
      '{{ items[-2:][0]==items[1] }}|{{ items[2:0:-1][1]==items[1] }}',
      '{{ [arr,o][:][1]==o }}|{{ {x:items}.x[1:][0]==items[1] }}',
      '{% set p=[arr,o][::-1] %}{{ p[0]==o }}|{{ p[1]==arr }}',
      '{{ items[::-1][1:][0]==items[1] }}',
      '{% set p=items[:] %}{% for x in p %}{{ x==items[loop.index0] }},{% endfor %}',
      '{{ items[2:1] | length }}',
      '{% set p=[arr]|random %}{{ p==arr }}',
      '{{ ([o]|random)==o }}',
      '{% set data=[o] %}{{ (data|random)==o }}|{{ (data|random)==o2 }}',
      '{% set c=cycler(arr) %}{% set p=[c.next()]|random %}{{ p==arr }}',
      '{{ ([[arr,o]]|random)[1]==o }}',
      '{% set data={length:1,\'0\':o} %}{{ (data|random)==o }}',
      '{{ \'x\'|random }}',
    ]
    const nj = new nunjucks.Environment(null, { autoescape: false })
    const rj = new runjucks.Environment(null, { autoescape: false })
    for (const template of cases) {
      const expected = nj.renderString(template, context())
      assert.equal(rj.renderString(template, context()), expected, 'sync: ' + template)
      assert.equal(await rj.renderStringAsync(template, context()), expected, 'async: ' + template)
    }
  } finally {
    uninstallRj()
    uninstallNj()
  }
})

test('expression parity: dictsort and groupby preserve retained member identities', async () => {
  const cases = [
  "{% set a={k:arr} %}{{ (a|dictsort)[0][1]==arr }}",
  "{% set a={k:arr} %}{{ (a|dictsort)[0][1]==arr2 }}",
  "{{ ({z:o,a:arr}|dictsort)[0][1]==arr }}|{{ ({z:o,a:arr}|dictsort(false,'value'))|length }}",
  "{{ ({k:arr,k:o}|dictsort)[0][1]==o }}|{{ ({k:arr,k:o}|dictsort)[0][1]==arr }}",
  "{% set a={k:arr} %}{% set p=a|dictsort %}{{ p[0][1]==arr }}",
  "{% set a={k:arr,j:items} %}{% for pair in a|dictsort %}{{ pair[0] }}:{{ pair[1]==a[pair[0]] }};{% endfor %}",
  "{{ ({k:items}|dictsort)[0][1][0]==items[0] }}",
  "{% set c=cycler(arr) %}{{ ({k:c.next()}|dictsort)[0][1]==arr }}",
  "{% set data=[{k:1},{k:2}] %}{{ (data|groupby('k'))['1'][0]==data[0] }}",
  "{% set data=[o,o2,o] %}{{ (data|groupby('k'))['1'][0]==o }}|{{ (data|groupby('k'))['1'][1]==o2 }}|{{ (data|groupby('k'))['1'][2]==o }}",
  "{{ ([o,o2]|groupby('k'))[1][1]==o2 }}",
  "{% set data=[o,o2] %}{% set g=data|groupby('k') %}{{ g[1][0]==o }}|{{ g[1][1]==o }}|{{ g[1][1]==o2 }}",
  "{% set data=[arr,arr2] %}{{ (data|groupby)['1,2'][0]==arr }}|{{ (data|groupby)['1,2'][1]==arr }}",
  "{% set data=[[{k:1}],[{k:1}]] %}{{ (data|groupby('0.k'))[1][0]==data[0] }}",
  "{% set c=cycler(o,o2) %}{{ ([c.next(),c.next()]|groupby('k'))[1][0]==o }}",
  "{{ (nested|dictsort)[0][1].x }}|{{ ({k:o}|dictsort(true,'key'))[0][1]==o }}"
];
  const nj = new nunjucks.Environment(null, { autoescape: false })
  const rj = new runjucks.Environment(null, { autoescape: false })
  for (const template of cases) {
    const expected = nj.renderString(template, context())
    assert.equal(rj.renderString(template, context()), expected, 'sync: ' + template)
    assert.equal(await rj.renderStringAsync(template, context()), expected, 'async: ' + template)
  }
})

test('expression parity: recursive comparisons and reverse chains preserve identities', async () => {
  const { installJinjaCompat } = await import('../install-jinja-compat.js')
  const uninstallNj = nunjucks.installJinjaCompat()
  const uninstallRj = installJinjaCompat()
  try {
    const cases = [
  "{% macro m(p,n) %}{{ (p) == (p if n==0 or m(o,0) else o) }}{% endmacro %}{{ m(arr,1) }}",
  "{% macro m(p,n) %}{{ p == (p if n==0 or m(o,0) else o) }}{% endmacro %}{{ m(arr,1) }}",
  "{% macro m(p,n) %}{{ (p) != (arr2 if n==0 or m(o,0) else o) }}{% endmacro %}{{ m(arr,1) }}",
  "{% macro m(p,n) %}{{ (p) === (p if n==0 or m(p,0) else o) }};{% endmacro %}{{ m(arr,2) }}",
  "{{ (items|reverse|reverse)[0]==items[0] }}",
  "{{ ([arr,o]|reverse|list)[0]==o }}",
  "{{ ([arr,o]|reverse|list)[1]==arr }}|{{ ([arr,o]|reverse|list)[1]==arr2 }}",
  "{% set p=items|reverse|reverse|reverse %}{{ p[0]==items[2] }}|{{ p[2]==items[0] }}",
  "{{ (items|reverse|list)[0]==items[2] }}|{{ (items|list|reverse)[0]==items[2] }}",
  "{{ (items|reverse|batch(2))[1][0]==items[0] }}",
  "{% for x in items|reverse|reverse %}{{ x==items[loop.index0] }},{% endfor %}",
  "{% set c=cycler(arr) %}{{ ([c.next(),o]|reverse|reverse)[0]==arr }}",
  "{{ ('abc'|reverse) }}|{{ ([]|reverse)|length }}|{{ ([1,2,3]|reverse)|dump }}",
  "{{ (items|reverse|reverse)[0][0] }}|{{ ((items|reverse)|reverse)[1]==items[1] }}"
]
    const nj = new nunjucks.Environment(null, { autoescape: false })
    const rj = new runjucks.Environment(null, { autoescape: false })
    for (const template of cases) {
      const expected = nj.renderString(template, context())
      assert.equal(rj.renderString(template, context()), expected, 'sync: ' + template)
      assert.equal(await rj.renderStringAsync(template, context()), expected, 'async: ' + template)
    }
  } finally {
    uninstallRj()
    uninstallNj()
  }
})

test('expression parity: recursive calls preserve earlier literal member identities', async () => {
  const { installJinjaCompat } = await import('../install-jinja-compat.js')
  const uninstallNj = nunjucks.installJinjaCompat()
  const uninstallRj = installJinjaCompat()
  try {
    const cases = [
  "{% macro m(p,n) %}{{ [p, m(o,0) if n else \"\"][0]==p }}{% endmacro %}{{ m(arr,1) }}",
  "{% macro m(p,n) %}{{ {a:p,b:(m(o,0) if n else '')}.a==p }}{% endmacro %}{{ m(arr,1) }}",
  "{% macro m(p,n) %}{% set q=[p,m(o,0) if n else ''] %}{{ q[0]==p }}{% endmacro %}{{ m(arr,1) }}",
  "{% macro m(p,n) %}{{ (p if n else o)==p }}{% endmacro %}{{ m(arr,1) }}",
  "{% macro outer(p,n) %}{% set q={'k':p} %}{{ [q.k, (outer(o,0) if n else '')] [0] == p }} | x {% endmacro %}{{ outer(arr,1) }}",
  "{% macro m(p,n) %}{{ (p if n >= 0 else o) == (o if n==0 else (p if m(o,0) or true else o)) }};{% endmacro %}{{ m(arr,1) }}"
]
    const nj = new nunjucks.Environment(null, { autoescape: false })
    const rj = new runjucks.Environment(null, { autoescape: false })
    for (const template of cases) {
      const expected = nj.renderString(template, context())
      assert.equal(rj.renderString(template, context()), expected, 'sync: ' + template)
      assert.equal(await rj.renderStringAsync(template, context()), expected, 'async: ' + template)
    }
  } finally {
    uninstallRj()
    uninstallNj()
  }
})
