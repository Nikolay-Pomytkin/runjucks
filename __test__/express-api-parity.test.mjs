// Express, callback, Jinja compatibility, and public subpath parity with nunjucks@3.2.4.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import express from 'express'
import nunjucks from 'nunjucks'
import request from 'supertest'
import runjucks from '../api.js'
import { expressEngine, attachExpressView } from '../express.js'
import * as callbacks from '../render-with-callback.js'
import { installJinjaCompat } from '../install-jinja-compat.js'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const require = createRequire(path.join(root, 'index.js'))

function fixture(t, initial = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'runjucks-express-api-'))
  t.after(() => {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
    nunjucks.reset()
  })
  const write = (name, content) => {
    const file = path.join(dir, name)
    fs.mkdirSync(path.dirname(file), { recursive: true })
    fs.writeFileSync(file, content)
  }
  for (const [name, content] of Object.entries(initial)) write(name, content)
  return {
    dir,
    a: path.join(dir, 'a'),
    b: path.join(dir, 'b'),
    c: path.join(dir, 'c'),
    write,
  }
}

function setup(lib, views, f) {
  const app = express()
  app.set('view engine', 'njk')
  app.set('views', views)
  let env
  if (lib === 'nunjucks') {
    env = nunjucks.configure(views || f.a, { express: app, noCache: true })
  } else if (lib === 'runjucks') {
    env = runjucks.configure(views || f.a, { express: app, noCache: true })
  } else if (lib === 'fallback') {
    env = attachExpressView(new runjucks.Environment(), app)
  } else {
    env = expressEngine(app)
  }
  const errors = []
  app.use((err, req, res, next) => {
    errors.push(err)
    res.status(500).send('error middleware')
  })
  // Routes registered after this helper are added before invoking requests.
  // Rebuild the error stack for tests that register routes later.
  const errorLayer = app.router.stack.pop()
  const finish = () => app.router.stack.push(errorLayer)
  return { app, env, errors, finish }
}

function appRender(app, view, ...args) {
  return new Promise((resolve) => {
    try {
      app.render(view, ...args, (err, html) => {
        if (err) resolve({ error: true, message: err.message })
        else resolve({ html })
      })
    } catch (err) {
      resolve({ error: true, thrown: true, message: err.message })
    }
  })
}

async function output(app, view, options = {}) {
  const result = await appRender(app, view, options)
  assert.equal(result.error, undefined, result.message)
  return result.html
}

const modes = ['nunjucks', 'runjucks', 'engine', 'fallback']

test('app.locals, res.locals and render locals follow Nunjucks precedence without adapter mutation', async (t) => {
  const f = fixture(t, {
    'a/p.njk':
      '{{ a }}|{{ b }}|{{ c }}|{{ d }}|{{ zero }}|{{ flag }}|{{ empty }}|{{ nested.x }}',
  })
  const results = {}
  for (const mode of modes) {
    const s = setup(mode, f.a, f)
    Object.assign(s.app.locals, {
      a: 'app',
      b: 'app',
      c: 'app',
      d: 'app',
      zero: 9,
      flag: true,
      empty: 'app',
      nested: { x: 'app' },
    })
    const responseLocals = {
      b: 'res',
      c: 'res',
      d: 'res',
      zero: 0,
    }
    const renderLocals = { c: 'render', flag: false, empty: '', nested: { x: 'render' } }
    s.app.get('/', (req, res) => {
      Object.assign(res.locals, responseLocals)
      res.render('p', renderLocals)
    })
    s.finish()
    const response = await request(s.app).get('/')
    assert.equal(response.status, 200, response.text)
    results[mode] = response.text
    assert.equal(s.app.locals.a, 'app')
    assert.equal(s.app.locals.c, 'app')
    assert.deepEqual(renderLocals.c, 'render')
  }
  assert.equal(results.nunjucks, 'app|res|render|res|0|false||render')
  for (const mode of modes) assert.equal(results[mode], results.nunjucks)
})

test('view adapters leave frozen caller contexts unchanged and honor explicit locals', async (t) => {
  const f = fixture(t, {
    'a/p.njk': '{{ shared }}|{{ lower }}|{{ nested.value }}',
  })
  for (const mode of ['runjucks', 'engine', 'fallback']) {
    const s = setup(mode, f.a, f)
    const nested = Object.freeze({ value: 'nested' })
    const lower = Object.freeze({ shared: 'lower', lower: 'lower' })
    const options = Object.freeze({ shared: 'render', nested, _locals: lower })

    if (mode === 'engine') {
      const engine = s.app.engines['.njk']
      const html = await new Promise((resolve, reject) => {
        engine(path.join(f.a, 'p.njk'), options, (err, value) =>
          err ? reject(err) : resolve(value),
        )
      })
      assert.equal(html, 'render|lower|nested')
    } else {
      const View = s.app.get('view')
      const view = new View('p', { defaultEngine: 'njk' })
      const html = await new Promise((resolve, reject) => {
        view.render(options, (err, value) => (err ? reject(err) : resolve(value)))
      })
      assert.equal(html, 'render|lower|nested')
    }
    assert.equal(options._locals, lower)
    assert.deepEqual(Object.keys(options), ['shared', 'nested', '_locals'])
  }
})

