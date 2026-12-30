import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { createRequire } from 'node:module'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

const require = createRequire(import.meta.url)
const native = require('../index.js')

function callback(fn) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('callback timed out')), 5000)
    fn((err, value) => {
      clearTimeout(timer)
      resolve(err ? { error: err.message || String(err) } : { value })
    })
  })
}

const defer = (env) => env.addFilter('unused', (v, cb) => cb(null, v), true)

for (const replacement of [false, true]) {
  test('worker retains registered filesystem roots after cwd changes' + (replacement ? ' even when new cwd has matching templates' : ''), async (t) => {
    const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'rj-root-cwd-')))
    const cwd = process.cwd()
    t.after(() => {
      process.chdir(cwd)
      fs.rmSync(dir, { recursive: true, force: true })
    })
    const first = path.join(dir, 'first')
    const second = path.join(dir, 'second')
    fs.mkdirSync(path.join(first, 'a'), { recursive: true })
    fs.mkdirSync(path.join(first, 'views'), { recursive: true })
    fs.mkdirSync(second)
    fs.mkdirSync(path.join(first, 'a', 'sub'))
    fs.writeFileSync(path.join(first, 'a', 'main'), 'ORIGINAL|{% include "./sub/part" %}')
    fs.writeFileSync(path.join(first, 'a', 'sub', 'part'), 'PART {% include "./nested" %}')
    fs.writeFileSync(path.join(first, 'a', 'sub', 'nested'), 'NESTED')
    fs.writeFileSync(path.join(first, 'views', 'part'), 'ORIGINAL VIEW')
    if (replacement) {
      fs.mkdirSync(path.join(second, 'a'), { recursive: true })
      fs.mkdirSync(path.join(second, 'views'), { recursive: true })
      fs.writeFileSync(path.join(second, 'a', 'main'), 'CHANGED')
      fs.writeFileSync(path.join(second, 'views', 'part'), 'CHANGED VIEW')
    }

    process.chdir(first)
    // Runjucks' native setLoaderRoot pins relative roots at registration.
    // Use the equivalent absolute directory as the Nunjucks reference.
    const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(path.join(first, 'a'), { noCache: true }))
    const rj = new runjucks.Environment()
    rj.setLoaderRoot('a')
    const secondRoot = new runjucks.Environment()
    secondRoot.setLoaderRoot('a')
    const compiled = runjucks.compile('{% include "part" %}')
    const constructed = new runjucks.Template('{% include "part" %}')

    const expected = await callback((cb) => nj.render('main', {}, cb))
    assert.deepEqual(expected, { value: 'ORIGINAL|PART NESTED' })

    process.chdir(second)
    assert.equal(rj.render('main', {}), expected.value)
    assert.deepEqual(await callback((cb) => nj.render('main', {}, cb)), expected)
    defer(rj)
    assert.deepEqual(await callback((cb) => rj.render('main', {}, cb)), expected)

    for (const tmpl of [compiled, constructed]) {
      assert.equal(tmpl.render({}), 'ORIGINAL VIEW')
      defer(tmpl.env)
      assert.deepEqual(await callback((cb) => tmpl.render({}, cb)), { value: 'ORIGINAL VIEW' })
    }

    // Re-registering a loader captures the current working directory.
    if (replacement) {
      secondRoot.setLoaderRoot('a')
      defer(secondRoot)
      assert.equal(secondRoot.render('main', {}), 'CHANGED')
      assert.deepEqual(await callback((cb) => secondRoot.render('main', {}, cb)), { value: 'CHANGED' })
    }
  })
}

test('worker preserves implicit views roots created after standalone template construction', async (t) => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'rj-deferred-root-')))
  const cwd = process.cwd()
  t.after(() => {
    process.chdir(cwd)
    fs.rmSync(dir, { recursive: true, force: true })
  })
  const first = path.join(dir, 'first')
  const second = path.join(dir, 'second')
  fs.mkdirSync(first)
  fs.mkdirSync(path.join(second, 'views'), { recursive: true })
  fs.writeFileSync(path.join(second, 'views', 'part'), 'OTHER')
  process.chdir(first)
  const tmpl = runjucks.compile('{% include "part" %}')
  fs.mkdirSync(path.join(first, 'views'))
  fs.writeFileSync(path.join(first, 'views', 'part'), 'CREATED')
  process.chdir(second)
  assert.equal(tmpl.render({}), 'CREATED')
  defer(tmpl.env)
  assert.deepEqual(await callback((cb) => tmpl.render({}, cb)), { value: 'CREATED' })
})

test('worker preserves effective Jinja compatibility mode across toggles', async () => {
  const templates = [
    '{{ True }}|{{ False }}|{{ None is none }}',
    '{% include "part" %}|{{ True }}|{{ None }}',
  ]
  const verify = async () => {
    for (const mode of ['async filter', 'async loader']) {
      for (const template of templates) {
        const results = []
        for (const lib of [nunjucks, runjucks]) {
          const source = { src: 'PART {{ True }}', path: '/v/part' }
          const loader = mode === 'async loader'
            ? { async: true, getSource(name, cb) { setTimeout(() => cb(null, source), 1) } }
            : { getSource() { return source } }
          const env = new lib.Environment(loader)
          if (mode === 'async filter') defer(env)
          results.push(await callback((cb) => env.renderString(template, {}, cb)))
          const tmpl = lib.compile(template, env, '/v/main')
          results.push(await callback((cb) => tmpl.render({}, cb)))
          results.push(await callback((cb) => env.render('part', {}, cb)))
        }
        assert.deepEqual(results.slice(3), results.slice(0, 3), mode + ': ' + template)
        assert.equal(results[0].error, undefined)
      }
    }
  }

  try {
    await verify()
    const { installJinjaCompat } = require('../install-jinja-compat.js')
    const uNj = nunjucks.installJinjaCompat()
    const uRj = installJinjaCompat()
    const nestedRj = installJinjaCompat()
    try {
      await verify()
      nestedRj()
      await verify()
    } finally {
      nestedRj()
      uNj()
      uRj()
    }
    await verify()

    // The worker must use the effective native setting, including direct internal changes.
    native.__setJinjaCompat(true)
    const env = new runjucks.Environment()
    defer(env)
    assert.deepEqual(await callback((cb) => env.renderString(templates[0], {}, cb)), { value: 'true|false|true' })
    native.__setJinjaCompat(false)
    assert.deepEqual(await callback((cb) => env.renderString(templates[0], {}, cb)), { value: '||false' })
  } finally {
    native.__setJinjaCompat(false)
  }
})
