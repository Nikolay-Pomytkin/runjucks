/**
 * Per-extension autoescape opt-out (Nunjucks `ext.autoescape = false`), see
 * ai_docs/PER_TEMPLATE_AUTOESCAPE.md.
 *
 * Nunjucks escapes an extension tag's result with `ext.autoescape && env.opts.autoescape`
 * (compiler.js `compileCallExtension`), where a missing / non-boolean `ext.autoescape` means `true`.
 * Runjucks exposes the same switch as the optional 5th `addExtension` argument:
 * `env.addExtension(name, tags, blocks, process, { autoescape: false })`.
 */
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { Environment } from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

function nunjucksExtension({ autoescape, block, run }) {
  const nodes = nunjucks.nodes
  function TestExtension() {
    this.tags = ['test']
    if (autoescape !== 'ABSENT') this.autoescape = autoescape
    this.parse = function parse(parser) {
      const tok = parser.nextToken()
      const args = parser.parseSignature(null, true)
      parser.advanceAfterBlockEnd(tok.value)
      if (block) {
        const body = parser.parseUntilBlocks('endtest')
        parser.advanceAfterBlockEnd()
        return new nodes.CallExtension(this, 'run', args, [body])
      }
      return new nodes.CallExtension(this, 'run', args, null)
    }
    this.run = run
  }
  return new TestExtension()
}

function renderNunjucks({ extAutoescape = 'ABSENT', envAutoescape = true, src, run, block = false }) {
  const env = new nunjucks.Environment([], { autoescape: envAutoescape })
  env.addExtension('TestExtension', nunjucksExtension({ autoescape: extAutoescape, block, run }))
  return env.renderString(src, { x: '<i>x</i>' })
}

function renderRunjucks({ extAutoescape = 'ABSENT', envAutoescape = true, src, process, blocks = null, async = false }) {
  const env = new Environment()
  env.setAutoescape(envAutoescape)
  const args = ['e', ['test'], blocks, process]
  if (extAutoescape !== 'ABSENT') args.push({ autoescape: extAutoescape })
  env.addExtension(...args)
  return async ? env.renderStringAsync(src, { x: '<i>x</i>' }) : env.renderString(src, { x: '<i>x</i>' })
}

const html = () => '<b>Foo</b>'

test('reference: nunjucks extension with autoescape false keeps raw HTML when env autoescape true', () => {
  assert.equal(renderNunjucks({ extAutoescape: false, src: '{% test "x" %}', run: html }), '<b>Foo</b>')
})

test('runjucks: extension output is escaped by default when global autoescape true', () => {
  assert.equal(renderRunjucks({ src: '{% test %}', process: html }), '&lt;b&gt;Foo&lt;/b&gt;')
})

test('runjucks: addExtension { autoescape: false } keeps raw HTML when global autoescape true', () => {
  const expected = renderNunjucks({ extAutoescape: false, src: '{% test %}', run: html })
  assert.equal(renderRunjucks({ extAutoescape: false, src: '{% test %}', process: html }), expected)
  assert.equal(expected, '<b>Foo</b>')
})

const extFlags = ['ABSENT', undefined, false, true, 0, 1, '', 'false', null]
for (const envAutoescape of [true, false]) {
  for (const extAutoescape of extFlags) {
    test(`parity matrix: env autoescape ${envAutoescape}, extension autoescape ${extAutoescape === 'ABSENT' ? '(absent)' : JSON.stringify(extAutoescape)} (${typeof extAutoescape})`, async () => {
      const expected = renderNunjucks({ extAutoescape, envAutoescape, src: '{% test %}', run: html })
      assert.equal(renderRunjucks({ extAutoescape, envAutoescape, src: '{% test %}', process: html }), expected)
      assert.equal(
        await renderRunjucks({ extAutoescape, envAutoescape, src: '{% test %}', process: html, async: true }),
        expected,
      )
    })
  }
}

test('parity: bare boolean 5th argument is accepted like { autoescape }', () => {
  const env = new Environment()
  env.setAutoescape(true)
  env.addExtension('e', ['test'], null, html, false)
  assert.equal(env.renderString('{% test %}', {}), '<b>Foo</b>')
  env.addExtension('f', ['test2'], null, html, true)
  assert.equal(env.renderString('{% test2 %}', {}), '&lt;b&gt;Foo&lt;/b&gt;')
  env.addExtension('g', ['test3'], null, html, undefined)
  assert.equal(env.renderString('{% test3 %}', {}), '&lt;b&gt;Foo&lt;/b&gt;')
  env.addExtension('h', ['test4'], null, html, null)
  assert.equal(env.renderString('{% test4 %}', {}), '&lt;b&gt;Foo&lt;/b&gt;')
})