test('circular, shared and BigInt locals preserve the remaining view data', async (t) => {
  const template =
    '{{ title }}|{{ user.name }}|{{ shared.one.v }}|{{ shared.two.v }}|{{ data.d }}|{{ small }}|{{ big }}'
  const f = fixture(t, { 'a/p.njk': template })
  const user = { name: 'Ada' }
  user.self = user
  const common = { v: 'same' }
  const context = {
    title: 'Title',
    user,
    shared: { one: common, two: common },
    data: { d: 'plain' },
    small: 12n,
    big: 12345678901234567890n,
    helper() {},
  }
  const expected = 'Title|Ada|same|same|plain|12|12345678901234567890'
  for (const mode of modes) {
    const s = setup(mode, f.a, f)
    assert.equal(await output(s.app, 'p', context), expected, mode)
  }
  assert.equal(user.self, user)

  const nj = setup('nunjucks', f.a, f)
  const s = setup('engine', f.a, f)
  // Use a nested getter because Express itself spreads top-level properties.
  const nestedThrowing = {
    title: 'x',
    user: {
      get name() {
        throw new Error('locals getter failed')
      },
    },
  }
  const actual = await appRender(s.app, 'p', nestedThrowing)
  assert.equal(actual.error, true)
  assert.match(actual.message, /locals getter failed/)
  const expectedFailure = await appRender(nj.app, 'p', nestedThrowing)
  assert.equal(expectedFailure.error, true)
})

test('special property names in view locals do not pollute object prototypes', async (t) => {
  const f = fixture(t, { 'a/p.njk': '{{ title }}|{{ user.name }}' })
  for (const mode of ['runjucks', 'engine']) {
    const s = setup(mode, f.a, f)
    const safe = JSON.parse('{"__proto__":{"runjucksPolluted":true},"title":"ok","user":{"name":"n"}}')
    assert.equal(await output(s.app, 'p', safe), 'ok|n')
    const circular = { ...safe, nested: {} }
    circular.nested.self = circular.nested
    assert.equal(await output(s.app, 'p', circular), 'ok|n')
    assert.equal({}.runjucksPolluted, undefined)
  }
})

test('single and multiple view roots resolve in the same order as Nunjucks', async (t) => {
  const f = fixture(t, {
    'a/shared.njk': 'a',
    'b/shared.njk': 'b',
    'b/only-b.njk': 'only-b',
    'c/only-c.njk': 'only-c',
    'b/sub/page.njk': 'sub:{% include "part.njk" %}',
    'a/part.njk': 'part-a',
  })
  // Use a root-level include so every integration resolves the same partial.
  for (const mode of modes) {
    for (const views of [f.a, [f.a], [f.a, f.b, f.c], [f.b, f.a]]) {
      const s = setup(mode, views, f)
      const first = Array.isArray(views) ? views[0] : views
      assert.equal(await output(s.app, 'shared'), path.basename(first), mode)
      const b = await appRender(s.app, 'only-b', {})
      if (Array.isArray(views) && views.includes(f.b)) assert.equal(b.html, 'only-b', mode)
      else assert.equal(b.error, true, mode)
    }
  }
})

test('implicit Express loaders follow dynamic changes to the views setting', async (t) => {
  const f = fixture(t, {
    'a/p.njk': 'initial',
    'a/part.njk': 'pa',
    'b/p.njk': 'b:{% include "part.njk" %}',
    'b/part.njk': 'pb',
    'c/only-c.njk': 'c',
  })
  f.write('a/p.njk', 'a:{% include "part.njk" %}')
  for (const mode of ['engine', 'fallback']) {
    const s = setup(mode, f.a, f)
    assert.equal(await output(s.app, 'p'), 'a:pa')

    s.app.set('views', f.b)
    assert.equal(await output(s.app, 'p'), 'b:pb')

    const roots = [f.b, f.c]
    s.app.set('views', roots)
    assert.equal(await output(s.app, 'only-c'), 'c')

    roots.splice(0, roots.length, f.a, f.c)
    assert.equal(await output(s.app, 'p'), 'a:pa')

    s.app.set('views', f.c)
    const missing = await appRender(s.app, 'p', {})
    assert.equal(missing.error, true)

    s.app.set('views', f.a)
    assert.equal(await output(s.app, 'p'), 'a:pa')
  }

  // Compare the rendered result after reconfiguration with a Nunjucks environment
  // configured for the corresponding directory.
  const s = setup('engine', f.a, f)
  s.app.set('views', [f.b, f.c])
  const nj = setup('nunjucks', [f.b, f.c], f)
  assert.equal(await output(s.app, 'p'), await output(nj.app, 'p'))
})

