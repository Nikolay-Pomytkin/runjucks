/**
 * Smoke: public Environment API matches the curated list (keep in sync with index.d.ts).
 */
import assert from 'node:assert/strict'
import test from 'node:test'

import { Environment } from '../index.js'

const ENV_METHODS = [
  'renderString',
  'renderStringFromJson',
  'renderStringFromJsonBuffer',
  'setAutoescape',
  'setDev',
  'setRandomSeed',
  'addFilter',
  'addTest',
  'addExtension',
  'hasExtension',
  'getExtension',
  'removeExtension',
  'addGlobal',
  'configure',
  'setLoaderCallback',
  'invalidateCache',
  'getTemplate',
  'setTemplateMap',
  'setLoaderRoot',
  'renderTemplate',
]

test('Environment exposes expected NAPI methods', () => {
  const env = new Environment()
  for (const name of ENV_METHODS) {
    assert.equal(
      typeof env[name],
      'function',
      `expected env.${name} to be a function`,
    )
  }
})

test('context getter calling back into the same Environment does not deadlock', () => {
  const env = new Environment()
  env.setTemplateMap({ 'a.njk': '{{ x }}', 'inner.njk': 'ok' })
  const out1 = env.renderString('{{ x }}', {
    get x() {
      return env.renderString('inner', {})
    },
  })
  assert.equal(out1, 'inner')

  const out2 = env.renderTemplate('a.njk', {
    get x() {
      return env.renderTemplate('inner.njk', {})
    },
  })
  assert.equal(out2, 'ok')
})

test('context conversion semantics stay consistent across object sizes (prototype & toJSON)', () => {
  const env = new Environment()
  const smallProto = Object.create({ name: 'Alice' })
  smallProto.k0 = 0
  const largeProto = Object.create({ name: 'Alice' })
  for (let i = 0; i < 20; i++) largeProto[`k${i}`] = i
  assert.equal(
    env.renderString('{{ name }}', smallProto),
    env.renderString('{{ name }}', largeProto),
  )

  const smallToJson = { a: 1, toJSON: () => ({ msg: 'from-toJSON' }) }
  const largeToJson = { toJSON: () => ({ msg: 'from-toJSON' }) }
  for (let i = 0; i < 20; i++) largeToJson[`k${i}`] = i
  assert.equal(env.renderString('{{ msg }}', smallToJson), 'from-toJSON')
  assert.equal(env.renderString('{{ msg }}', largeToJson), 'from-toJSON')
})

test('context getters are read once when a nested object forces JSON conversion', () => {
  const env = new Environment()
  let n = 0
  const ctx = {
    get x() {
      return ++n
    },
    nested: {},
  }
  assert.equal(env.renderString('{{ x }}', ctx), '1')
  assert.equal(n, 1)

  const log = []
  const ordered = {
    get a() {
      log.push('a')
      return 1
    },
    get b() {
      log.push('b')
      return { v: 2 }
    },
    get c() {
      log.push('c')
      return undefined
    },
    get d() {
      log.push('d')
      return 4
    },
  }
  assert.equal(env.renderString('{{ a }}{{ b.v }}{{ d }}', ordered), '124')
  assert.deepEqual(log, ['a', 'b', 'c', 'd'])

  let m = 0
  env.setTemplateMap({ 'g.njk': '{{ x }}' })
  assert.equal(
    env.renderTemplate('g.njk', {
      get x() {
        return ++m
      },
      nested: [],
    }),
    '1',
  )
  assert.equal(m, 1)
})

test('nested property whose toJSON returns undefined is omitted, matching JSON.stringify', () => {
  const env = new Environment()
  const ctx = { n: { toJSON() { return undefined } }, q: 'q' }
  assert.equal(env.renderString('[{{ n }}]{{ q }}', ctx), '[]q')
  assert.equal(JSON.stringify(ctx), '{"q":"q"}')
})

test('lone UTF-16 surrogates in context strings render as U+FFFD on every conversion path', () => {
  const env = new Environment()
  const big = (s) => {
    const c = { s }
    for (let i = 0; i < 20; i++) c[`k${i}`] = i
    return c
  }
  for (const s of ['\ud800', '\udc00', 'a\ud800b\udc00c']) {
    const expected = s.replace(/[\ud800-\udfff]/g, '\ufffd')
    const cases = {
      flat: { s },
      nestedObject: { s, extra: {} },
      nestedArray: { s, extra: [] },
      insideNested: { extra: { s } },
      large: big(s),
      proto: Object.assign(Object.create({ inherited: 1 }), { s }),
    }
    for (const [label, ctx] of Object.entries(cases)) {
      const tpl = label === 'insideNested' ? '{{ extra.s }}' : '{{ s }}'
      assert.equal(env.renderString(tpl, ctx), expected, `${label} ${JSON.stringify(s)}`)
    }
  }
  // Valid surrogate pairs are preserved.
  assert.equal(env.renderString('{{ s }}', { s: '😀', extra: {} }), '😀')
  // A literal backslash followed by "ud800" is text, not an escape.
  // Nunjucks autoescape encodes backslash as `&#92;`.
  assert.equal(env.renderString('{{ s }}', { s: '\\ud800', extra: {} }), '&#92;ud800')
  // Lone surrogate in a property key.
  const keyed = { ['\ud800']: 'v', extra: {} }
  assert.equal(env.renderString("{{ '\ufffd' in ctx }}", { ctx: keyed }), 'true')
})

