import assert from 'node:assert/strict'
import test from 'node:test'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')
const rj = require('../api.js')

const callback = (fn) => new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error('callback timed out')), 5000)
  const done = (err, value) => {
    clearTimeout(timer)
    if (err) reject(err)
    else resolve(value)
  }
  try { fn(done) } catch (err) { done(err) }
})

async function renderAll(template, make) {
  const results = []
  const direct = new rj.Environment(null, { autoescape: false })
  results.push(['sync', () => Promise.resolve().then(() => direct.renderString(template, make()))])
  results.push(['async', () => direct.renderStringAsync(template, make())])
  for (const mode of ['async loader', 'async filter']) {
    const env = mode === 'async loader'
      ? new rj.Environment({
          async: true,
          getSource(name, cb) { setTimeout(() => cb(null, { src: template, path: name }), 1) },
        }, { autoescape: false })
      : new rj.Environment(null, { autoescape: false })
    if (mode === 'async filter') {
      env.addFilter('unusedAsyncFilter', (value, cb) => setTimeout(() => cb(null, value), 1), true)
    }
    results.push([mode, () => callback((cb) => mode === 'async loader'
      ? env.render('main', make(), cb)
      : env.renderString(template, make(), cb))])
  }
  const out = []
  for (const [mode, run] of results) {
    try {
      out.push({ mode, ok: true, value: await run() })
    } catch (err) {
      out.push({ mode, ok: false, error: String(err && err.message) })
    }
  }
  return out
}

async function compare(cases) {
  const reference = new nunjucks.Environment(null, { autoescape: false })
  for (const [template, make] of cases) {
    let expected
    let failed = false
    try {
      expected = reference.renderString(template, make())
    } catch {
      failed = true
    }
    for (const actual of await renderAll(template, make)) {
      if (failed) {
        assert.equal(actual.ok, false, actual.mode + ': ' + template + ' should fail')
      } else {
        assert.equal(actual.ok, true, actual.mode + ': ' + template + ': ' + actual.error)
        assert.equal(actual.value, expected, actual.mode + ': ' + template)
      }
    }
  }
}

test('worker contexts preserve symbols in objects, arrays, and serialization', async () => {
  await compare([
    ['ok', () => ({ unused: Symbol('s') })],
    ['{{ x | dump }}|{{ y | dump }}|[{{ z | dump }}]', () => ({
      x: { a: Symbol('a'), b: 1 }, y: [Symbol('b'), 2], z: Symbol('c'),
    })],
  ])
})

test('worker contexts preserve boxed String, Number, and Boolean values', async () => {
  class MyString extends String {}
  await compare([
    ['{{ x }}|{{ x + 1 }}|{{ x | dump }}|{{ x.label }}', () => ({ x: Object.assign(new Number(5), { label: 'n' }) })],
    ['{{ x }}|{{ x | length }}|{{ x | upper }}|{{ x | dump }}|{{ x.label }}', () => ({ x: Object.assign(new String('ab'), { label: 's' }) })],
    ['{{ x | dump }}|{{ y | dump }}|{% if y %}yes{% else %}no{% endif %}', () => ({ x: new Boolean(true), y: new Boolean(false) })],
    ['{{ x | dump }}', () => ({ x: [new Number(NaN), new String(''), new Boolean(false)] })],
    ['{{ x }}|{{ x | dump }}', () => ({ x: new MyString('sub') })],
  ])
})