test('view lists tolerate relative roots and previously cached Express views', async (t) => {
  const f = fixture(t, {
    'a/p.njk': 'a',
    'b/p.njk': 'b',
  })
  const s = setup('engine', path.relative(process.cwd(), f.a), f)
  s.app.enable('view cache')
  assert.equal(await output(s.app, 'p'), 'a')
  s.app.set('views', [path.relative(process.cwd(), f.b)])
  // Express still resolves the cached view to the previous filename.
  assert.equal(await output(s.app, 'p'), 'b')
  s.app.disable('view cache')
  assert.equal(await output(s.app, 'p'), 'b')
})

test('explicit roots and user-replaced loaders remain independent of app views', async (t) => {
  const f = fixture(t, {
    'a/p.njk': 'a',
    'b/p.njk': 'b',
  })

  for (const mode of ['nunjucks', 'runjucks']) {
    const s = setup(mode, f.a, f)
    s.app.set('views', f.b)
    assert.equal(await output(s.app, 'p'), 'a')
  }

  const app = express()
  app.set('views', f.a)
  app.set('view engine', 'njk')
  expressEngine(app, { views: f.b })
  assert.equal(await output(app, 'p'), 'b')
  app.set('views', f.b)
  assert.equal(await output(app, 'p'), 'b')

  for (const mode of ['engine', 'fallback']) {
    const s = setup(mode, f.a, f)
    s.env.setTemplateMap({ 'p.njk': 'custom' })
    s.app.set('views', f.b)
    assert.equal(await output(s.app, 'p'), 'custom')

    // Reattaching preserves a loader explicitly installed by the caller.
    if (mode === 'fallback') {
      s.env.express(s.app)
      s.app.set('views', f.a)
      assert.equal(await output(s.app, 'p'), 'custom')
    }
  }
})

test('dynamic view handling continues to reject paths outside allowed roots', async (t) => {
  const f = fixture(t, {
    'a/p.njk': 'a',
    'b/p.njk': 'b',
    'outside.njk': 'outside',
  })
  for (const mode of modes) {
    const s = setup(mode, mode === 'engine' || mode === 'fallback' ? f.b : f.a, f)
    if (mode === 'engine' || mode === 'fallback') s.app.set('views', f.a)
    const result = await appRender(s.app, path.join(f.dir, 'outside.njk'), {})
    assert.equal(result.error, true, mode)
    const traversal = await appRender(s.app, '../outside.njk', {})
    assert.equal(traversal.error, true, mode)
  }
})

test('view cache toggles invalidate caches and read current templates', async (t) => {
  const f = fixture(t, {
    'a/p.njk': '1:{% include "child.njk" %}',
    'a/child.njk': 'child1',
  })
  for (const mode of modes) {
    f.write('a/p.njk', '1:{% include "child.njk" %}')
    f.write('a/child.njk', 'child1')
    const s = setup(mode, f.a, f)
    let invalidations = 0
    if (mode === 'engine') {
      const original = s.env.invalidateCache.bind(s.env)
      s.env.invalidateCache = () => {
        invalidations++
        return original()
      }
    }

    s.app.enable('view cache')
    assert.equal(await output(s.app, 'p'), '1:child1')
    f.write('a/p.njk', '2:{% include "child.njk" %}')
    f.write('a/child.njk', 'child2')

    s.app.disable('view cache')
    assert.equal(await output(s.app, 'p'), '2:child2', mode)

    s.app.enable('view cache')
    const before = invalidations
    assert.equal(await output(s.app, 'p'), '2:child2', mode)
    if (mode === 'engine') {
      assert.equal(invalidations, before)
      assert.equal(await output(s.app, 'p', { cache: false }), '2:child2')
      assert.equal(invalidations, before + 1)
    }

    f.write('a/child.njk', 'child3')
    s.app.disable('view cache')
    assert.equal(await output(s.app, 'p'), '2:child3', mode)
    if (mode === 'engine') assert.equal(invalidations, before + 2)
  }

  const app = express()
  app.set('views', f.a)
  app.set('view engine', 'njk')
  app.disable('view cache')
  const env = expressEngine(app, { invalidateOnViewCacheOff: false })
  let count = 0
  env.invalidateCache = () => { count++ }
  await output(app, 'p', { cache: false })
  assert.equal(count, 0)
})

