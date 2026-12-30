
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test, { after } from 'node:test'
import rj from '../api.js'
import nj from 'nunjucks'

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'runjucks-tag-delimiter-'))
after(() => fs.rmSync(dir, { recursive: true, force: true }))

const templates = {
  'a.njk': 'A',
  'base.njk': 'base:{% block b %}parent{% endblock %}',
  'm.njk': '{% macro greet() %}M{% endmacro %}',
}
const reference = new nj.Environment(new nj.FileSystemLoader(dir), { autoescape: false, noCache: true })
for (const [name, source] of Object.entries(templates)) fs.writeFileSync(path.join(dir, name), source)
const env = new rj.Environment()
env.setAutoescape(false)
env.setTemplateMap(templates)

const context = {
  x: 2,
  v: 1,
  items: [1, 2],
}

const whitespace = [
  ['space', ' '],
  ['tab', String.fromCharCode(9)],
  ['newline', String.fromCharCode(10)],
  ['carriage return', String.fromCharCode(13)],
  ['non-breaking space', String.fromCharCode(160)],
]

// Each entry replaces only the separator immediately following the indicated tag name.
const separated = [
  ['if', s => '{% if'+s+'(x) %}yes{% endif %}'],
  ['elif', s => '{% if false %}no{% elif'+s+'(x) %}yes{% endif %}'],
  ['elseif', s => '{% if false %}no{% elseif'+s+'(x) %}yes{% endif %}'],
  ['ifAsync', s => '{% ifAsync'+s+'(x) %}yes{% endif %}'],
  ['else', s => '{% if false %}no{% else'+s+' %}yes{% endif %}'],
  ['endif', s => '{% if true %}yes{% endif'+s+' %}'],
  ['for', s => '{% for'+s+'i in items %}{{i}}{% endfor %}'],
  ['endfor', s => '{% for i in items %}{{i}}{% endfor'+s+' %}'],
  ['asyncEach', s => '{% asyncEach'+s+'i in items %}{{i}}{% endeach %}'],
  ['endeach', s => '{% asyncEach i in items %}{{i}}{% endeach'+s+' %}'],
  ['asyncAll', s => '{% asyncAll'+s+'i in items %}{{i}}{% endall %}'],
  ['endall', s => '{% asyncAll i in items %}{{i}}{% endall'+s+' %}'],
  ['set', s => '{% set'+s+'z=3 %}{{z}}'],
  ['block set', s => '{% set'+s+'z %}body{% endset %}{{z}}'],
  ['endset', s => '{% set z %}body{% endset'+s+' %}{{z}}'],
  ['include', s => '{% include'+s+'"a.njk" %}'],
  ['extends', s => '{% extends'+s+'"base.njk" %}{% block b %}child{% endblock %}'],
  ['import', s => '{% import'+s+'"m.njk" as m %}{{ m.greet() }}'],
  ['from', s => '{% from'+s+'"m.njk" import greet %}{{ greet() }}'],
  ['macro', s => '{% macro'+s+'z() %}macro{% endmacro %}{{ z() }}'],
  ['endmacro', s => '{% macro z() %}macro{% endmacro'+s+' %}{{ z() }}'],
  ['call', s => '{% macro z() %}[{{ caller() }}]{% endmacro %}{% call'+s+'z() %}body{% endcall %}'],
  ['endcall', s => '{% macro z() %}[{{ caller() }}]{% endmacro %}{% call z() %}body{% endcall'+s+' %}'],
  ['filter', s => '{% filter'+s+'upper %}body{% endfilter %}'],
  ['endfilter', s => '{% filter upper %}body{% endfilter'+s+' %}'],
  ['block', s => '{% block'+s+'b %}body{% endblock %}'],
  ['endblock', s => '{% block b %}body{% endblock'+s+'b %}'],
  ['switch', s => '{% switch'+s+'(v) %}{% case 1 %}one{% endswitch %}'],
  ['case', s => '{% switch v %}{% case'+s+'(1) %}one{% endswitch %}'],
  ['default', s => '{% switch v %}{% case 9 %}nine{% default'+s+' %}other{% endswitch %}'],
  ['endswitch', s => '{% switch v %}{% case 1 %}one{% endswitch'+s+' %}'],
  ['raw', s => '{% raw'+s+' %}{{x}}{% endraw %}'],
  ['endraw', s => '{% raw %}{{x}}{% endraw'+s+' %}'],
  ['verbatim', s => '{% verbatim'+s+' %}{{x}}{% endverbatim %}'],
  ['endverbatim', s => '{% verbatim %}{{x}}{% endverbatim'+s+' %}'],
]

