import assert from 'node:assert/strict'
import test from 'node:test'
import { createRequire } from 'node:module'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

const require = createRequire(import.meta.url)
const callback = (fn) => new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error('callback timed out')), 3000)
  fn((err, value) => {
    clearTimeout(timer)
    if (err) reject(err)
    else resolve(value)
  })
})

test('templates created without an environment use their owning environment for callbacks', async () => {
  const src = '{{ "X" | later }}'
  for (const lib of [nunjucks, runjucks]) {
    for (const create of [(s) => lib.compile(s), (s) => new lib.Template(s)]) {
      const t = create(src)
      assert.equal(create('static').render({}), 'static')
      t.env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 5), true)
      assert.equal(await callback((cb) => t.render({}, cb)), 'X!')
      const other = new lib.Environment(null)
      assert.equal(await callback((cb) => other.render(t, {}, cb)), 'X!')
    }
  }
})

test('worker globals retain the same registration-time snapshot as native rendering', async () => {
  const SafeString = require('nunjucks/src/runtime.js').SafeString
  const src = '{{ g.v }}|{{ a[0] }}|{{ s }}|{{ d }}'
  const makeGlobal = () => {
    const g = { v: 'OLD' }
    const a = ['A']
    return { g, a, s: new SafeString('<b>') }
  }

  // Nunjucks retains live global objects; Runjucks snapshots values when registering them.
  const nv = makeGlobal()
  const n = new nunjucks.Environment(null)
  for (const [key, value] of Object.entries(nv)) n.addGlobal(key, value)
  assert.equal(n.renderString('{{ g.v }}|{{ a[0] }}|{{ s }}'), 'OLD|A|<b>')
  nv.g.v = 'NEW'
  assert.equal(n.getGlobal('g'), nv.g)
  assert.equal(n.renderString('{{ g.v }}'), 'NEW')

  for (const asyncLoader of [false, true]) {
    const values = makeGlobal()
    const env = asyncLoader
      ? new runjucks.Environment({ async: true, getSource(name, cb) { setTimeout(() => cb(null, { src, path: name }), 1) } })
      : new runjucks.Environment(null)
    for (const [key, value] of Object.entries(values)) env.addGlobal(key, value)
    env.addGlobal('d', new Date('2025-01-01T00:00:00Z'))
    const sync = env.renderString(src)
    assert.equal(sync, 'OLD|A|<b>|[object Object]')

    values.g.v = 'NEW'
    values.g.extra = () => 'function'
    values.a[0] = 'B'
    assert.equal(env.getGlobal('g'), values.g)
    assert.equal(env.renderString(src), sync)
    if (!asyncLoader) env.addFilter('later', (v, cb) => cb(null, v), true)
    const result = await callback((cb) => asyncLoader ? env.render('main', {}, cb) : env.renderString(src, {}, cb))
    assert.equal(result, sync)

    env.addGlobal('g', { v: 'REPLACED' })
    const replaced = await callback((cb) => asyncLoader ? env.render('main', {}, cb) : env.renderString(src, {}, cb))
    assert.equal(replaced, 'REPLACED|A|<b>|[object Object]')
  }
})