test('res.render callback overloads and error middleware match Nunjucks', async (t) => {
  const f = fixture(t, {
    'a/p.njk': '{{ title }}',
    'a/bad.njk': '{% if %}',
  })
  const observed = {}
  for (const mode of modes) {
    const s = setup(mode, f.a, f)
    s.app.locals.title = 'global'
    const route = (name, fn) => s.app.get('/' + name, fn)
    route('plain', (req, res) => res.render('p'))
    route('two', (req, res) =>
      res.render('p', (err, html) => (err ? res.status(500).send(err.message) : res.json({ html }))),
    )
    route('three', (req, res) =>
      res.render('p', { title: 'local' }, (err, html) =>
        err ? res.status(500).send(err.message) : res.json({ html }),
      ),
    )
    for (const view of ['missing', 'bad']) {
      route(view, (req, res) => res.render(view))
      route(view + '-two', (req, res) =>
        res.render(view, (err, html) => res.status(422).json({ error: Boolean(err), html: html ?? null })),
      )
      route(view + '-three', (req, res) =>
        res.render(view, {}, (err, html) =>
          res.status(422).json({ error: Boolean(err), html: html ?? null }),
        ),
      )
    }
    s.finish()

    const out = {}
    for (const name of [
      'plain',
      'two',
      'three',
      'missing',
      'bad',
      'missing-two',
      'bad-two',
      'missing-three',
      'bad-three',
    ]) {
      const res = await request(s.app).get('/' + name)
      out[name] = {
        status: res.status,
        body: res.headers['content-type']?.includes('application/json') ? res.body : res.text,
      }
    }
    observed[mode] = out
    assert.equal(s.errors.length, 2, mode)
    for (const err of s.errors) assert.ok(err instanceof Error)
  }
  assert.deepEqual(observed.nunjucks.two, { status: 200, body: { html: 'global' } })
  assert.deepEqual(observed.nunjucks.three, { status: 200, body: { html: 'local' } })
  for (const mode of modes) assert.deepEqual(observed[mode], observed.nunjucks, mode)
})

test('Express adapter invokes a throwing success callback only once', async (t) => {
  const f = fixture(t, { 'a/p.njk': 'ok' })
  for (const mode of ['runjucks', 'engine']) {
    const s = setup(mode, f.a, f)
    let calls = 0
    const callback = () => {
      calls++
      throw new Error('consumer callback failed')
    }
    assert.throws(() => {
      if (mode === 'engine') {
        s.app.engines['.njk'](path.join(f.a, 'p.njk'), {}, callback)
      } else {
        const View = s.app.get('view')
        new View('p', { defaultEngine: 'njk' }).render({}, callback)
      }
    }, /consumer callback failed/)
    assert.equal(calls, 1)
  }

  const app = express()
  app.set('views', f.a)
  assert.ok(expressEngine(app, null) instanceof runjucks.Environment)
  const env = expressEngine(app, { ext: ['.html', 'txt'], views: f.a })
  assert.equal(typeof app.engines['.html'], 'function')
  assert.equal(typeof app.engines['.txt'], 'function')
  assert.equal(env.renderTemplate('p.njk', {}), 'ok')
})

function collect(start) {
  return new Promise((resolve, reject) => {
    const calls = []
    let synchronous = true
    try {
      start((err, html) => {
        calls.push({
          synchronous,
          error: err ? { isError: err instanceof Error, message: err.message } : null,
          html: html ?? null,
        })
      })
    } catch (err) {
      reject(err)
      return
    }
    synchronous = false
    setImmediate(() => resolve(calls))
  })
}

const comparable = (calls) =>
  calls.map(({ error, html }) => ({ error: error ? error.isError : null, html }))