test('nested toJSON receives the original property name on every conversion path', () => {
  const env = new Environment()
  env.setAutoescape(false)
  for (const size of [2, 20]) {
    const fill = (ctx) => {
      for (let i = Object.keys(ctx).length; i < size; i++) ctx['extra' + i] = i
      return ctx
    }
    const calls = []
    let reads = 0
    const arr = []
    arr.toJSON = (k) => {
      calls.push(k)
      return [k]
    }
    const ctx = fill({
      get named() {
        reads++
        return {
          toJSON(k) {
            calls.push(k)
            return k
          },
        }
      },
      list: arr,
    })
    assert.equal(env.renderString('{{ named }}|{{ list[0] }}', ctx), 'named|list')
    assert.equal(reads, 1)
    assert.deepEqual(calls, ['named', 'list'])

    for (const key of ['', '__proto__', 'quote"slash\\', '\ud800']) {
      const special = Object.create(null)
      const seen = []
      Object.defineProperty(special, key, {
        enumerable: true,
        value: {
          toJSON(k) {
            seen.push(k)
            return { serialized: k === key }
          },
        },
      })
      special.marker = 'present'
      fill(special)
      const tpl = key === '__proto__' ? '{{ __proto__.serialized }}' : '{{ marker }}'
      assert.equal(
        env.renderString(tpl, special),
        key === '__proto__' ? 'true' : 'present',
      )
      assert.deepEqual(seen, [key])
    }
  }
})

test('numbers have the same representation and values on every context conversion path', async () => {
  const env = new Environment()
  env.setAutoescape(false)
  env.addFilter('numberProbe', (v) => typeof v + ':' + String(v))
  const values = [
    0, 1, -1, 1.5, 2147483647, 2147483648, 4294967295, 4294967296,
    -2147483648, -2147483649, 1735600000000, Number.MAX_SAFE_INTEGER,
    9223372036854775807, 1e19, 193596027976442300000, -193596027976442300000, -33169793523848057000,
    -9223372036854775808, -9223372036854776000,
    -1e19, 18446744073709552000, 1e20, -1e20, 1e21, -1e100,
  ]
  env.setTemplateMap({
    'numbers.njk': '{{ x is equalto(nested.x) }}|{{ nested.x | numberProbe }}|{{ list[0] | numberProbe }}',
  })
  for (const x of values) {
    const direct = env.renderString('{{ x | numberProbe }}', { x })
    const small = { x, nested: { x }, list: [x] }
    const large = { ...small }
    for (let i = 0; i < 20; i++) large['k' + i] = i
    const proto = Object.assign(Object.create({ inherited: true }), small)
    for (const ctx of [small, large, proto]) {
      const expected = 'true|' + direct + '|' + direct
      assert.equal(
        env.renderString('{{ x is equalto(nested.x) }}|{{ nested.x | numberProbe }}|{{ list[0] | numberProbe }}', ctx),
        expected,
        String(x),
      )
      assert.equal(env.renderTemplate('numbers.njk', ctx), expected, String(x))
      assert.equal(await env.renderTemplateAsync('numbers.njk', ctx), expected, String(x))
    }
  }
  const text = 'quote" -100000000000000000000 \\\\'
  assert.equal(
    env.renderString('{{ obj.text }}|{{ obj.x | numberProbe }}', {
      obj: { text, x: -1e19 },
    }),
    text + '|number:-10000000000000000000',
  )
})

test('large numbers do not reduce the supported context nesting depth', () => {
  const env = new Environment()
  env.addFilter('largeNumberProbe', (v) => String(v))
  for (const depth of [126, 128, 130, 200]) {
    let nested = { x: 193596027976442300000 }
    for (let i = 0; i < depth; i++) nested = { child: nested }
    const path = 'payload' + '.child'.repeat(depth) + '.x'
    const tpl = '{{ label }}|{{ ' + path + ' | largeNumberProbe }}'
    const small = { label: 'ok', payload: nested }
    const large = { ...small }
    for (let i = 0; i < 20; i++) large['k' + i] = i
    for (const ctx of [small, large]) {
      assert.equal(
        env.renderString(tpl, ctx),
        'ok|193596027976442300000',
        'depth ' + depth,
      )
    }
  }
})
