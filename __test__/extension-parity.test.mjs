/**
 * Custom extension parity hardening (Nunjucks 3.2.4 reference behavior).
 *
 * Runjucks extensions are declarative: process(context, args, body) receives the raw argument
 * text, whereas Nunjucks extensions evaluate parseSignature() arguments. These tests therefore
 * compare tag recognition, block structure, whitespace control, escaping, and management API
 * behavior rather than evaluated argument values.
 */
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { Environment } from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

function rjEnv({ block = false, autoescape = false, process, options } = {}) {
  const env = new Environment()
  env.setAutoescape(autoescape)
  env.addExtension(
    'e',
    ['foo'],
    block ? { foo: 'endfoo' } : null,
    process ?? ((ctx, args, body) => '<' + JSON.stringify(args) + '|' + JSON.stringify(body) + '>'),
    options,
  )
  return env
}

function njEnv({ block = false, autoescape = false, run } = {}) {
  const env = new nunjucks.Environment(null, { autoescape })
  const ext = {
    tags: ['foo'],
    parse(parser, nodes) {
      const tok = parser.nextToken()
      const args = parser.parseSignature(null, true)
      parser.advanceAfterBlockEnd(tok.value)
      if (!block) return new nodes.CallExtension(this, 'run', args)
      const body = parser.parseUntilBlocks('endfoo')
      parser.advanceAfterBlockEnd()
      return new nodes.CallExtension(this, 'run', args, [body])
    },
    run:
      run ??
      function (context, ...rest) {
        const body = block ? rest[rest.length - 1]() : null
        const args = block ? rest.slice(0, -1) : rest
        return '<' + JSON.stringify(args.map(String)) + '|' + JSON.stringify(body) + '>'
      },
  }
  env.addExtension('e', ext)
  return env
}

const outcome = (fn) => {
  try {
    return { ok: true, value: fn() }
  } catch (e) {
    return { ok: false, error: String(e && e.message) }
  }
}
const asyncOutcome = async (fn) => {
  try {
    return { ok: true, value: await fn() }
  } catch (e) {
    return { ok: false, error: String(e && e.message) }
  }
}

test('custom tag name may be followed by any Nunjucks whitespace (tab, newline, CR, NBSP)', () => {
  const env = rjEnv()
  for (const ws of [' ', '\t', '\n', '\r', '\u00a0', '\t \n']) {
    assert.equal(env.renderString('{% foo' + ws + 'a b %}', {}), '<"a b"|null>', JSON.stringify(ws))
  }
  const b = rjEnv({ block: true })
  assert.equal(b.renderString('{% foo\tx %}y{% endfoo %}', {}), '<"x"|"y">')
})

test('delimiter-adjacent arguments still invoke the custom tag, as in Nunjucks', () => {
  const env = rjEnv()
  const nj = njEnv()
  for (const [src, rawArgs] of [
    ['{% foo-bar %}', '-bar'],
    ['{% foo+1 %}', '+1'],
    ['{% foo[1, 2] %}', '[1, 2]'],
    ['{% foo{a: 1} %}', '{a: 1}'],
    ['{% foo-(1) %}', '-(1)'],
  ]) {
    assert.equal(outcome(() => nj.renderString(src, {})).ok, true, 'nunjucks accepts ' + src)
    assert.equal(env.renderString(src, {}), '<' + JSON.stringify(rawArgs) + '|null>', src)
  }
  const b = rjEnv({ block: true })
  assert.equal(b.renderString('{% foo-x %}y{% endfoo %}', {}), '<"-x"|"y">')
})

test('a registered tag name containing a delimiter is matched verbatim', () => {
  const env = new Environment()
  env.setAutoescape(false)
  env.addExtension('a', ['foo'], null, (c, args) => 'A(' + args + ')')
  env.addExtension('b', ['foo-bar'], null, (c, args) => 'B(' + args + ')')
  assert.equal(env.renderString('{% foo-bar x %}|{% foo-baz %}', {}), 'B(x)|A(-baz)')
})

test('raw args keep escaped quotes, delimiters inside strings, commas in arrays/dicts, kwargs', () => {
  const env = rjEnv()
  const src = '{% foo "a\\"b", \'c%}\', [1, 2], {x: 1, y: 2}, k=3 %}'
  assert.equal(
    env.renderString(src, {}),
    '<' + JSON.stringify('"a\\"b", \'c%}\', [1, 2], {x: 1, y: 2}, k=3') + '|null>',
  )
  assert.equal(env.renderString('{% foo %}', {}), '<""|null>')
  assert.equal(env.renderString('{%- foo -%}', {}), '<""|null>')
})

test('whitespace control around custom tags matches Nunjucks', () => {
  for (const block of [false, true]) {
    const rj = rjEnv({ block, process: () => 'F' })
    const nj = njEnv({ block, run: () => 'F' })
    const wrap = (open, close) => (block ? open + 'x' + close : open)
    const cases = [
      wrap('{%- foo %}', '{% endfoo %}'),
      wrap('{% foo -%}', '{% endfoo %}'),
      wrap('{%- foo -%}', '{% endfoo -%}'),
      wrap('{% foo %}', '{% endfoo %}'),
      wrap('{%- foo %}', '{%- endfoo %}'),
    ]
    for (const tag of cases) {
      const src = 'a  \n  ' + tag + '  \n  b'
      assert.equal(rj.renderString(src, {}), nj.renderString(src, {}), JSON.stringify(src) + ' block=' + block)
    }
  }
})