test('callback wrappers match Nunjucks for named and inline templates with optional contexts', async (t) => {
  const source = '{{ name | default("none") }}'
  const f = fixture(t, {
    'a/p.njk': source,
    'a/bad.njk': '{% if %}',
    'a/runtime.njk': '{{ fail() }}',
  })
  const nj = nunjucks.configure(f.a, { noCache: true })
  const rj = runjucks.configure(f.a, { noCache: true })
  const fail = () => {
    const err = new Error('runtime failure')
    throw err
  }
  nj.addGlobal('fail', fail)
  rj.addGlobal('fail', fail)

  const cases = [
    ['named', 'p.njk', { name: '<Ada>' }],
    ['named without context', 'p.njk'],
    ['named null context', 'p.njk', null],
    ['named undefined context', 'p.njk', undefined, true],
    ['inline', source, { name: 'inline' }],
    ['inline without context', source],
    ['inline null context', source, null],
    ['missing', 'missing.njk', {}],
    ['named syntax error', 'bad.njk', {}],
    ['inline syntax error', '{% if %}', {}],
    ['named runtime error', 'runtime.njk', {}],
    ['inline runtime error', '{{ fail() }}', {}],
  ]

  for (const [label, src, ctx, explicitUndefined] of cases) {
    const inline = label.startsWith('inline')
    const omitted = argumentsLengthOmitted(label)
    const invalidContext = explicitUndefined ? undefined : ctx

    const expected = await collect((cb) => {
      const args = omitted ? [src, cb] : [src, invalidContext, cb]
      return inline ? nj.renderString(...args) : nj.render(...args)
    })

    for (const async of [false, true]) {
      const fn = inline
        ? async
          ? callbacks.renderStringWithCallbackAsync
          : callbacks.renderStringWithCallback
        : async
          ? callbacks.renderWithCallbackAsync
          : callbacks.renderWithCallback
      const actual = await collect((cb) =>
        omitted ? fn(rj, src, cb) : fn(rj, src, invalidContext, cb),
      )
      assert.equal(actual.length, 1, label)
      assert.equal(expected.length, 1, label)
      assert.deepEqual(comparable(actual), comparable(expected), label + ' async=' + async)
      assert.equal(expected[0].asynchronous, undefined)
      assert.equal(expected[0].synchronous, false, label)
      assert.equal(actual[0].synchronous, !async, label)
    }
  }

  assert.deepEqual(
    comparable(await collect((cb) => callbacks.renderWithCallback(runjucks, 'p.njk', cb))),
    [{ error: null, html: 'none' }],
  )
  assert.deepEqual(
    comparable(
      await collect((cb) => callbacks.renderStringWithCallback(runjucks, '{{ x }}', { x: 4 }, cb)),
    ),
    [{ error: null, html: '4' }],
  )
})

function argumentsLengthOmitted(label) {
  return label.endsWith('without context')
}

test('callback wrappers deliver asynchronous template results and conversion errors', async () => {
  const env = new runjucks.Environment()
  env.addAsyncGlobal('later', () => 3)
  env.setTemplateMap({ p: '{{ later(2) }}' })

  for (const [fn, source] of [
    [callbacks.renderWithCallbackAsync, 'p'],
    [callbacks.renderStringWithCallbackAsync, '{{ later(2) }}'],
  ]) {
    const result = await collect((cb) => fn(env, source, cb))
    assert.deepEqual(comparable(result), [{ error: null, html: '3' }])
    assert.equal(result[0].synchronous, false)
  }

  const circular = {}
  circular.self = circular
  for (const [key, fn] of Object.entries(callbacks)) {
    if (typeof fn !== 'function') continue
    const source =
      key === 'renderStringWithCallback' || key === 'renderStringWithCallbackAsync'
        ? '{{ x }}'
        : 'p'
    const result = await collect((cb) => fn(env, source, circular, cb))
    assert.equal(result.length, 1, key)
    assert.equal(result[0].error.isError, true, key)
    assert.match(result[0].error.message, /circular/i)
  }

  const boom = new Error('synchronous async failure')
  const fake = {
    renderTemplateAsync() {
      throw boom
    },
  }
  const result = await collect((cb) => callbacks.renderWithCallbackAsync(fake, 'p', cb))
  assert.equal(result.length, 1)
  assert.equal(result[0].synchronous, false)
  assert.equal(result[0].error.message, boom.message)

  for (const fn of [
    callbacks.renderWithCallback,
    callbacks.renderWithCallbackAsync,
    callbacks.renderStringWithCallback,
    callbacks.renderStringWithCallbackAsync,
  ]) {
    assert.throws(() => fn(env, 'p', {}, null), /cb must be a function/)
    assert.throws(() => fn(env, 'p'), /cb must be a function/)
  }
})

test('callback exceptions on success are propagated once', async () => {
  const env = new runjucks.Environment()
  env.setTemplateMap({ p: 'ok' })

  const failure = new Error('async callback failure')
  await new Promise((resolve, reject) => {
    let calls = 0
    const fake = { renderTemplateAsync: async () => { throw failure } }
    callbacks.renderWithCallbackAsync(fake, 'p', {}, (err) => {
      calls++
      setImmediate(() => {
        try {
          assert.equal(err, failure)
          assert.equal(calls, 1)
          resolve()
        } catch (e) {
          reject(e)
        }
      })
    })
  })

  for (const fn of [callbacks.renderWithCallback, callbacks.renderStringWithCallback]) {
    let calls = 0
    assert.throws(() => fn(env, fn === callbacks.renderWithCallback ? 'p' : 'ok', {}, () => {
      calls++
      throw failure
    }), (err) => err === failure)
    assert.equal(calls, 1)
  }

  const context = Object.freeze({ x: 1 })
  const result = await collect((cb) =>
    callbacks.renderStringWithCallback(env, '{{ x }}', context, cb),
  )
  assert.deepEqual(comparable(result), [{ error: null, html: '1' }])
})