test('parity: block extension with autoescape false leaves the body escaped but the wrapper raw', async () => {
  const blocks = { test: 'endtest' }
  const njRun = (ctx, args, body) => '<w>' + body() + '</w>'
  const rjProcess = (ctx, args, body) => '<w>' + body + '</w>'
  const src = '{% test b %}{{ x }}<u>{% endtest %}'
  for (const extAutoescape of ['ABSENT', true, false]) {
    for (const envAutoescape of [true, false]) {
      const expected = renderNunjucks({ extAutoescape, envAutoescape, src, run: njRun, block: true })
      assert.equal(
        renderRunjucks({ extAutoescape, envAutoescape, src, process: rjProcess, blocks }),
        expected,
        `sync ext=${extAutoescape} env=${envAutoescape}`,
      )
      assert.equal(
        await renderRunjucks({ extAutoescape, envAutoescape, src, process: rjProcess, blocks, async: true }),
        expected,
        `async ext=${extAutoescape} env=${envAutoescape}`,
      )
    }
  }
  assert.equal(
    renderRunjucks({ extAutoescape: false, src, process: rjProcess, blocks }),
    '<w>&lt;i&gt;x&lt;/i&gt;<u></w>',
  )
})

test('parity: global autoescape toggled after registration still gates extension output', () => {
  const env = new Environment()
  env.addExtension('e', ['test'], null, html, { autoescape: false })
  env.setAutoescape(true)
  assert.equal(env.renderString('{% test %}', {}), '<b>Foo</b>')
  env.setAutoescape(false)
  assert.equal(env.renderString('{% test %}', {}), '<b>Foo</b>')

  const d = new Environment()
  d.addExtension('e', ['test'], null, html)
  d.setAutoescape(false)
  assert.equal(d.renderString('{% test %}', {}), '<b>Foo</b>')
  d.setAutoescape(true)
  assert.equal(d.renderString('{% test %}', {}), '&lt;b&gt;Foo&lt;/b&gt;')
})

test('per-extension flag is isolated per extension and does not affect variable output', () => {
  const env = new Environment()
  env.setAutoescape(true)
  env.addExtension('raw', ['rawhtml'], null, html, { autoescape: false })
  env.addExtension('esc', ['eschtml'], null, html)
  assert.equal(
    env.renderString('{% rawhtml %}|{% eschtml %}|{{ x }}', { x: '<i>' }),
    '<b>Foo</b>|&lt;b&gt;Foo&lt;/b&gt;|&lt;i&gt;',
  )
})

test('getExtension descriptor reports autoescape; removeExtension / re-registration reset it', () => {
  const env = new Environment()
  env.setAutoescape(true)
  env.addExtension('e', ['test'], null, html)
  assert.equal(env.getExtension('e').autoescape, true)

  env.addExtension('e', ['test'], null, html, { autoescape: false })
  assert.equal(env.getExtension('e').autoescape, false)
  assert.equal(env.renderString('{% test %}', {}), '<b>Foo</b>')

  // Re-registering without options goes back to the default.
  env.addExtension('e', ['test'], null, html)
  assert.equal(env.getExtension('e').autoescape, true)
  assert.equal(env.renderString('{% test %}', {}), '&lt;b&gt;Foo&lt;/b&gt;')

  env.addExtension('e', ['test'], null, html, { autoescape: false })
  assert.equal(env.hasExtension('e'), true)
  assert.equal(env.removeExtension('e'), true)
  assert.equal(env.hasExtension('e'), false)
  assert.equal(env.getExtension('e'), null)
  env.addExtension('e', ['test'], null, html)
  assert.equal(env.getExtension('e').autoescape, true)
  assert.equal(env.renderString('{% test %}', {}), '&lt;b&gt;Foo&lt;/b&gt;')
})

test('compiled Template honors per-extension autoescape', () => {
  const env = new Environment()
  env.setAutoescape(true)
  env.addExtension('e', ['test'], null, html, { autoescape: false })
  const { compile } = require('../index.js')
  const t = compile('{% test %}', env)
  assert.equal(t.render({}), '<b>Foo</b>')
})
