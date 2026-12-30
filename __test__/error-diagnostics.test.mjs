/**
 * Nunjucks-style template error diagnostics: `(name) [Line L, Column C]` prefixes on
 * lex/parse errors, with the original message preserved after the prefix.
 */
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'

import { Environment, compile } from '../index.js'

function thrown(fn) {
  try {
    fn()
  } catch (e) {
    return e
  }
  assert.fail('expected an error')
}

async function rejected(p) {
  try {
    await p
  } catch (e) {
    return e
  }
  assert.fail('expected a rejection')
}

const env = new Environment()

test('lexer errors report 1-based line and column', () => {
  const cases = [
    ['{{ x', '[Line 1, Column 1]\n  unclosed variable tag'],
    ['a\nb {{ x', '[Line 2, Column 3]\n  unclosed variable tag'],
    ["a\nb {{ 'abc }}", '[Line 2, Column 3]\n  unclosed variable tag'],
    ['x\n\n  {# comment', '[Line 3, Column 3]\n  unclosed comment'],
    ['ok\n{% if x ', '[Line 2, Column 1]\n  unclosed template tag'],
    ['{{ a {{ b }} }}', '[Line 1, Column 6]\n  nested `{{`'],
    ['x\ny {% raw %}abc', '[Line 1, Column 1]\n  '],
  ]
  for (const [src, prefix] of cases.slice(0, 6)) {
    const err = thrown(() => env.renderString(src, {}))
    assert.ok(err.message.startsWith(prefix), `${JSON.stringify(src)}: ${JSON.stringify(err.message)}`)
  }
  // Nunjucks parses the remainder of an unclosed `{% raw %}` block as normal template text.
  assert.equal(env.renderString('x\ny {% raw %}abc', {}), 'x\ny abc')
})

test('lexer positions count UTF-8 characters, not bytes', () => {
  let err = thrown(() => env.renderString('héllo {{ x', {}))
  assert.ok(err.message.startsWith('[Line 1, Column 7]\n  '), err.message)
  err = thrown(() => env.renderString('日本語\n→ {{ x', {}))
  assert.ok(err.message.startsWith('[Line 2, Column 3]\n  '), err.message)
  err = thrown(() => env.renderString('😀{{ x', {}))
  assert.ok(err.message.startsWith('[Line 1, Column 2]\n  '), err.message)
})

test('parser errors report 1-based line and column', () => {
  const cases = [
    ['{% if true %}x', '[Line 1, Column 15]\n  unclosed `{% if %}`'],
    ['x\n{% for i in y %}z', '[Line 2, Column 18]\n  expected `{% %}` tag'],
    ['{% block b %}x', '[Line 1, Column 15]\n  expected `{% endblock %}`'],
    ['a\n{% macro m() %}x\n', '[Line 3, Column 1]\n  expected `{% %}` tag'],
    ['hello\n{% endif %}', '[Line 2, Column 1]\n  unexpected'],
    ['\n\n  {{ x + }}', '[Line 3, Column 3]\n  expression parse error'],
    ['{% for x %}y{% endfor %}', '[Line 1, Column 1]\n  expected `for'],
  ]
  for (const [src, prefix] of cases) {
    const err = thrown(() => env.renderString(src, {}))
    assert.ok(err.message.startsWith(prefix), `${JSON.stringify(src)}: ${JSON.stringify(err.message)}`)
  }
})

test('inline errors carry no template name and keep the original message text', () => {
  const err = thrown(() => env.renderString('{{ x', {}))
  assert.equal(
    err.message,
    '[Line 1, Column 1]\n  unclosed variable tag: expected `}}` or `-}}` after `{{`',
  )
  // Runtime errors have no source position and are unchanged.
  const rt = thrown(() => env.renderString('{{ 1 | nosuchfilter }}', {}))
  assert.equal(rt.message, 'unknown filter `nosuchfilter`')
})

test('eager compile reports positions too', () => {
  const err = thrown(() => compile('a\n{% if x %}y', null, null, true))
  assert.ok(err.message.includes('endif'), err.message)
  assert.ok(err.message.startsWith('[Line 2, Column 12]\n  '), err.message)
})

test('named template errors report (template_name) [Line L, Column C]', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'rj-errdiag-'))
  try {
    writeFileSync(join(dir, 'bad.njk'), 'line1\nxy {{ oops')
    writeFileSync(join(dir, 'unclosed.njk'), '{% if true %}x')
    writeFileSync(join(dir, 'inc.njk'), 'a\n{% include "bad.njk" %}')
    writeFileSync(join(dir, 'ext.njk'), 'x\n{% extends "bad.njk" %}')
    writeFileSync(join(dir, 'imp.njk'), '{% import "unclosed.njk" as b %}')
    writeFileSync(join(dir, 'runtime.njk'), '{{ 1 | nosuchfilter }}')
    const e = new Environment()
    e.setLoaderRoot(dir)

    const bad = '(bad.njk) [Line 2, Column 4]\n  unclosed variable tag'
    assert.ok(thrown(() => e.renderTemplate('bad.njk', {})).message.startsWith(bad))
    assert.ok(thrown(() => e.renderTemplate('inc.njk', {})).message.startsWith(bad))
    assert.ok(thrown(() => e.renderTemplate('ext.njk', {})).message.startsWith(bad))
    assert.ok(
      thrown(() => e.renderTemplate('imp.njk', {})).message.startsWith(
        '(unclosed.njk) [Line 1, Column 15]\n  unclosed `{% if %}`',
      ),
    )
    assert.equal(
      thrown(() => e.renderTemplate('runtime.njk', {})).message,
      '(runtime.njk)\n  unknown filter `nosuchfilter`',
    )
    assert.equal(
      thrown(() => e.renderTemplate('missing.njk', {})).message,
      'template not found: missing.njk',
    )

    if (typeof e.renderTemplateAsync === 'function') {
      const a = await rejected(e.renderTemplateAsync('bad.njk', {}))
      assert.ok(a.message.includes(bad), a.message)
      const b = await rejected(e.renderTemplateAsync('inc.njk', {}))
      assert.ok(b.message.includes(bad), b.message)
      const c = await rejected(e.renderTemplateAsync('ext.njk', {}))
      assert.ok(c.message.includes(bad), c.message)
      const d = await rejected(e.renderTemplateAsync('imp.njk', {}))
      assert.ok(d.message.includes('(unclosed.njk) [Line 1, Column 15]'), d.message)
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
