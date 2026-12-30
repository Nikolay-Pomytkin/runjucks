import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { Environment } from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

async function render(env, template, context, mode) {
  try {
    const value = mode === 'async'
      ? await env.renderStringAsync(template, context)
      : env.renderString(template, context)
    return { value }
  } catch (error) {
    const message = String(error.message || error)
    return { error: message.includes('URI malformed') ? 'URI malformed' : message }
  }
}

test('urlencode validates SafeString contents as UTF-16 in sync and async rendering', async () => {
  const bodies = []
  for (const f of ['safe', 'escape', 'e', 'forceescape']) {
    bodies.push(
      '{{ c|' + f + '|urlencode }}',
      '{{ c|' + f + '|safe|urlencode }}',
      '{{ [c|' + f + ']|urlencode }}',
      '{{ [[c|' + f + ', "x"]]|urlencode }}',
      '{{ [["x", c|' + f + ']]|urlencode }}',
      '{{ {a: c|' + f + '}|urlencode }}',
      '{% set x %}{{ c }}a{% endset %}{{ x|' + f + '|urlencode }}',
      '{% macro m(v) %}{{ v }}a{% endmacro %}{{ m(c)|' + f + '|urlencode }}',
    )
  }
  bodies.push(
    '{{ c|urlencode }}',
    '{{ [c]|urlencode }}',
    '{{ [c, c]|join|safe|urlencode }}',
    '{% set x %}{{ c }}a{% endset %}{% filter urlencode %}{{ x }}{% endfilter %}',
    '{{ [["a", "b", c|safe]]|urlencode }}',
  )

  for (const autoescape of [false, true]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    for (const text of ['😀', 'a😀', String.fromCharCode(0xE000), '']) {
      for (const body of bodies) {
        const template = '{% for c in text %}' + body + '{% endfor %}'
        const context = { text }
        const expected = await render(nj, template, context, 'sync')
        for (const mode of ['sync', 'async']) {
          assert.deepEqual(
            await render(rj, template, context, mode),
            expected,
            mode + ': ' + template + ' ' + JSON.stringify(text),
          )
        }
      }
    }
  }
})

test('urlencode accepts valid SafeStrings and preserves custom filter overrides', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  const templates = [
    '{{ text|safe|urlencode }}',
    '{{ text|escape|urlencode }}',
    '{% set x %}{{ text }}{% endset %}{{ x|safe|urlencode }}',
    '{% macro m() %}{{ text }}{% endmacro %}{{ m()|urlencode }}',
    '{{ [text|safe]|urlencode }}',
  ]

  for (const text of ['', '😀', '<&>', String.fromCharCode(0xE000, 0xF000), String.fromCharCode(1, 2)]) {
    for (const template of templates) {
      const expected = await render(nj, template, { text }, 'sync')
      assert.equal(expected.error, undefined, template)
      for (const mode of ['sync', 'async']) {
        assert.deepEqual(await render(rj, template, { text }, mode), expected, mode + ': ' + template)
      }
    }
  }

  for (const env of [rj, nj]) {
    env.addFilter('urlencode', () => 'custom')
  }
  for (const template of [
    "{% for c in '😀' %}{{ c|safe|urlencode }}{% endfor %}",
    "{% for c in '😀' %}{% set x %}{{ c }}a{% endset %}{{ x|urlencode }}{% endfor %}",
    "{% for c in '😀' %}{{ [c|safe]|urlencode }}{% endfor %}",
  ]) {
    const expected = await render(nj, template, {}, 'sync')
    for (const mode of ['sync', 'async']) {
      assert.deepEqual(await render(rj, template, {}, mode), expected, mode + ': ' + template)
    }
  }
})
