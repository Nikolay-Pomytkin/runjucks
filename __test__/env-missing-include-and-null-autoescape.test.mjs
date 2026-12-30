import assert from 'node:assert/strict'
import path from 'node:path'
import test from 'node:test'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

const callback = (fn) => new Promise((resolve) => {
  const timer = setTimeout(() => resolve({ error: 'callback timed out' }), 3000)
  fn((err, value) => {
    clearTimeout(timer)
    resolve(err ? { error: String(err.message || err) } : { value })
  })
})

test('constructor loaders honor ignore missing and preserve required template errors', async () => {
  const make = (lib) => {
    class RelativeLoader extends lib.Loader {
      getSource(name) {
        if (name === '/v/main') {
          return { src: '{% include "./absent" ignore missing %}OK|{% include "./absent" ignore missing %}', path: '/v/main' }
        }
        if (name === '/v/required') return { src: '{% include "./absent" %}', path: '/v/required' }
        return null
      }
      isRelative(name) { return name.startsWith('./') || name.startsWith('../') }
      resolve(from, to) { return path.posix.resolve(path.posix.dirname(from), to) }
    }
    return new lib.Environment(new RelativeLoader())
  }
  const ignored = '{% include "absent" ignore missing %}OK'
  for (const lib of [nunjucks, runjucks]) {
    for (const env of [new lib.Environment([]), make(lib)]) {
      assert.equal(env.renderString(ignored), 'OK')
      assert.deepEqual(await callback((cb) => env.renderString(ignored, {}, cb)), { value: 'OK' })
      assert.throws(() => env.renderString('{% include "absent" %}'), /absent/)
      assert.throws(() => env.renderString('{% import "absent" as a %}', {}), /absent/)
    }
    assert.equal(make(lib).render('/v/main'), 'OK|')
  }
  assert.throws(() => make(runjucks).render('/v/required'), /template not found: \/v\/absent/)

  // Actual loader failures must still propagate even for optional includes.
  const broken = new runjucks.Environment({ getSource() { throw new Error('loader exploded') } })
  assert.throws(() => broken.renderString(ignored), /loader exploded/)
});

test('explicit null autoescape is consistent between synchronous and worker rendering', async () => {
  const src = '{{ x }}'
  const ctx = { x: '<b>' }
  for (const lib of [nunjucks, runjucks]) {
    // Nunjucks normalizes a null constructor option to its default enabled value.
    const env = new lib.Environment(null, { autoescape: false })
    assert.equal(env.renderString(src, ctx), '<b>')
    assert.equal(new lib.Environment(null, {}).renderString(src, ctx), '&lt;b&gt;')
  }

  const n = new nunjucks.Environment(null, { autoescape: null })
  assert.equal(n.opts.autoescape, true)

  for (const initialNull of [false, true]) {
    const env = new runjucks.Environment(null, initialNull ? { autoescape: null } : {})
    if (!initialNull) env.configure({ autoescape: null })
    assert.equal(env.opts.autoescape, null)
    assert.equal(env.renderString(src, ctx), '<b>')
    env.addFilter('later', (v, cb) => cb(null, v), true)
    assert.deepEqual(await callback((cb) => env.renderString(src, ctx, cb)), { value: '<b>' })

    env.configure({ autoescape: true })
    assert.equal(env.renderString(src, ctx), '&lt;b&gt;')
    assert.deepEqual(await callback((cb) => env.renderString(src, ctx, cb)), { value: '&lt;b&gt;' })
  }
})
