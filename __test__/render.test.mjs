import assert from 'node:assert/strict'
import test from 'node:test'
import {
  compile,
  configure,
  Environment,
  render,
  renderString,
  reset,
  Template,
} from '../index.js'

test('renderString: empty template', () => {
  assert.equal(renderString('', {}), '')
})

test('renderString: multiline and unicode', () => {
  const s = 'line1\n你好\n🦀'
  assert.equal(renderString(s, {}), s)
})

test('renderString: plain text without delimiters is unchanged', () => {
  assert.equal(
    renderString('no substitution yet', { name: 'Ada', n: 42 }),
    'no substitution yet',
  )
})

test('Environment: toggling autoescape is stable for plain text', () => {
  const env = new Environment()
  env.setAutoescape(true)
  assert.equal(env.renderString('ok', {}), 'ok')
  env.setAutoescape(false)
  assert.equal(env.renderString('ok', {}), 'ok')
})

test('Environment: setDev does not throw', () => {
  const env = new Environment()
  env.setDev(true)
  assert.equal(env.renderString('x', {}), 'x')
  env.setDev(false)
})

test('addFilter: JS callback runs with (input, ...args)', () => {
  const env = new Environment()
  env.addFilter('double', (s) => String(s) + String(s))
  assert.equal(env.renderString('{{ "a" | double }}', {}), 'aa')
})

test('addFilter: overrides built-in upper', () => {
  const env = new Environment()
  env.addFilter('upper', () => 'custom')
  assert.equal(env.renderString('{{ "x" | upper }}', {}), 'custom')
})

test('addFilter: filter names are not callable or defined values', () => {
  const env = new Environment()
  env.addFilter('double', (s) => String(s) + String(s))
  assert.equal(
    env.renderString('{{ "a" | double }} {{ double is callable }} {{ double is defined }}', {}),
    'aa false false',
  )
  assert.equal(env.renderString('{{ upper is callable }} {{ upper is defined }}', {}), 'false false')
})

test('addGlobal: exposes JSON value to templates', () => {
  const env = new Environment()
  env.addGlobal('greeting', 'Hello')
  assert.equal(env.renderString('{{ greeting }}', {}), 'Hello')
})

test('addGlobal: JS function is callable from expressions', () => {
  const env = new Environment()
  env.addGlobal('add', (a, b) => Number(a) + Number(b))
  assert.equal(env.renderString('{{ add(1, 2) }}', {}), '3')
  assert.equal(env.renderString('{{ add is callable }}', {}), 'true')
  assert.equal(env.renderString('{{ add }}', {}), '')
})

test('addGlobal: keyword args become trailing object (Nunjucks-style)', () => {
  const env = new Environment()
  env.addGlobal('g', (x, y, opts) => Number(x) + Number(y) + Number(opts?.y ?? 0))
  assert.equal(env.renderString('{{ g(1, 2, y=100) }}', {}), '103')
})

test('configure: sets autoescape and dev', () => {
  const env = new Environment()
  env.configure({ autoescape: false, dev: true })
  assert.equal(env.renderString('{{ "<b>" }}', {}), '<b>')
})

test('configure: throwOnUndefined rejects outputting missing variables', () => {
  const env = new Environment()
  env.configure({ throwOnUndefined: true })
  assert.throws(() => env.renderString('{{ nope }}', {}), /attempted to output null or undefined value/)
})

test('addTest: custom is test', () => {
  const env = new Environment()
  env.addTest('multiple_of_three', (v, n) => Number(n) !== 0 && Number(v) % Number(n) === 0)
  assert.equal(env.renderString('{{ 9 is multiple_of_three(3) }}', {}), 'true')
  assert.equal(env.renderString('{{ 10 is multiple_of_three(3) }}', {}), 'false')
})

test('compile: returns Template with render()', () => {
  const env = new Environment()
  env.configure({ autoescape: false })
  const tmpl = compile('Hello {{ name }}', env)
  assert.equal(tmpl.render({ name: 'Ada' }), 'Hello Ada')
})

test('compile: repeated .render() calls produce consistent output', () => {
  const env = new Environment()
  env.configure({ autoescape: false })
  const tmpl = compile('{{ n }}', env)
  assert.equal(tmpl.render({ n: 1 }), '1')
  assert.equal(tmpl.render({ n: 1 }), '1')
})

test('compile: autoescape can be toggled after compile and affects output', () => {
  const env = new Environment()
  env.configure({ autoescape: true })
  const tmpl = compile('{{ s }}', env)
  assert.equal(tmpl.render({ s: '<b>' }), '&lt;b&gt;')
  env.setAutoescape(false)
  assert.equal(tmpl.render({ s: '<b>' }), '<b>')
})

test('setTemplateMap: getTemplate sees updated sources after replacement', () => {
  const env = new Environment()
  env.setTemplateMap({ 'x.njk': 'v1' })
  assert.equal(env.getTemplate('x.njk').render({}), 'v1')
  env.setTemplateMap({ 'x.njk': 'v2' })
  assert.equal(env.getTemplate('x.njk').render({}), 'v2')
})

test('addGlobal: callable global works after template parse cache is warm', () => {
  const env = new Environment()
  env.configure({ autoescape: false })
  const tmpl = compile('{{ h is callable }}', env)
  assert.equal(tmpl.render({}), 'false')
  env.addGlobal('h', () => 0)
  assert.equal(tmpl.render({}), 'true')
})

test('Template constructor matches compile()', () => {
  const env = new Environment()
  env.configure({ autoescape: false })
  const a = new Template('x{{ n }}', env)
  const b = compile('x{{ n }}', env)
  assert.equal(a.render({ n: 2 }), b.render({ n: 2 }))
})

test('configure + setTemplateMap + render(name, ctx)', () => {
  reset()
  const env = configure()
  env.setTemplateMap({ 'page.njk': 'Title: {{ t }}' })
  assert.equal(render('page.njk', { t: 'ok' }), 'Title: ok')
  reset()
})

test('getTemplate then render', () => {
  const env = new Environment()
  env.setTemplateMap({ 'x.njk': '{{ v }}' })
  const tmpl = env.getTemplate('x.njk')
  assert.equal(tmpl.render({ v: 7 }), '7')
})

test('getTemplate without loader throws', () => {
  const env = new Environment()
  assert.throws(() => env.getTemplate('nope.njk'), /loader/)
})

test('eagerCompile rejects invalid template source', () => {
  assert.throws(
    () => compile('{%', undefined, undefined, true),
    /unclosed|parse|expected/i,
  )
})

test('addFilter: keyword args become trailing __keywords object (Nunjucks-style)', () => {
  const env = new Environment()
  env.addFilter('fmt', (val, prefix, kw) => {
    const k = kw && kw.__keywords ? kw : {}
    return `${prefix ?? ''}${val}${k.suffix ?? ''}`
  })
  assert.equal(env.renderString('{{ "hi" | fmt(">", suffix="!") }}', {}), '&gt;hi!')
  assert.equal(env.renderString('{% filter fmt("[", suffix="]") %}ok{% endfilter %}', {}), '[ok]')
})
