/**
 * Built-in `is` tests and core tag edge cases ({% include %}, {% raw %}, {% filter %},
 * multi-target {% set %}, {% if %}/{% else %}) compared against live Nunjucks 3.2.4,
 * for both the sync and async runjucks renderers.
 */
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { mkdtempSync, rmSync, writeFileSync, mkdirSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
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

async function compareAll(env, njEnv, template, context = {}) {
  const expected = await outcome(() => njEnv.renderString(template, { ...context }))
  const sync = await outcome(() => env.renderString(template, { ...context }))
  const asyncOut = await outcome(() => env.renderStringAsync(template, { ...context }))
  assert.deepEqual(sync, expected, 'sync: ' + JSON.stringify(template))
  assert.deepEqual(asyncOut, expected, 'async: ' + JSON.stringify(template))
}

const testCases = [
  ["{% macro m() %}x{% endmacro %}{{ m is defined }},{{ m is truthy }},{{ m is iterable }},{{ m is mapping }},{{ m is callable }}", {}],
  ["{% macro m() %}x{% endmacro %}{% set m = 5 %}{{ m is callable }},{{ m is defined }}", {}],
  ["{{ range is defined }},{{ range is mapping }},{{ cycler is defined }},{{ joiner is defined }},{{ joiner() is mapping }}", {}],
  ["{{ 1 is equalto }},{{ u is equalto }},{{ n is equalto }},{{ 1 is eq }},{{ 1 is sameas }}", { n: null }],
  ["{{ 2 is even }},{{ 2.0 is even }},{{ 2.5 is even }},{{ 3 is odd }},{{ -0 is even }},{{ '4' is even }}", {}],
  ["{{ 6 is divisibleby(3) }},{{ 6 is divisibleby }},{{ 'a' is string }},{{ 1 is number }},{{ true is number }},{{ n is null }},{{ n is none }},{{ u is undefined }},{{ u is defined }}", { n: null }],
  ["{{ 'abc' is lower }},{{ 'ABC' is upper }},{{ 1 is lower }}", {}],
  ["{{ [1] is iterable }},{{ 'a' is iterable }},{{ o is mapping }},{{ [1] is mapping }},{{ n is iterable }}", { o: {}, n: null }],
  ["{{ 1 is lt(2) }},{{ 2 is ge(2) }},{{ 2 is gt(2) }},{{ 1 is le(1) }},{{ 1 is ne(2) }}", {}],
  ["{{ 1 is boolean }}", {}],
  ["{{ 1 is sequence }}", {}],
  ["{{ f is callable }},{{ f is defined }},{{ inf is number }},{{ nan is number }},{{ nan is even }}", { f: null, inf: null, nan: null }],
  ["{{ '' is falsy }},{{ '' is truthy }},{{ [] is falsy }},{{ 0 is falsy }},{{ n is falsy }}", { n: null }],
  ["{{ 'a' is escaped }},{{ ('a' | safe) is escaped }}", {}],
  ["{{ 2 is not even }},{{ 2 is not odd }},{{ u is not defined }}", {}],
  ["{{ not one is defined }},{{ not one in [2] }},{{ not arr | length }},{{ not es | length }},{{ not 1 == 2 }},{{ not 2 is odd }},{{ not 2 * 3 }},{{ not 2 ** 2 }},{{ not 1 is not odd }}", { one: 1, arr: [1], es: '' }],
  ["{{ '<b>' }}|{{\"<i>\" }}|{{ '<b>' | safe }}|{{ ('<b>') }}", {}],
]

const tagCases = [
  ["{% raw %}{{ x }}{% if %}{% endraw %}|{{ x }}", { x: 1 }],
  ["{% verbatim %}{{ x }}{# c #}{%{% endverbatim %}", { x: 1 }],
  ["{% raw %}{% raw %}x{% endraw %}{% endraw %}", {}],
  ["a  {%- raw %}  b  {% endraw %}  c", {}],
  ["a  {% raw -%}  b  {% endraw %}  c", {}],
  ["a  {% raw %}  b  {% endraw -%}  c", {}],
  ["a  {%- raw -%}  b  {%- endraw -%}  c", {}],
  ["x\ny {% raw %}abc", {}],
  ["{% raw %}{% raw %}x", {}],
  ["{% verbatim %}{% verbatim %}{{ x }}", { x: 1 }],
  ["{% raw %}a{% raw %}b{% endraw %}c", {}],
  ["{% raw %}a{% endraw\u00a0 %}", {}],
  ["{% raw %}a{%- endraw %}", {}],
  ["{% raw +%}x{% endraw %}", {}],
  ["{% raw %}{% endraw %}{% endraw %}", {}],
  ["{% filter upper %}{{ '<b>' }}{% endfilter %}", {}],
  ["{% filter safe %}<b>{{ '<i>' }}{% endfilter %}", {}],
  ["{% filter upper %}{% for i in [1,2] %}a{{ i }}{% endfor %}{% endfilter %}", {}],
  ["{% filter replace('a', 'b') %}aaa{% endfilter %}", {}],
  ["{% filter upper | trim %}  ab  {% endfilter %}", {}],
  ["{% set c %}{{ '<b>' }}{% endset %}{{ c | dump }}", {}],
  ["{% set a, b = 5 %}{{ a }},{{ b }}", {}],
  ["{% set a, b, c %}xy{% endset %}{{ a }}-{{ b }}-{{ c }}", {}],
  ["{% set a, = 1 %}", {}],
  ["{% set , a = 1 %}", {}],
  ["{% set a, b = 1, 2 %}", {}],
  ["{% if true %}a{% else if true %}b{% endif %}", {}],
  ["{% if true %}a{% endif foo %}", {}],
  ["{% if true %}a{% else foo %}b{% endif %}", {}],
  ["{% for x in [1] %}{{x}}{% endfor foo %}", {}],
  ["{% for x in [1] %}{{x}}{% else foo %}{% endfor %}", {}],
  ["{% macro m() %}x{% endmacro foo %}", {}],
  ["{% set x %}a{% endset foo %}", {}],
  ["{% filter upper %}a{% endfilter foo %}", {}],
  ["{% switch 1 %}{% case 1 %}a{% endswitch x %}", {}],
  ["{% if true %}a{% endif -%}|{% block b %}x{% endblock b %}", {}],
  ["{% if false %}a{% elif true %}b{% else %}c{% endif %}|{% if false %}a{% elif false %}b{% else %}c{% endif %}", {}],
]

test('built-in is-tests match Nunjucks 3.2.4 (sync + async)', async () => {
  const env = new runjucks.Environment()
  const njEnv = new nunjucks.Environment(null, { autoescape: true })
  for (const [t, ctx] of testCases) await compareAll(env, njEnv, t, ctx)
})

test('raw/filter/set/if tag edge cases match Nunjucks 3.2.4 (sync + async)', async () => {
  const env = new runjucks.Environment()
  const njEnv = new nunjucks.Environment(null, { autoescape: true })
  for (const [t, ctx] of tagCases) await compareAll(env, njEnv, t, ctx)
})

test('include edge cases match Nunjucks 3.2.4 (sync + async)', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'rj-include-parity-'))
  try {
    writeFileSync(join(dir, 'a.html'), 'A[{{ v }}]')
    writeFileSync(join(dir, 'b.html'), 'B')
    mkdirSync(join(dir, 'sub'))
    writeFileSync(join(dir, 'sub', 'c.html'), '{% include "./a.html" %}')
    const env = runjucks.configure(dir, { autoescape: true })
    const njEnv = new nunjucks.Environment(new nunjucks.FileSystemLoader(dir), { autoescape: true })
    const cases = [
      '{% include "a.html" %}',
      '{% include "nope.html" %}',
      '{% include "nope.html" ignore missing %}!',
      '{% include miss %}',
      '{% include miss ignore missing %}!',
      '{% include dyn %}',
      '{% include ["a.html", "b.html"] %}',
      '{% include ["nope.html"] ignore missing %}!',
      '{% include arr ignore missing %}',
      '{% include n ignore missing %}!',
      '{% include u ignore missing %}!',
      '{% include 5 ignore missing %}',
      '{% include "" ignore missing %}!',
      '{% include "sub/c.html" %}',
      '{% include "a.html" %}{% include "b.html" %}',
    ]
    const ctx = { v: '<v>', miss: 'nope.html', dyn: 'b.html', arr: ['a.html', 'b.html'], n: null }
    for (const t of cases) {
      const expected = await outcome(() => njEnv.renderString(t, { ...ctx }))
      const sync = await outcome(() => env.renderString(t, { ...ctx }))
      const asyncOut = await outcome(() => env.renderStringAsync(t, { ...ctx }))
      assert.equal(sync.ok, expected.ok, 'sync ok: ' + t)
      assert.equal(asyncOut.ok, expected.ok, 'async ok: ' + t)
      if (expected.ok) {
        assert.equal(sync.value, expected.value, 'sync: ' + t)
        assert.equal(asyncOut.value, expected.value, 'async: ' + t)
      }
    }
    // Successful include output (autoescaped context value) matches exactly.
    assert.equal(env.renderString('{% include "a.html" %}', ctx), njEnv.renderString('{% include "a.html" %}', ctx))
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