test('worker contexts call custom serialization hooks only when dumping', async () => {
  await compare([
    ['{{ x.a }}|{{ x | dump }}', () => ({ x: { a: 1, toJSON(key) { return { b: key } } } })],
    ['{{ x | dump }}', () => ({ x: [Object.defineProperty({ a: 1 }, 'toJSON', {
      value(key) { return { key, nested: { toJSON(k) { return k } } } },
    })] })],
    ['{{ x | dump }}', () => ({ x: Object.assign(Object.create({ toJSON(key) { return 'inherited:' + key } }), { a: 1 }) })],
    ['{{ x | dump }}|{{ x | length }}', () => ({ x: Object.assign([1, 2], { toJSON(key) { return [key] } }) })],
    ['[{{ x | dump }}]|{{ y | dump }}', () => ({ x: { toJSON() { return undefined } }, y: { toJSON() { return undefined }, a: 1 } })],
    ['{{ x | dump }}', () => ({ x: { toJSON() { return { toJSON() { return 9 } } } } })],
    ['{{ x | dump }}', () => ({ x: { a: 1, toJSON() { return this } } })],
    ['{{ x | dump }}', () => ({ x: { toJSON() { return new Date(0) } } })],
    ['{{ x | dump }}', () => ({ x: { toJSON() { return new Number(4) } } })],
    ['{{ x | dump }}', () => ({ x: { toJSON() { return NaN } } })],
    ['[{{ x | dump }}]', () => ({ x: { toJSON() { return Symbol('z') } } })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Date(0), { toJSON: null, a: 1 }) })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Number(3), { toJSON() { return 'number' } }) })],
    ['{{ x | dump }}', () => ({ x: { get ignored() { throw new Error('must not run') }, toJSON() { return 7 } } })],
    ['{{ x.ignored }}', () => ({ x: { get ignored() { return 4 }, toJSON() { throw new Error('unused hook') } } })],
    ['{{ x.a }}', () => ({ x: { a: 1, toJSON() { throw new Error('unused hook') } } })],
    ['{{ x | dump }}', () => ({ x: { toJSON() { throw new Error('hook failed') } } })],
    ['{{ x.a }}', () => ({ x: { a: 1, get toJSON() { throw new Error('bad accessor') } } })],
    ['{{ x | dump }}', () => ({ x: { a: 1, get toJSON() { throw new Error('bad accessor') } } })],
  ])

  const reference = new nunjucks.Environment(null, { autoescape: false })
  const actual = new rj.Environment(null, { autoescape: false })
  actual.addFilter('unusedAsyncFilter', (value, cb) => cb(null, value), true)
  const runCounts = async (render) => {
    let calls = 0
    const x = { toJSON(key) { calls++; return key } }
    const output = await render('{{ x | dump }}|{{ x | dump }}', { x })
    return { calls, output }
  }
  assert.deepEqual(
    await runCounts((t, c) => callback((cb) => actual.renderString(t, c, cb))),
    await runCounts((t, c) => reference.renderString(t, c)),
  )
})

test('nested serialization hooks receive public property names', async () => {
  const make = () => ({
    x: {
      __runjucks_user: { toJSON(key) { return key } },
      '__runjucks_u:nested': [{ toJSON(key) { return key } }, { __runjucks_safe: { toJSON(key) { return key } } }],
      __rj_worker_encoded: { kind: 'symbol', description: 'plain' },
      __rj_worker_safe: 'plain',
    },
  })
  await compare([
    ['{{ x | dump }}', make],
    ['{{ x | dump(2) }}', make],
    ['{{ { __runjucks_user: x.__runjucks_user } | dump }}', make],
    ['{{ x.__rj_worker_encoded.kind }}|{{ x.__rj_worker_safe }}', make],
  ])
})

test('worker contexts print symbols with autoescape enabled', async () => {
  const template = '{{ x }}|{{ y }}|{{ z }}'
  const make = () => ({ x: Symbol('s'), y: Symbol(), z: Symbol.for('registered') })
  const expected = new nunjucks.Environment(null, { autoescape: true }).renderString(template, make())
  const env = new rj.Environment(null, { autoescape: true })
  env.addFilter('unusedAsyncFilter', (value, cb) => cb(null, value), true)
  assert.equal(env.renderString(template, make()), expected)
  assert.equal(await env.renderStringAsync(template, make()), expected)
  assert.equal(await callback((cb) => env.renderString(template, make(), cb)), expected)
})

test('worker contexts preserve RegExp properties and non-callable Date serialization overrides', async () => {
  await compare([
    ['{{ x | dump }}|{{ x.label }}|{{ x.test("abc") }}', () => ({ x: Object.assign(/a/, { label: 'hello' }) })],
    ['{{ x | dump }}', () => ({ x: Object.assign(/a/g, { label: Symbol('s'), n: new Number(2) }) })],
    ['{{ x | dump }}|{{ x.label }}', () => ({ x: Object.assign(/a/, Object.defineProperties({ label: 'r' }, { toJSON: { value() { return { custom: 1 } } } })) })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Date(0), { toJSON: Symbol('disabled') }) })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Date(0), { toJSON: { disabled: true }, a: 1 }) })],
    ['{{ x | dump }}|{{ x.label }}', () => ({ x: Object.assign(new Date(0), { label: 'date' }) })],
  ])
})