const adjacent = [
  '{% if(x) %}yes{% else %}no{% endif %}',
  '{% if-x %}yes{% else %}no{% endif %}',
  '{% if+x %}yes{% else %}no{% endif %}',
  '{% if[1] %}yes{% else %}no{% endif %}',
  '{% if{a:1} %}yes{% else %}no{% endif %}',
  '{% if"a" %}yes{% else %}no{% endif %}',
  "{% if'a' %}yes{% else %}no{% endif %}",
  '{% if "a" %}yes{% else %}no{% endif %}',
  '{% if false %}no{% elif(x) %}yes{% endif %}',
  '{% if false %}no{% elif-x %}yes{% endif %}',
  '{% if false %}no{% elif+x %}yes{% endif %}',
  '{% if false %}no{% elif[1] %}yes{% endif %}',
  '{% if false %}no{% elif"a" %}yes{% endif %}',
  '{% if false %}no{% elseif(x) %}yes{% endif %}',
  '{% ifAsync(x) %}yes{% else %}no{% endif %}',
  '{% ifAsync-x %}yes{% else %}no{% endif %}',
  '{% ifAsync+x %}yes{% else %}no{% endif %}',
  '{% ifAsync[1] %}yes{% else %}no{% endif %}',
  '{% ifAsync"a" %}yes{% else %}no{% endif %}',
  '{% switch(v) %}{% case(1) %}one{% default %}other{% endswitch %}',
  '{% switch-1 %}{% case-1 %}minus{% endswitch %}',
  '{% switch+1 %}{% case+1 %}plus{% endswitch %}',
  '{% switch"a" %}{% case "a" %}a{% endswitch %}',
  '{% switch "a" %}{% case"a" %}a{% endswitch %}',
  '{% include("a.njk") %}',
  '{% include"a.njk" %}',
  "{% include'a.njk' %}",
  '{% extends("base.njk") %}{% block b %}child{% endblock %}',
  '{% extends"base.njk" %}',
  '{% import("m.njk") as m %}{{ m.greet() }}',
  '{% import"m.njk" as m %}{{ m.greet() }}',
  '{% from("m.njk") import greet %}{{ greet() }}',
  '{% from"m.njk" import greet %}{{ greet() }}',
  "{% from'm.njk' import greet %}{{ greet() }}",
  '{% macro z() %}[{{ caller() }}]{% endmacro %}{% call() z() %}body{% endcall %}',
  '{% macro z(a) %}[{{ caller(a) }}]{% endmacro %}{% call(a) z(3) %}{{a}}{% endcall %}',
  '{%- if(x) -%} yes {%- endif -%}',
  '{% ifx %}bad{% endif %}',
  '{% if1 %}bad{% endif %}',
  '{% if_x %}bad{% endif %}',
  '{% fori in items %}{{i}}{% endfor %}',
]

function capture(f) {
  try { return { ok: true, value: f() } }
  catch { return { ok: false } }
}
async function captureAsync(f) {
  try { return { ok: true, value: await f() } }
  catch (e) { return { ok: false, error: String(e.message) } }
}

