import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

function fixture(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rj-containment-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  fs.mkdirSync(path.join(dir, 'views', 'sub'), { recursive: true })
  fs.mkdirSync(path.join(dir, 'views-other'))
  fs.writeFileSync(path.join(dir, 'views', 'ok'), 'OK')
  fs.writeFileSync(path.join(dir, 'views', '..dots'), 'DOTS')
  fs.writeFileSync(path.join(dir, 'views', 'sub', 'relative'), '{% include "../ok" %}')
  fs.writeFileSync(path.join(dir, 'views-other', 'secret'), 'SECRET')
  const type = process.platform === 'win32' ? 'junction' : 'dir'
  fs.symlinkSync(path.join(dir, 'views-other'), path.join(dir, 'views', 'outside'), type)
  fs.symlinkSync(path.join(dir, 'views', 'sub'), path.join(dir, 'views', 'inside'), type)
  fs.symlinkSync(path.join(dir, 'views'), path.join(dir, 'alias'), type)
  return dir
}

const callback = (fn) => new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error('callback timed out')), 3000)
  fn((err, value) => {
    clearTimeout(timer)
    resolve(err ? { error: String(err.message || err) } : { value })
  })
})

test('FileSystemLoader blocks sibling-prefix traversal and external symlinks', async (t) => {
  const dir = fixture(t)
  const views = path.join(dir, 'views')
  const alias = path.join(dir, 'alias')
  for (const root of [views, alias]) {
    const n = new nunjucks.Environment(new nunjucks.FileSystemLoader(root))
    const rl = new runjucks.FileSystemLoader(root)
    const r = new runjucks.Environment(rl)
    for (const name of ['ok', '..dots', 'sub/relative', 'inside/relative', '../views/ok']) {
      // ../views/ok does not use the alias path, so compare only contained names.
      if (root === alias && name === '../views/ok') continue
      assert.equal(r.render(name), n.render(name), name)
    }
    const absolute = path.join(root, 'ok')
    assert.equal(r.render(absolute), n.render(absolute))
    assert.equal(rl.getSource('ok').path, path.join(root, 'ok'))

    // Nunjucks uses a string-prefix check. Runjucks intentionally applies the same
    // canonical containment rules as its native and multi-root filesystem loaders.
    const escapes = [
      path.join('..', 'views-other', 'secret'),
      path.join(dir, 'views-other', 'secret'),
      path.join('outside', 'secret'),
    ]
    if (root === views) {
      assert.equal(n.render(escapes[0]), 'SECRET')
      assert.equal(n.render(escapes[2]), 'SECRET')
    }
    for (const name of escapes) {
      assert.equal(rl.getSource(name), null, name)
      assert.throws(() => r.render(name), /not found/i, name)
      const result = await callback((cb) => r.render(name, {}, cb))
      assert.match(result.error || '', /not found/i, name)
    }

    const fallback = new runjucks.Environment([
      new runjucks.FileSystemLoader(root),
      { getSource() { return { src: 'FALLBACK', path: 'fallback' } } },
    ])
    assert.equal(fallback.render(escapes[2]), 'FALLBACK')
  }
  const slashRoot = path.parse(dir).root
  if (process.platform !== 'win32') {
    assert.equal(new runjucks.FileSystemLoader(slashRoot).getSource(path.join(views, 'ok')).src, 'OK')
  }
  assert.throws(() => new runjucks.FileSystemLoader(views).getSource(''), { code: 'EISDIR' })
  assert.throws(() => new nunjucks.FileSystemLoader(views).getSource(''), { code: 'EISDIR' })
})

test('worker callbacks report unsupported Promises and handle their rejections', async () => {
  const message = "async filter/global/extension callback returned a Promise. Callbacks registered via addAsyncFilter/addAsyncGlobal/addExtension must be synchronous functions, not async functions. The 'async' in the API name refers to the async rendering mode, not the callback itself."
  const unhandled = []
  const onUnhandled = (err) => unhandled.push(err)
  process.on('unhandledRejection', onUnhandled)
  try {
    const cases = [
      ['filter', (env, f) => env.addFilter('f', f), '{{ 1 | f }}'],
      ['global', (env, f) => env.addGlobal('f', f), '{{ f() }}'],
      ['test', (env, f) => env.addTest('f', f), '{{ 1 is f }}'],
      ['callback filter', (env, f) => env.addFilter('f', (v, cb) => cb(null, f(v)), true), '{{ 1 | f }}'],
    ]
    for (const [label, register, src] of cases) {
      for (const make of [
        () => Promise.resolve('resolved'),
        () => Promise.reject(new Error('kaboom')),
        () => ({ then(resolve, reject) { Promise.reject(new Error('thenable')).then(resolve, reject) } }),
      ]) {
        const direct = new runjucks.Environment(null)
        // Callback-style filters are only invoked through asynchronous rendering.
        if (label !== 'callback filter') {
          register(direct, make)
          assert.throws(() => direct.renderString(src, {}), (err) => String(err.message).includes(message), label)
        }
        for (const asyncLoader of [false, true]) {
          const env = asyncLoader
            ? new runjucks.Environment({ async: true, getSource(name, cb) { setTimeout(() => cb(null, { src, path: name }), 1) } })
            : new runjucks.Environment(null)
          register(env, make)
          if (!asyncLoader) env.addFilter('later', (v, cb) => cb(null, v), true)
          const result = await callback((cb) => asyncLoader ? env.render('main', {}, cb) : env.renderString(src, {}, cb))
          assert.ok(result.error && result.error.includes(message), label + ': ' + JSON.stringify(result))
        }
      }
    }
    await new Promise((resolve) => setTimeout(resolve, 20))
    assert.deepEqual(unhandled, [])

    // Nunjucks passes ordinary synchronous callback results through unchanged.
    for (const lib of [nunjucks, runjucks]) {
      const env = new lib.Environment(null)
      env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '1'), 1), true)
      assert.deepEqual(await callback((cb) => env.renderString('{{ "a" | later }}', {}, cb)), { value: 'a1' })
    }
  } finally {
    process.removeListener('unhandledRejection', onUnhandled)
  }
})