test('nested same-name block extensions and unclosed block errors', () => {
  const env = rjEnv({ block: true })
  assert.equal(
    env.renderString('{% foo %}A{% foo %}B{% endfoo %}C{% endfoo %}', {}),
    '<""|"A<\\"\\"|\\"B\\">C">',
  )
  assert.throws(() => env.renderString('{% foo %}x', {}), /unclosed `{% foo %}`: missing `{% endfoo %}`/)
  assert.throws(() => env.renderString('{% foo %}{% foo %}x{% endfoo %}', {}), /missing `{% endfoo %}`/)
  assert.throws(() => env.renderString('{% endfoo %}', {}), /without matching opening/)
})

test('block end tag must stand alone, as in Nunjucks', () => {
  const env = rjEnv({ block: true })
  const nj = njEnv({ block: true })
  for (const src of ['{% foo %}x{% endfoo junk %}', '{% foo %}x{% endfoo(1) %}', '{% foo %}x{% endfoo-x %}']) {
    assert.equal(outcome(() => nj.renderString(src, {})).ok, false, 'nunjucks rejects ' + src)
    assert.throws(() => env.renderString(src, {}), /without matching opening/, src)
  }
  assert.equal(env.renderString('{% foo %}x{% endfoo  %}', {}), '<""|"x">')
})

test('block body sees loop and local variables (sync + async)', async () => {
  const env = rjEnv({ block: true, process: (c, a, body) => body })
  const src = '{% for i in [1, 2] %}{% foo %}{{ i }}{{ loop.index }}{% endfoo %}{% endfor %}'
  assert.equal(env.renderString(src, {}), '1122')
  assert.equal(await env.renderStringAsync(src, {}), '1122')
  const m = '{% macro m(v) %}{% foo %}{{ v }}{% endfoo %}{% endmacro %}{{ m("q") }}'
  assert.equal(env.renderString(m, {}), 'q')
  assert.equal(await env.renderStringAsync(m, {}), 'q')
})

test('SafeString returned by process is not escaped (sync + async), like Nunjucks', async () => {
  const safe = () => new nunjucks.runtime.SafeString('<b>x</b>')
  const rj = rjEnv({ autoescape: true, process: safe })
  const nj = njEnv({ autoescape: true, run: safe })
  assert.equal(nj.renderString('{% foo %}', {}), '<b>x</b>')
  assert.equal(rj.renderString('{% foo %}', {}), '<b>x</b>')
  assert.equal(await rj.renderStringAsync('{% foo %}', {}), '<b>x</b>')
  // Plain strings are still escaped, and the safe flag does not leak to the next tag.
  const mixed = rjEnv({ autoescape: true, process: (c, a) => (a.trim() === 'safe' ? safe() : '<i>') })
  assert.equal(mixed.renderString('{% foo safe %}{% foo %}{% foo safe %}', {}), '<b>x</b>&lt;i&gt;<b>x</b>')
  assert.equal(await mixed.renderStringAsync('{% foo %}{% foo safe %}', {}), '&lt;i&gt;<b>x</b>')
})

test('extension management: cache follows add / remove / replace / ownership changes', () => {
  const env = new Environment()
  env.setAutoescape(false)
  const src = '{% foo %}'
  assert.throws(() => env.renderString(src, {}), /unsupported tag keyword/)
  env.addExtension('e1', ['foo'], null, () => '1')
  assert.equal(env.renderString(src, {}), '1')
  env.addExtension('e1', ['foo'], null, () => '1b')
  assert.equal(env.renderString(src, {}), '1b')
  assert.equal(env.removeExtension('e1'), true)
  assert.throws(() => env.renderString(src, {}), /unsupported tag keyword/)
  env.addExtension('e2', ['foo'], null, () => '2')
  assert.equal(env.renderString(src, {}), '2')
  env.removeExtension('e2')
  env.addExtension('e3', ['foo'], { foo: 'endfoo' }, (c, a, b) => '3[' + b + ']')
  assert.equal(env.renderString('{% foo %}x{% endfoo %}', {}), '3[x]')
  env.removeExtension('e3')
  env.addExtension('e4', ['foo'], { foo: 'endbar' }, (c, a, b) => '4[' + b + ']')
  assert.equal(env.renderString('{% foo %}x{% endbar %}', {}), '4[x]')
  assert.equal(env.removeExtension('nope'), false)
  assert.equal(env.hasExtension('nope'), false)
  assert.equal(env.getExtension('nope'), null)
})