async function compare(source, expectedFailure = false) {
  const expected = capture(() => reference.renderString(source, context))
  assert.equal(expected.ok, !expectedFailure, 'Nunjucks reference: ' + JSON.stringify(source))
  const asyncOnly = /\{%[-\s]*(ifAsync|asyncEach|asyncAll)\b/.test(source)
  const actual = asyncOnly ? expected : capture(() => env.renderString(source, context))
  assert.deepEqual(actual, expected, 'sync: ' + JSON.stringify(source))
  const asyncActual = await captureAsync(() => env.renderStringAsync(source, context))
  assert.equal(asyncActual.ok, expected.ok, 'async: ' + JSON.stringify(source) + ' ' + (asyncActual.error || ''))
  if (expected.ok) assert.equal(asyncActual.value, expected.value, 'async: ' + JSON.stringify(source))

  env.setTemplateMap({ ...templates, 'named.njk': source })
  try {
    const named = asyncOnly ? expected : capture(() => env.renderTemplate('named.njk', context))
    assert.deepEqual(named, expected, 'named sync: ' + JSON.stringify(source))
    const namedAsync = await captureAsync(() => env.renderTemplateAsync('named.njk', context))
    assert.equal(namedAsync.ok, expected.ok, 'named async: ' + JSON.stringify(source) + ' ' + (namedAsync.error || ''))
    if (expected.ok) assert.equal(namedAsync.value, expected.value)
  } finally {
    env.setTemplateMap(templates)
  }
}

for (const [tag, make] of separated) {
  test('Nunjucks whitespace after built-in ' + tag, async () => {
    for (const [name, sep] of whitespace) {
      const invalidRawClose = (tag === 'endraw' || tag === 'endverbatim') && name === 'newline'
      if (invalidRawClose) {
        // Nunjucks itself throws a TypeError for this particular raw closing-tag form.
        assert.throws(() => reference.renderString(make(sep), context))
        continue
      }
      await compare(make(sep))
    }
  })
}

test('delimiter-adjacent built-in tags match Nunjucks', async () => {
  const failures = []
  for (const source of adjacent) {
    const referenceResult = capture(() => reference.renderString(source, context))
    try { await compare(source, !referenceResult.ok) }
    catch (e) { failures.push(e.message) }
  }
  assert.deepEqual(failures, [])
})

test('adjacent quotes and unsupported separators remain errors as in Nunjucks', async () => {
  const invalid = [
    '{% if"a" %}yes{% endif %}',
    "{% if'a' %}yes{% endif %}",
    '{% include"a.njk" %}',
    '{% extends"base.njk" %}',
    '{% import"m.njk" as m %}',
    '{% from"m.njk" import greet %}',
    '{% if' + String.fromCharCode(8195) + 'x %}yes{% endif %}',
  ]
  for (const source of invalid) await compare(source, true)
})

test('custom extension tags retain delimiter and exact-name behavior', async () => {
  const custom = new rj.Environment()
  custom.setAutoescape(false)
  custom.addExtension('custom', ['echo', 'if-custom', 'endif-custom', 'wrap'], { wrap: 'endwrap' },
    (_ctx, args, body) => 'C[' + args + ']' + (body == null ? '' : body))
  const cases = [
    ['{% echo(1) %}', 'C[(1)]'],
    ['{% echo[1] %}', 'C[[1]]'],
    ['{% echo-1 %}', 'C[-1]'],
    ['{% echo' + String.fromCharCode(9) + 'a %}', 'C[a]'],
    ['{% if-custom %}', 'C[]'],
    ['{% if(x) %}{% endif-custom %}{% endif %}', 'C[]'],
    ['{% if(x) %}{% wrap %}body{% endwrap %}{% endif %}', 'C[]body'],
  ]
  for (const [source, expected] of cases) {
    assert.equal(custom.renderString(source, context), expected, source)
    assert.equal(await custom.renderStringAsync(source, context), expected, source)
  }
})

const absent = [['omitted', []], ['undefined', [undefined]], ['null', [null]]]

test('omitted, undefined and null contexts render as empty contexts across all APIs', async () => {
  let index = 0
  try {
    for (const source of [
      'hi',
      '{{ missing }}|{{ global }}',
      '{% if missing is defined %}defined{% else %}undefined{% endif %}:{{ global }}',
      '{% include "a.njk" %}|{{ global }}',
      '{% set changed = 1 %}{{ changed }}',
    ]) {
      const fileName = 'context-' + (index++) + '.njk'
      fs.writeFileSync(path.join(dir, fileName), source)
      const e = new rj.Environment()
      e.setAutoescape(false)
      e.addGlobal('global', 'G')
      e.setTemplateMap({ ...templates, [fileName]: source })
      reference.addGlobal('global', 'G')

      const globalEnv = rj.configure({ autoescape: false })
      globalEnv.addGlobal('global', 'G')
      globalEnv.setTemplateMap({ ...templates, [fileName]: source })
      const njGlobal = nj.configure(dir, { autoescape: false, noCache: true })
      njGlobal.addGlobal('global', 'G')

      for (const [label, args] of [...absent, ['empty', [{}]], ['supplied', [{ missing: 'value' }]]]) {
        const expected = reference.renderString(source, ...args)
        const message = label + ': ' + source
        assert.equal(reference.render(fileName, ...args), expected)
        assert.equal(e.renderString(source, ...args), expected, 'Environment.renderString ' + message)
        assert.equal(e.renderTemplate(fileName, ...args), expected, 'Environment.renderTemplate ' + message)
        assert.equal(await e.renderStringAsync(source, ...args), expected, 'Environment.renderStringAsync ' + message)
        assert.equal(await e.renderTemplateAsync(fileName, ...args), expected, 'Environment.renderTemplateAsync ' + message)
        assert.equal(rj.compile(source, e).render(...args), expected, 'compile ' + message)
        assert.equal(e.getTemplate(fileName).render(...args), expected, 'getTemplate ' + message)
        assert.equal(rj.render(fileName, ...args), expected, 'render ' + message)

        const topExpected = nj.renderString(source, ...args)
        assert.equal(rj.renderString(source, ...args), topExpected, 'top-level renderString ' + message)
      }
    }
  } finally {
    rj.reset()
    nj.reset()
  }
})

test('empty contexts remain isolated and preserve strict undefined errors', async () => {
  const e = new rj.Environment()
  const strict = new rj.Environment()
  strict.configure({ throwOnUndefined: true })
  strict.setTemplateMap({ t: '{{ missing }}' })
  for (const [, args] of absent) {
    e.renderString('{% set changed = 1 %}', ...args)
    assert.equal(e.renderString('{% if changed %}yes{% else %}no{% endif %}', ...args), 'no')
    assert.throws(() => strict.renderString('{{ missing }}', ...args))
    assert.throws(() => strict.renderTemplate('t', ...args))
    await assert.rejects(async () => strict.renderStringAsync('{{ missing }}', ...args))
    await assert.rejects(async () => strict.renderTemplateAsync('t', ...args))
  }
})

test('invalid contexts, templates and JSON inputs retain their errors', async () => {
  const e = new rj.Environment()
  const cycle = {}
  cycle.self = cycle
  // Nunjucks accepts these root contexts; they do not define the missing variable.
  const supported = [() => {}, Symbol('s'), 1n]
  try {
    rj.configure({ autoescape: false }).setTemplateMap({ static: 'hi', dynamic: '{{ missing }}' })
    e.setTemplateMap({ static: 'hi', dynamic: '{{ missing }}' })
    for (const value of supported) {
      for (const [name, source] of [['static', 'hi'], ['dynamic', '{{ missing }}']]) {
        const wanted = source === 'hi' ? 'hi' : ''
        if (typeof value === 'function') {
          // Nunjucks interprets a function in place of the context as a render callback.
          assert.equal(rj.renderString(source, value), null)
          assert.equal(e.renderString(source, value), null)
          assert.equal(rj.render(name, value), null)
          assert.equal(rj.compile(source, e).render(value), null)
          assert.equal(e.renderTemplate(name, value), wanted)
        } else {
          const expected = reference.renderString(source, value) ?? ''
          assert.equal(expected, wanted)
          assert.equal(rj.renderString(source, value), wanted)
          assert.equal(e.renderString(source, value), wanted)
          assert.equal(e.renderTemplate(name, value), wanted)
          assert.equal(rj.render(name, value), wanted)
          assert.equal(rj.compile(source, e).render(value), wanted)
        }
        assert.equal(await e.renderStringAsync(source, value), wanted)
        assert.equal(await e.renderTemplateAsync(name, value), wanted)
      }
    }
    // Like Nunjucks, rendering ignores custom toJSON methods.
    const customJson = { toJSON() { return undefined } }
    assert.equal(rj.renderString('{{ missing }}', customJson), '')
    assert.equal(e.renderString('{{ missing }}', customJson), '')
    assert.equal(e.renderTemplate('dynamic', customJson), '')
    assert.equal(await e.renderStringAsync('{{ missing }}', customJson), '')
    assert.equal(await e.renderTemplateAsync('dynamic', customJson), '')

    for (const value of [cycle]) {
      assert.throws(() => rj.renderString('{{ missing }}', value))
      assert.throws(() => e.renderString('{{ missing }}', value))
      assert.throws(() => e.renderTemplate('dynamic', value))
      await assert.rejects(async () => e.renderStringAsync('{{ missing }}', value))
      await assert.rejects(async () => e.renderTemplateAsync('dynamic', value))
    }
    for (const [, args] of absent) {
      assert.throws(() => rj.renderString(...args))
      assert.throws(() => rj.renderString(42, ...args))
      assert.throws(() => rj.renderString('{% if true %}', ...args))
      assert.throws(() => e.renderString('{% unknown %}', ...args))
      assert.throws(() => e.renderTemplate('missing.njk', ...args), /missing.njk/)
      assert.throws(() => rj.render('missing.njk', ...args), /missing.njk/)
      await assert.rejects(async () => e.renderStringAsync('{% unknown %}', ...args))
      await assert.rejects(async () => e.renderTemplateAsync('missing.njk', ...args))
      assert.throws(() => rj.renderStringFromJson('{{ missing }}', ...args))
      assert.throws(() => rj.renderStringFromJsonBuffer('{{ missing }}', ...args))
    }
  } finally {
    rj.reset()
  }
})
