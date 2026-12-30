import assert from 'node:assert/strict'
import test from 'node:test'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

function callback(fn) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('callback timed out')), 5000)
    const done = (err, value) => {
      clearTimeout(timer)
      resolve(err ? { error: err.message || String(err) } : { value })
    }
    try {
      fn(done)
    } catch (err) {
      done(err)
    }
  })
}

const modes = ['none', 'async filter', 'async loader']
function createEnv(lib, mode) {
  const loader = mode === 'async loader'
    ? { async: true, getSource(name, cb) { setTimeout(() => cb(null, { src: 'PART', path: '/v/' + name }), 1) } }
    : { getSource(name) { return { src: 'PART', path: '/v/' + name } } }
  const env = new lib.Environment(loader, { autoescape: true })
  if (mode === 'async filter') env.addFilter('unused', (v, cb) => cb(null, v), true)
  return env
}

const html = '<script>alert(1)</script>'
const values = [
  () => ({ __rj: 'safe', value: html }),
  () => ({ __rj: 'undefined' }),
  () => ({ kind: 'safe', value: html }),
  () => ({ kind: 'value', value: 'ordinary' }),
  () => ({ toJSON() { return { __rj: 'safe', value: html } } }),
  () => undefined,
  () => null,
  () => false,
  () => '<plain>',
  () => new nunjucks.runtime.SafeString('<b>safe</b>'),
  () => [{ __rj: 'safe', value: html }],
]

test('worker RPC keeps ordinary callback results separate from transport metadata', async () => {
  for (const mode of ['async filter', 'async loader']) {
    for (let i = 0; i < values.length; i++) {
      for (const kind of ['filter', 'async filter', 'global', 'extension']) {
        const expression = kind === 'global' ? 'result()' : 'x | result'
        const templates = [kind === 'extension' ? '{% result %}' : '{{ ' + expression + ' }}']
        if (kind !== 'extension') templates.push('{{ (' + expression + ') | dump | safe }}')

        for (const [t, src] of templates.entries()) {
          const results = []
          for (const lib of [nunjucks, runjucks]) {
            const value = values[i]()
            // Use the equivalent Nunjucks global as the reference for Runjucks-specific extensions.
            const useGlobal = kind === 'global' || kind === 'extension'
            const env = createEnv(lib, mode)
            if (kind === 'filter') env.addFilter('result', () => value)
            if (kind === 'async filter') env.addFilter('result', (x, cb) => setTimeout(() => cb(null, value), 1), true)
            if (kind === 'global' || (kind === 'extension' && lib === nunjucks)) env.addGlobal('result', () => value)
            if (kind === 'extension' && lib === runjucks) env.addExtension('result', ['result'], null, () => value)
            const template = useGlobal && kind === 'extension' && lib === nunjucks ? '{{ result() }}' : src
            results.push(await callback((cb) => env.renderString(template, { x: 1 }, cb)))
          }
          const label = mode + ' / ' + kind + ' / value ' + i + ' / ' + src
          // Nunjucks and Runjucks describe dumped SafeStrings differently.
          if (t === 1 && values[i]() instanceof nunjucks.runtime.SafeString) {
            assert.equal(results[1].error, undefined, label)
          } else {
            assert.deepEqual(results[1], results[0], label)
          }
        }
      }
    }
  }
})

test('worker RPC preserves synchronous callback results for ordinary marked objects', async () => {
  for (const lib of [nunjucks, runjucks]) {
    for (const mode of modes) {
      const env = createEnv(lib, mode)
      env.addFilter('id', (v) => v)
      assert.deepEqual(
        await callback((cb) => env.renderString('{{ x | id }}', { x: { __rj: 'safe', value: html } }, cb)),
        { value: '[object Object]' },
      )
      for (const truth of [true, false]) {
        env.addTest('result', () => truth)
        assert.deepEqual(
          await callback((cb) => env.renderString('{% if 1 is result %}yes{% else %}no{% endif %}', {}, cb)),
          { value: truth ? 'yes' : 'no' },
        )
      }
    }
  }
})

test('worker RPC preserves ordinary objects passed as callback arguments', async () => {
  const objects = [{ __rj: 'undefined' }, { __rj: 'safe', value: html }, { kind: 'undefined' }]
  for (const object of objects) {
    for (const lib of [nunjucks, runjucks]) {
      for (const mode of modes) {
        const env = createEnv(lib, mode)
        let received
        env.addFilter('capture', (v) => {
          received = v
          return 'captured'
        })
        assert.deepEqual(
          await callback((cb) => env.renderString('{{ x | capture }}', { x: object }, cb)),
          { value: 'captured' },
        )
        assert.deepEqual(received, object)
      }
    }
  }
})

test('worker renderString normalizes source descriptors like template construction', async () => {
  const sources = [
    { type: 'string', obj: 'OK {{ x }}' },
    new String('BOX {{ x }}'),
    'plain {{ x }}',
  ]
  for (const mode of modes) {
    for (const src of sources) {
      for (const form of ['context', 'path', 'callback only']) {
        const results = []
        for (const lib of [nunjucks, runjucks]) {
          const env = createEnv(lib, mode)
          results.push(await callback((cb) => {
            if (form === 'path') return env.renderString(src, { x: '1' }, { path: '/v/main' }, cb)
            if (form === 'callback only') return env.renderString(src, cb)
            return env.renderString(src, { x: '1' }, cb)
          }))
        }
        assert.equal(results[0].error, undefined, JSON.stringify(results))
        assert.deepEqual(results[1], results[0], mode + ' / ' + form)
      }
    }
  }
})

test('worker renderString reports invalid source descriptors through the callback', async () => {
  const cases = [
    [{ type: 'other', obj: 'x' }, /Unexpected template object type other/],
    [{ type: 'string', obj: 3 }, /src must be a string/],
    [{ type: 'code', obj: 'x' }, /Precompiled template objects of type 'code' are not supported/],
  ]
  const expected = await callback((cb) => createEnv(nunjucks, 'none').renderString(cases[0][0], {}, cb))
  assert.match(expected.error || '', cases[0][1])
  for (const mode of modes) {
    for (const [src, pattern] of cases) {
      for (const path of [undefined, '/v/main']) {
        const env = createEnv(runjucks, mode)
        let returned = false
        let deliveredSynchronously = true
        const result = await callback((cb) => {
          env.renderString(src, {}, path ? { path } : undefined, (...args) => {
            deliveredSynchronously = !returned
            cb(...args)
          })
          returned = true
        })
        assert.match(result.error || '', pattern)
        assert.equal(deliveredSynchronously, false)
      }
    }
  }
})