test('Jinja compatibility enables the same constants and slices as Nunjucks and supports uninstall', async (t) => {
  const f = fixture(t)
  const nj = nunjucks.configure(f.dir)
  const rj = runjucks.configure(f.dir)
  const templates = [
    '{{ True }}|{{ False }}|{% if None is none %}none{% endif %}',
    '{% if True %}yes{% endif %}|{% if False %}bad{% else %}no{% endif %}',
    '{{ items[1:] | join(",") }}|{{ items[:2] | join(",") }}|{{ items[::-1] | join(",") }}',
    '{% for x in [False, True] %}{{ x }};{% endfor %}',
    '{{ obj.True }}',
  ]
  const contexts = [{}, { True: 'context', False: null }, { True: undefined }]
  const uninstallNj = nunjucks.installJinjaCompat()
  const uninstallRj = installJinjaCompat()
  let second = () => {}
  try {
    for (const template of templates) {
      for (const context of contexts) {
        const ctx = { ...context, items: [1, 2, 3], obj: { True: 'property' } }
        const snapshot = { ...ctx }
        assert.equal(rj.renderString(template, ctx), nj.renderString(template, ctx), template)
        assert.deepEqual(ctx, snapshot)
      }
    }

    rj.setTemplateMap({ p: '{{ True }}|{{ False }}' })
    assert.equal(rj.renderTemplate('p', {}), 'true|false')
    assert.equal(await rj.renderTemplateAsync('p', {}), 'true|false')
    assert.equal(await rj.renderStringAsync('{{ True }}', {}), 'true')
    assert.equal(rj.getTemplate('p').render({}), 'true|false')
    assert.equal(runjucks.compile('{{ True }}').render({}), 'true')
    assert.equal(runjucks.render('p', {}), 'true|false')
    assert.equal(runjucks.renderString('{{ False }}', {}), 'false')
    assert.equal(rj.renderStringFromJson('{{ True }}', '{}'), 'true')
    assert.equal(rj.renderStringFromJson('{{ True }}', '{"True":"json"}'), 'json')
    assert.equal(rj.renderStringFromJsonBuffer('{{ False }}', Buffer.from('{}')), 'false')

    const custom = new runjucks.Environment()
    custom.addGlobal('True', 'global')
    assert.equal(custom.renderString('{{ True }}|{{ False }}', {}), 'global|false')
    custom.addGlobal('False', 'another')
    assert.equal(custom.renderString('{{ False }}', {}), 'another')
    assert.equal(custom.renderString('{{ True }}', { True: 'local' }), 'local')

    const app = express()
    f.write('p.njk', '{{ True }}')
    rj.express(app)
    app.set('view engine', 'njk')
    app.set('views', f.dir)
    rj.setLoaderRoot(f.dir)
    assert.equal(await output(app, 'p'), 'true')

    second = installJinjaCompat()
    uninstallRj()
    uninstallRj()
    assert.equal(rj.renderString('{{ True }}', {}), 'true')
    second()
    assert.equal(rj.renderString('{{ True }}', {}), '')
    assert.equal(custom.renderString('{{ True }}', {}), 'global')
  } finally {
    uninstallRj()
    second()
    uninstallNj()
  }
  assert.equal(nj.renderString('{{ True }}', {}), '')
})

test('all public subpaths load through CommonJS and ESM and publish matching declarations', async () => {
  const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'))
  assert.ok(pkg.name)
  for (const [subpath, entry] of Object.entries(pkg.exports)) {
    if (subpath === './package.json') continue
    assert.equal(typeof entry, 'object', subpath)
    assert.equal(Object.keys(entry)[0], 'types', subpath + ': types must precede default')
    assert.ok(fs.existsSync(path.join(root, entry.types)), entry.types)
    assert.ok(fs.existsSync(path.join(root, entry.default)), entry.default)
    assert.ok(pkg.files.includes(entry.types.slice(2)), entry.types + ' is published')
    assert.ok(pkg.files.includes(entry.default.slice(2)), entry.default + ' is published')

    const cjs = require(path.join(root, entry.default))
    const esm = await import(
      new URL('../' + entry.default.slice(2), import.meta.url).href
    )
    if (subpath === '.') continue
    const declaration = fs.readFileSync(path.join(root, entry.types), 'utf8')
    for (const key of Object.keys(cjs)) {
      assert.equal(typeof esm[key], typeof cjs[key], subpath + ' ESM ' + key)
      assert.match(
        declaration,
        new RegExp('export (?:declare )?function ' + key + '\\b'),
        subpath + ' declaration ' + key,
      )
    }
  }
  assert.equal(require.resolve('@zneep/runjucks/package.json'), path.join(root, 'package.json'))
})

