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