test('callbacks receive public property names on exotic context values', async () => {
  const template = '{{ d | publicKeysForTest }}|{{ r | publicKeysForTest }}|{{ s | publicKeysForTest }}|{{ n | publicKeysForTest }}|{{ str | publicKeysForTest }}|{{ b | publicKeysForTest }}|{{ d | publicValueForTest }}'
  const make = (lib) => ({
    d: Object.assign(new Date(0), { __runjucks_user: 42 }),
    r: Object.assign(/a/, { __runjucks_user: 42 }),
    s: Object.assign(new lib.runtime.SafeString('safe'), { __runjucks_user: 42 }),
    n: Object.assign(new Number(1), { __runjucks_user: 42 }),
    str: Object.assign(new String('a'), { __runjucks_user: 42 }),
    b: Object.assign(new Boolean(false), { '__runjucks_u:nested': 42 }),
  })
  const setup = (lib, worker = false) => {
    const env = new lib.Environment(worker ? {
      async: true,
      getSource(name, cb) { setTimeout(() => cb(null, { src: template, path: name }), 1) },
    } : null, { autoescape: false })
    env.addFilter('publicKeysForTest', (v) => Object.keys(v).join(','))
    env.addFilter('publicValueForTest', (v) => v.__runjucks_user)
    return env
  }
  const expected = setup(nunjucks).renderString(template, make(nunjucks))
  const env = setup(rj)
  assert.equal(env.renderString(template, make(rj)), expected)
  assert.equal(await env.renderStringAsync(template, make(rj)), expected)
  const worker = setup(rj, true)
  assert.equal(await callback((cb) => worker.render('main', make(rj), cb)), expected)
});

test('groupby preserves group names with the internal marker prefix', async () => {
  const make = () => ({
    xs: [
      { kind: '__runjucks_user' },
      { kind: '__runjucks_safe' },
      { kind: '__runjucks_user' },
      { kind: '__runjucks_u:nested' },
      { kind: 'ordinary' },
    ],
  })
  await compare([
    ["{{ xs | groupby('kind') | dump }}", make],
    ["{{ (xs | groupby('kind')).__runjucks_user | dump }}|{{ (xs | groupby('kind')) | length }}", make],
    ["{% for k, v in xs | groupby('kind') %}{{ k }}:{{ v | length }};{% endfor %}", make],
  ])
})

test('worker callbacks pack self-returning serialization hooks without recursion', async () => {
  const template = '{{ x | packedForTest }}'
  const make = () => ({ x: { d: new Date(0), nested: { a: 1 }, toJSON() { return this } } })
  const setup = (lib, worker = false) => {
    const env = new lib.Environment(worker ? {
      async: true,
      getSource(name, cb) { setTimeout(() => cb(null, { src: template, path: name }), 1) },
    } : null, { autoescape: false })
    env.addFilter('packedForTest', (v) => v.d instanceof Date ? 'ok' : 'missing date')
    return env
  }
  const expected = setup(nunjucks).renderString(template, make())
  const direct = setup(rj)
  assert.equal(direct.renderString(template, make()), expected)
  assert.equal(await direct.renderStringAsync(template, make()), expected)
  const worker = setup(rj, true)
  assert.equal(await callback((cb) => worker.render('main', make(), cb)), expected)

  const replacementEnv = setup(rj, true)
  const ctx = {
    x: {
      toJSON() { return { d: new Date(0), child: { toJSON(key) { return key } } } },
    },
  }
  replacementEnv.addFilter('packedForTest', (v) => v.child)
  assert.equal(await callback((cb) => replacementEnv.render('main', ctx, cb)), 'child')
})