test('named templates and included templates see extension ownership changes', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rj-ext-'))
  fs.writeFileSync(path.join(dir, 'a.njk'), '{% foo %}')
  fs.writeFileSync(path.join(dir, 'inc.njk'), '{% foo %}')
  fs.writeFileSync(path.join(dir, 'm.njk'), 'M{% include "inc.njk" %}')
  const env = new Environment()
  env.setLoaderRoot(dir)
  env.setAutoescape(false)
  env.addExtension('e1', ['foo'], null, () => '1')
  assert.equal(env.renderTemplate('a.njk', {}), '1')
  assert.equal(env.renderTemplate('m.njk', {}), 'M1')
  env.removeExtension('e1')
  env.addExtension('e2', ['foo'], null, () => '2')
  assert.equal(env.renderTemplate('a.njk', {}), '2')
  assert.equal(env.renderTemplate('m.njk', {}), 'M2')
  assert.equal(await env.renderTemplateAsync('a.njk', {}), '2')
  env.removeExtension('e2')
  assert.throws(() => env.renderTemplate('a.njk', {}), /unsupported tag keyword/)
})

test('registration rejects end tags that collide with opening tags and invalid names', () => {
  const env = new Environment()
  env.addExtension('a', ['foo'], { foo: 'endfoo' }, () => '')
  assert.throws(() => env.addExtension('b', ['endfoo'], null, () => ''), /already the end tag/)
  assert.throws(() => env.addExtension('c', ['bar'], { bar: 'foo' }, () => ''), /already registered as a tag/)
  assert.throws(() => env.addExtension('d', ['zap'], { zap: 'zap' }, () => ''), /also declared as an opening tag/)
  assert.throws(() => env.addExtension('f', [''], null, () => ''), /must not be empty/)
  assert.throws(() => env.addExtension('g', ['foo2'], { foo2: '' }, () => ''), /must not be empty/)
  // Failed registrations leave the original extension intact.
  assert.equal(env.hasExtension('b'), false)
  assert.deepEqual(env.getExtension('a').blocks, { foo: 'endfoo' })
})

test('errors thrown by process propagate with their message (sync + async)', async () => {
  const env = rjEnv({
    process: () => {
      throw new TypeError('extension exploded')
    },
  })
  assert.throws(() => env.renderString('{% foo %}', {}), /TypeError: extension exploded/)
  const r = await asyncOutcome(() => env.renderStringAsync('{% foo %}', {}))
  assert.equal(r.ok, false)
  assert.match(r.error, /TypeError: extension exploded/)

  const body = rjEnv({
    block: true,
    process: () => {
      throw new RangeError('block exploded')
    },
  })
  assert.throws(() => body.renderString('{% foo %}x{% endfoo %}', {}), /RangeError: block exploded/)
})

test('async process returning a Promise is rejected with an extension-aware message', async () => {
  const env = rjEnv({ process: async () => 'later' })
  assert.throws(() => env.renderString('{% foo %}', {}), /returned a Promise.*addExtension/s)
  const r = await asyncOutcome(() => env.renderStringAsync('{% foo %}', {}))
  assert.equal(r.ok, false)
  assert.match(r.error, /returned a Promise/)
})

test('sync and async rendering agree for custom tags in for/macro/include/block/asyncEach', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rj-ext-async-'))
  fs.writeFileSync(path.join(dir, 'inc.njk'), 'I{% foo inc %}{% endfoo %}{% foo %}{{ v }}{% endfoo %}')
  fs.writeFileSync(path.join(dir, 'base.njk'), '{% block c %}{% foo base %}{% endfoo %}{% endblock %}')
  fs.writeFileSync(
    path.join(dir, 'child.njk'),
    '{% extends "base.njk" %}{% block c %}{{ super() }}|{% foo child %}{% endfoo %}{% endblock %}',
  )
  const env = new Environment()
  env.setLoaderRoot(dir)
  env.setAutoescape(true)
  env.addExtension('s', ['bar'], null, (c, a) => '<' + a.trim() + ':' + (c.i ?? '') + '>')
  env.addExtension('b', ['foo'], { foo: 'endfoo' }, (c, a, b) => '[' + a.trim() + ':' + b + ']')
  const templates = [
    '{% for i in [1, 2] %}{% bar i %}{% foo %}{{ i }}{{ loop.index }}{% endfoo %}{% endfor %}',
    '{% macro m(v) %}{% bar v %}{% endmacro %}{{ m("<m>") }}',
    '{% include "inc.njk" %}',
    '{% include "child.njk" %}',
    'x {%- bar y -%} z {% bar-q %}',
  ]
  for (const src of templates) {
    const s = env.renderString(src, { v: '<v>' })
    const a = await env.renderStringAsync(src, { v: '<v>' })
    assert.equal(a, s, src)
  }
  assert.equal(env.renderString('{% include "inc.njk" %}', { v: '<v>' }), 'I[inc:][:&amp;lt;v&amp;gt;]')
  const each = '{% asyncEach i in [1, 2] %}{% bar i %}{% foo %}{{ loop.index }}{% endfoo %}{% endeach %}'
  assert.equal(await env.renderStringAsync(each, {}), '&lt;i:1&gt;[:1]&lt;i:2&gt;[:2]')
  const all = '{% asyncAll i in [1, 2] %}{% bar\ti %}{% endall %}'
  assert.equal(await env.renderStringAsync(all, {}), '&lt;i:1&gt;&lt;i:2&gt;')
})
