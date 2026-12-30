import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { Environment } from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

function snapshot(v) {
  if (Array.isArray(v)) return v.map(snapshot)
  if (v && typeof v === 'object') {
    if (v instanceof nunjucks.runtime.SafeString) return { safe: v.val }
    if (Object.keys(v).length === 1 && typeof v.__runjucks_safe === 'string') {
      return { safe: v.__runjucks_safe }
    }
    return Object.fromEntries(Object.entries(v).map(([k, item]) => [k, snapshot(item)]))
  }
  return v
}

function setup(autoescape) {
  const result = []
  for (const env of [
    (() => { const e = new Environment(); e.setAutoescape(autoescape); return e })(),
    new nunjucks.Environment(null, { autoescape }),
  ]) {
    const state = { env, seen: [] }
    const identity = (v) => { state.seen.push(snapshot(v)); return v }
    env.addFilter('identity', identity)
    env.addFilter('second', (v, arg) => identity(arg))
    env.addFilter('firstArrayItem', (v) => identity(v[0]))
    if (env instanceof nunjucks.Environment) {
      env.addFilter('asyncIdentity', (v, cb) => cb(null, identity(v)), true)
    } else {
      env.addAsyncFilter('asyncIdentity', (v) => identity(v))
    }
    env.addGlobal('echo', identity)
    result.push(state)
  }
  return result
}

async function render(env, template, context, mode) {
  try {
    return {
      value: mode === 'async'
        ? await env.renderStringAsync(template, context)
        : env.renderString(template, context),
    }
  } catch (e) {
    return { error: String(e.message || e) }
  }
}

async function compare(templates) {
  for (const autoescape of [false, true]) {
    const [rj, nj] = setup(autoescape)
    for (const icon of ['plain', String.fromCharCode(0xE000), String.fromCharCode(1), '😀', '']) {
      for (const template of templates) {
        nj.seen = []
        const expected = await render(nj.env, template, { icon }, 'sync')
        assert.equal(expected.error, undefined, 'Nunjucks: ' + template)
        for (const mode of ['sync', 'async']) {
          if (mode === 'sync' && template.includes('asyncIdentity')) continue
          rj.seen = []
          const actual = await render(rj.env, template, { icon }, mode)
          const details = JSON.stringify({ autoescape, icon, template, mode })
          assert.deepEqual(actual, expected, details)
          assert.deepEqual(rj.seen, nj.seen, 'callback values: ' + details)
        }
      }
    }
  }
}

test('custom callbacks preserve SafeString values and plain strings', async () => {
  const macro = '{% macro m() %}<b>{{ icon }}</b>{% endmacro %}'
  await compare([
    macro + '{{ m()|identity }}',
    macro + "{{ ''|second(m()) }}",
    macro + '{{ [m()]|firstArrayItem }}',
    macro + '{{ m()|asyncIdentity }}',
    macro + '{{ echo(m()) }}',
    macro + '{% filter asyncIdentity %}{{ m() }}{% endfilter %}',
    "{{ ('<b>' + icon)|safe|identity }}",
    "{{ ('<b>' + icon)|escape|identity }}",
    "{{ ('<b>' + icon)|identity }}",
    "{% set x %}{{ icon }}<{% endset %}{{ x|identity }}",
    "{% for c in '😀' %}{{ c|safe|identity }}{% endfor %}",
    "{% for c in '😀' %}{{ c|safe|identity|dump|safe }}|{{ c|identity|dump|safe }}{% endfor %}",
    "{% for c in '😀' %}{{ ''|second(c|safe)|dump|safe }}{% endfor %}",
  ])
})

test('dump ignores SafeString indentation and accepts primitive indentation', async () => {
  const templates = []
  for (const input of [
    '[1,2]',
    '{a: [1,2]}',
    '[icon]',
  ]) {
    templates.push(
      '{% macro m() %}{{ icon }}{% endmacro %}{{ ' + input + '|dump(m())|safe }}',
      '{{ ' + input + '|dump(icon|safe)|safe }}',
      '{{ ' + input + '|dump(icon)|safe }}',
      '{{ ' + input + '|dump(2)|safe }}',
      "{{ 'x'|dump|safe }}",
    )
  }
  templates.push(
    '{% set x %}{{ icon }}{% endset %}{{ [1,2]|dump(x|safe)|safe }}',
    "{% for c in '😀' %}{{ [1,2]|dump(c|safe)|safe }}{% endfor %}",
    "{% for c in '😀' %}{{ [c]|dump(c|safe)|safe }}{% endfor %}",
    '{% macro m() %}{{ icon }}{% endmacro %}{{ m()|dump(m())|safe }}',
  )
  await compare(templates)
})

test('dynamic template names decode primitive strings and reject non-string values', async () => {
  const icon = String.fromCharCode(0xE000)
  const templates = { [icon + '.njk']: 'loaded' }
  const rj = new Environment()
  rj.setTemplateMap(templates)
  const L = nunjucks.Loader.extend({
    getSource(n) {
      return templates[n] === undefined ? null : { src: templates[n], path: n, noCache: true }
    },
  })
  const nj = new nunjucks.Environment(new L())
  for (const template of [
    "{% for c in [icon] %}{% include (c + '.njk') %}{% endfor %}",
    "{% for c in [icon] %}{% import (c + '.njk') as lib %}imported{% endfor %}",
    "{% for c in [icon] %}{% extends (c + '.njk') %}{% endfor %}",
  ]) {
    const expected = await render(nj, template, { icon }, 'sync')
    assert.equal(expected.error, undefined, template + ' ' + expected.error)
    assert.deepEqual(await render(rj, template, { icon }, 'sync'), expected, template)
    assert.deepEqual(await render(rj, template, { icon }, 'async'), expected, template)
  }
  for (const template of ['{% include n %}', '{% import n as lib %}', '{% from n import x %}', '{% extends n %}']) {
    for (const mode of ['sync', 'async']) {
      const actual = await render(rj, template, { n: [1] }, mode)
      assert.match(actual.error || '', /template names must be a string/)
    }
  }
})