test('dump omits inherited properties of exotic objects', async () => {
  const inherit = (target) => Object.setPrototypeOf(target,
    Object.assign(Object.create(Object.getPrototypeOf(target)), {
      inherited: 7,
      hiddenHook: { toJSON() { throw new Error('inherited hook must not run') } },
    }))
  for (const [name, create] of [
    ['regexp', () => /a/],
    ['date', () => new Date(0)],
  ]) {
    await compare([
      ['{{ x.inherited }}|{{ x | dump }}', () => ({ x: Object.assign(inherit(create()), { own: 1 }) })],
      ['{% for k, v in x %}{{ x[k] is defined }};{% endfor %}{{ x | length }}', () => ({ x: inherit(create()) })],
    ]).catch((e) => { throw new Error(name + ': ' + e.message, { cause: e }) })
  }
  const safeTemplate = '{{ x.inherited }}|{{ x | dump }}'
  const makeSafe = (lib) => {
    const s = new lib.runtime.SafeString('safe')
    s.own = 1
    return { x: inherit(s) }
  }
  const expected = new nunjucks.Environment(null, { autoescape: false }).renderString(safeTemplate, makeSafe(nunjucks))
  const env = new rj.Environment(null, { autoescape: false })
  assert.equal(env.renderString(safeTemplate, makeSafe(rj)), expected)
  assert.equal(await env.renderStringAsync(safeTemplate, makeSafe(rj)), expected)
})

test('RegExp attribute lookup reads public prefixed properties', async () => {
  const make = () => ({ x: Object.assign(/a/g, { __runjucks_user: 42, '__runjucks_regexp': 'custom', normal: 3 }) })
  await compare([
    ["{{ x.__runjucks_user }}|{{ x['__runjucks_user'] }}|{{ x.normal }}|{{ x.source }}|{{ x.flags }}|{{ x | dump }}", make],
  ])
})

test('worker rendering preserves customized Date serialization and separate SafeString payloads', async () => {
  class CustomDate extends Date {
    toISOString() { return 'custom' }
  }
  class PrimitiveDate extends Date {
    [Symbol.toPrimitive]() { return NaN }
  }
  await compare([
    ['{{ x | dump }}', () => ({ x: new CustomDate(0) })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Date(0), { toISOString() { return 'own' } }) })],
    ['{{ x | dump }}', () => ({ x: new PrimitiveDate(0) })],
    ['{{ x | dump }}', () => ({ x: new Date(NaN) })],
    ['{{ x | dump }}', () => ({ x: new Date(0) })],
    ['{{ x.own }}', () => ({ x: Object.assign(new CustomDate(0), { own: 2 }) })],
  ])
  const template = '{{ x }}|{{ x.__rj_worker_safe }}|{{ x.__rj_worker_encoded.kind }}|{{ x | dump }}'
  const make = (lib) => {
    const s = new lib.runtime.SafeString('<b>good</b>')
    return { x: Object.assign(s, {
      __rj_worker_safe: 'bad',
      __rj_worker_encoded: { kind: 'public' },
    }) }
  }
  // Compare against the same SafeString implementation used by each library.
  const expected = new nunjucks.Environment(null, { autoescape: true }).renderString(template, make(nunjucks))
  const env = new rj.Environment(null, { autoescape: true })
  assert.equal(env.renderString(template, make(rj)), expected)
  assert.equal(await env.renderStringAsync(template, make(rj)), expected)
  env.addFilter('unusedAsyncFilter', (value, cb) => cb(null, value), true)
  assert.equal(await callback((cb) => env.renderString(template, make(rj), cb)), expected)
  const worker = new rj.Environment({
    async: true,
    getSource(name, cb) { setTimeout(() => cb(null, { src: template, path: name }), 1) },
  }, { autoescape: true })
  assert.equal(await callback((cb) => worker.render('main', make(rj), cb)), expected)
})

test('default filters preserve serialization wrappers on inputs and fallbacks', async () => {
  const make = () => ({
    x: Object.assign([1, 2], { toJSON() { return 'serialized' } }),
    empty: '',
    rows: [{ a: 1 }, { a: 2 }],
  })
  const cases = []
  for (const f of ['default', 'd']) {
    for (const template of [
      '{{ missing | FILTER(x) | dump }}',
      '{{ x | FILTER("fallback") | dump }}',
      '{{ empty | FILTER(x, true) | dump }}',
      '{{ empty | FILTER(x) | dump }}',
    ]) cases.push([template.replace('FILTER', f), make])
  }
  cases.push(['{{ (x | reverse) | dump }}|{{ x | first }}|{{ rows | first | dump }}|{{ rows | last | dump }}', make])
  await compare(cases)
})
