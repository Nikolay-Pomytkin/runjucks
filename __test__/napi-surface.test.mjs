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