test('Jinja compatibility preserves globals for existing templates and previously configured defaults', (t) => {
  const f = fixture(t, { 'p.njk': '{{ True }}|{{ False }}|{{ None }}' })
  const rj = runjucks.configure(f.dir)
  rj.addGlobal('True', 'custom-true')
  rj.addGlobal('False', 'custom-false')

  const nj = nunjucks.configure(f.dir)
  nj.addGlobal('True', 'custom-true')
  nj.addGlobal('False', 'custom-false')

  const source = '{{ True }}|{{ False }}|{{ None }}'
  const existing = rj.getTemplate('p.njk')
  const constructedBefore = new runjucks.Template(source, rj)

  const custom = new runjucks.Environment()
  custom.addGlobal('True', 'custom-true')
  custom.configure({
    tags: {
      variableStart: '[[',
      variableEnd: ']]',
      blockStart: '[%',
      blockEnd: '%]',
    },
  })

  const uninstallRj = installJinjaCompat()
  const uninstallNj = nunjucks.installJinjaCompat()
  try {
    const expected = nunjucks.render('p.njk', {})
    assert.equal(expected, 'custom-true|custom-false|')
    assert.equal(runjucks.render('p.njk', {}), expected)
    assert.equal(new runjucks.Template(source, rj).render({}), expected)
    assert.equal(existing.render({}), expected)
    assert.equal(constructedBefore.render({}), expected)
    assert.equal(runjucks.compile(source, rj).render({ True: 'context' }), 'context|custom-false|')
    assert.equal(custom.renderString('[[ True ]]|[[ False ]]', {}), 'custom-true|false')

    runjucks.reset()
    const fresh = runjucks.configure(f.dir)
    assert.equal(runjucks.render('p.njk', {}), 'true|false|')
    fresh.addGlobal('None', 'later')
    assert.equal(runjucks.render('p.njk', {}), 'true|false|later')
  } finally {
    uninstallRj()
    uninstallNj()
  }
})

test('Jinja compatibility ignores custom toJSON on render contexts, like Nunjucks', async () => {
  const env = new runjucks.Environment()
  const uninstall = installJinjaCompat()
  try {
    let calls = 0
    const context = {
      x: 1,
      toJSON() {
        calls++
        this.x++
        return this
      },
    }
    assert.equal(env.renderString('{{ x }}|{{ True }}', context), '1|true')
    assert.equal(await env.renderStringAsync('{{ x }}|{{ True }}', context), '1|true')
    assert.equal(calls, 0)

    let nestedCalls = 0
    const returningHook = {
      toJSON() {
        nestedCalls++
        return { x: 5, toJSON: () => ({ x: 9 }) }
      },
    }
    assert.equal(env.renderString('{{ x }}|{{ False }}', returningHook), '|false')
    assert.equal(await env.renderStringAsync('{{ x }}|{{ False }}', returningHook), '|false')
    assert.equal(nestedCalls, 0)
  } finally {
    uninstall()
  }
})

test('Jinja compatibility affects functions imported before installation', async (t) => {
  const f = fixture(t, { 'p.njk': '{{ True }}|{{ False }}|{{ None }}' })
  const imported = await import('../api.js')
  const { render, renderString } = runjucks
  runjucks.configure(f.dir)

  const uninstall = installJinjaCompat()
  try {
    assert.equal(imported.renderString('{{ True }}|{{ False }}', {}), 'true|false')
    assert.equal(renderString('{{ True }}', {}), 'true')
    assert.equal(render('p.njk', {}), 'true|false|')
    const env = new runjucks.Environment()
    assert.equal(env.renderString('{{ True }}|{{ None is none }}|{{ False }}', { True: undefined }), 'true|true|false')
    env.configure({ throwOnUndefined: true })
    // Nunjucks `throwOnUndefined` rejects outputting `None` (null).
    await assert.rejects(env.renderStringAsync('{{ True }}|{{ False }}|{{ None }}', {}), /attempted to output null or undefined value/)
    assert.equal(await env.renderStringAsync('{{ True }}|{{ False }}', {}), 'true|false')
  } finally {
    uninstall()
  }
  assert.equal(imported.renderString('{{ True }}', {}), '')
})

test('cached Express views retain their original names when switching to overlapping roots', async (t) => {
  const f = fixture(t, {
    'sub/p.njk': 'nested',
    'p.njk': 'parent',
    'sub/other.njk': 'nested-other',
  })
  const app = express()
  app.set('view engine', 'njk')
  app.set('views', path.join(f.dir, 'sub'))
  expressEngine(app)
  app.enable('view cache')

  assert.equal(await output(app, 'p'), 'nested')
  app.set('views', f.dir)
  assert.equal(await output(app, 'p'), 'parent')
  assert.equal(await output(app, 'sub/other'), 'nested-other')
  app.disable('view cache')
  assert.equal(await output(app, 'p'), 'parent')
})

test('Jinja compatibility installations are independent across worker threads', async () => {
  const { Worker } = await import('node:worker_threads')
  const env = new runjucks.Environment()
  const uninstall = installJinjaCompat()
  try {
    await new Promise((resolve, reject) => {
      const worker = new Worker(
        "const {workerData}=require('node:worker_threads'); require(workerData).installJinjaCompat()();",
        {
          eval: true,
          workerData: path.join(root, 'install-jinja-compat.js'),
        },
      )
      worker.on('error', reject)
      worker.on('exit', (code) => code === 0 ? resolve() : reject(new Error('worker exit ' + code)))
    })
    assert.equal(env.renderString('{{ True }}', {}), 'true')
  } finally {
    uninstall()
  }
  assert.equal(env.renderString('{{ True }}', {}), '')
})

test('Jinja compatibility constants are recognized by defined tests', async () => {
  const source =
    '{{ True is defined }}|{{ False is defined }}|{{ None is defined }}|' +
    '{{ True is not defined }}|{{ False is undefined }}|{{ missing is defined }}'
  const env = new runjucks.Environment()
  const reference = new nunjucks.Environment(null, { autoescape: true })
  const before = 'false|false|false|true|true|false'
  assert.equal(env.renderString(source, {}), before)

  const uninstall = installJinjaCompat()
  const restore = nunjucks.installJinjaCompat()
  try {
    for (const context of [{}, { True: null, False: false, None: 0 }, { True: undefined }]) {
      const expected = reference.renderString(source, context)
      assert.equal(env.renderString(source, context), expected)
      assert.equal(await env.renderStringAsync(source, context), expected)
    }
    const conditional = '{% if None is defined %}yes{% else %}no{% endif %}'
    assert.equal(env.renderString(conditional, {}), reference.renderString(conditional, {}))
    env.configure({ throwOnUndefined: true })
    assert.equal(env.renderString(conditional, { True: 1 }), 'yes')
    assert.equal(await env.renderStringAsync(conditional, {}), 'yes')
  } finally {
    uninstall()
    if (typeof restore === 'function') restore()
  }
  assert.equal(env.renderString('{{ True is defined }}|{{ None is defined }}', {}), 'false|false')
  assert.equal(
    await env.renderStringAsync('{{ True is defined }}|{{ None is defined }}', {}),
    'false|false',
  )
})

test('Express context conversion invokes getters and toJSON once with cycles or BigInts', async (t) => {
  const f = fixture(t, {
    'a/p.njk': '{{ user.revision }}|{{ user.value }}|{{ data }}|{{ count }}|{{ items | join(",") }}',
  })
  for (const kind of ['plain', 'bigint', 'cycle']) {
    let hooks = 0
    let getters = 0
    const context = {
      user: {
        get value() {
          getters++
          return 'read'
        },
        revision: 0,
      },
      data: new Date('2026-01-02T03:04:05.000Z'),
      count: kind === 'bigint' ? 3n : 3,
      items: [1, undefined, () => {}, 4n],
      omitted: () => {},
    }
    const user = context.user
    context.user = {
      toJSON() {
        hooks++
        return { revision: hooks, value: user.value }
      },
    }
    if (kind === 'cycle') context.user.toJSON = () => {
      hooks++
      const result = { revision: hooks, value: user.value }
      result.self = result
      return result
    }
    const s = setup('engine', f.a, f)
    assert.equal(
      await output(s.app, 'p', context),
      '1|read|2026-01-02T03:04:05.000Z|3|1,,,4',
      kind,
    )
    assert.equal(hooks, 1, kind)
    assert.equal(getters, 1, kind)
  }

  let calls = 0
  const s = setup('engine', f.a, f)
  const result = await appRender(s.app, 'p', {
    user: {
      toJSON() {
        calls++
        throw new Error('serialization failed')
      },
    },
  })
  assert.equal(result.error, true)
  assert.match(result.message, /serialization failed/)
  assert.equal(calls, 1)
})
