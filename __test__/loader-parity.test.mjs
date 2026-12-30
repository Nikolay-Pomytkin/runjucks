import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import http from 'node:http'
import { once } from 'node:events'
import test from 'node:test'
import nunjucks from 'nunjucks'
import { createRequire } from 'node:module'
import runjucks from '../api.js'
import { fetchTemplateMap } from '../fetch-template-map.js'
import { expressEngine } from '../express.js'

const require = createRequire(import.meta.url)
const { Environment } = runjucks

function fixture(t, files = {}) {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'runjucks-loader-parity-')))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  const p = (name) => path.join(dir, name)
  const write = (name, src) => {
    fs.mkdirSync(path.dirname(p(name)), { recursive: true })
    fs.writeFileSync(p(name), src)
  }
  for (const name of ['a', 'b']) fs.mkdirSync(p(name))
  for (const [name, src] of Object.entries(files)) write(name, src)
  return { dir, p, write, a: p('a'), b: p('b') }
}

function outcome(fn) {
  try {
    return { ok: true, value: fn() }
  } catch {
    return { ok: false }
  }
}

function filesystemEnv(root) {
  const env = new Environment()
  env.setLoaderRoot(root)
  return env
}

test('filesystem path normalization and multi-root precedence match Nunjucks', async (t) => {
  const f = fixture(t, {
    'a/top.njk': 'A',
    'a/sub/nested/page.njk': 'NESTED[{% include "../../top.njk" %}]',
    'a/..dots.njk': 'DOTS',
    'a/empty.njk': '',
    'b/top.njk': 'B',
    'b/only.njk': 'ONLY B',
  })
  const roots = [f.p('missing'), f.a, f.a, f.b]
  const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(roots))
  const multi = runjucks.configure(roots)
  const single = filesystemEnv(f.a)
  for (const name of [
    'top.njk', './top.njk', 'sub/nested/page.njk', 'sub//nested/./page.njk',
    'sub/../top.njk', '..dots.njk', 'empty.njk', f.p('a/top.njk'),
    '../outside.njk', '/top.njk', 'missing.njk', 'top.njk\0',
  ]) {
    const expected = outcome(() => nj.render(name))
    assert.deepEqual(outcome(() => single.renderTemplate(name, {})), expected, 'single ' + name)
    assert.deepEqual(outcome(() => multi.renderTemplate(name, {})), expected, 'multi ' + name)
    let actual
    try {
      actual = { ok: true, value: await multi.renderTemplateAsync(name, {}) }
    } catch {
      actual = { ok: false }
    }
    assert.deepEqual(actual, expected, 'async ' + name)
  }
  assert.equal(multi.renderTemplate('only.njk', {}), nj.render('only.njk'))
  assert.equal(runjucks.configure([f.b, f.a]).renderTemplate('top.njk', {}), 'B')
  assert.throws(() => new nunjucks.Environment(new nunjucks.FileSystemLoader([])).render('top.njk'), /template not found/)
  assert.throws(() => runjucks.configure([]).renderTemplate('top.njk', {}), /template not found/)
});

test('missing multi-root directories can appear later as symlinks', (t) => {
  const f = fixture(t, { 'a/x.njk': 'LATE A', 'b/x.njk': 'B' })
  const roots = [f.p('late'), f.b]
  const env = runjucks.configure(roots)
  let engine
  const app = {
    get: (key) => key === 'views' ? roots : undefined,
    engine: (_ext, fn) => { engine = fn },
  }
  const expressEnv = expressEngine(app)
  assert.equal(env.renderTemplate('x.njk', {}), 'B')
  assert.equal(expressEnv.renderTemplate('x.njk', {}), 'B')
  if (process.platform !== 'win32') fs.symlinkSync(f.a, f.p('late'), 'dir')
  else fs.symlinkSync(f.a, f.p('late'), 'junction')
  const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(roots))
  assert.equal(nj.render('x.njk'), 'LATE A')
  assert.equal(env.renderTemplate('x.njk', {}), 'LATE A')
  assert.equal(expressEnv.renderTemplate('x.njk', {}), 'LATE A')
  assert.equal(typeof engine, 'function')
});

test('root aliases work while file and directory symlink escapes remain blocked', (t) => {
  const f = fixture(t, {
    'a/real/page.njk': 'PAGE[{% include "./sib.njk" %}]',
    'a/real/sib.njk': 'REAL',
    'a/sib.njk': 'ALIAS',
    'a-other/secret.njk': 'SECRET',
  })
  const type = process.platform === 'win32' ? 'junction' : 'dir'
  fs.symlinkSync(f.a, f.p('root-alias'), type)
  fs.symlinkSync(f.p('a-other'), f.p('a/outside'), type)
  fs.symlinkSync(f.p('a/real/page.njk'), f.p('a/page.njk'))
  fs.symlinkSync(f.p('a/missing'), f.p('a/broken.njk'))

  const alias = f.p('root-alias')
  const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader([alias, f.b]))
  const envs = [filesystemEnv(alias), runjucks.configure([alias, f.a, f.b])]
  for (const env of envs) {
    assert.equal(env.renderTemplate(path.join(alias, 'page.njk'), {}), nj.render(path.join(alias, 'page.njk')))
    assert.equal(env.renderTemplate('page.njk', {}), 'PAGE[ALIAS]')
    for (const name of [
      'outside/secret.njk', '../a-other/secret.njk', f.p('a-other/secret.njk'),
      'broken.njk', 'page.njk\0',
    ]) {
      assert.throws(() => env.renderTemplate(name, {}), undefined, name)
    }
  }
});

test('empty search path defaults to the working directory like Nunjucks', (t) => {
  const f = fixture(t, { 'a/cwd.njk': 'CWD' })
  const previous = process.cwd()
  process.chdir(f.a)
  try {
    const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(''))
    assert.equal(runjucks.configure('').renderTemplate('cwd.njk', {}), nj.render('cwd.njk'))
    assert.equal(filesystemEnv('').renderTemplate('cwd.njk', {}), 'CWD')
    assert.equal(runjucks.configure(['', f.b]).renderTemplate('cwd.njk', {}), 'CWD')
  } finally {
    process.chdir(previous)
  }
});

test('backslash handling follows single-root Nunjucks and existing multi-root normalization', (t) => {
  const f = fixture(t, { 'a/sub/x.njk': 'NESTED', 'outside.njk': 'OUTSIDE' })
  if (process.platform !== 'win32') f.write('a/sub\\x.njk', 'LITERAL')
  const single = filesystemEnv(f.a)
  const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(f.a))
  assert.equal(single.renderTemplate('sub\\x.njk', {}), nj.render('sub\\x.njk'))
  const multi = runjucks.configure([f.a, f.b])
  assert.equal(multi.renderTemplate('sub\\x.njk', {}), 'NESTED')
  assert.throws(() => multi.renderTemplate('..\\outside.njk', {}), /template not found/)
});

test('filesystem changes, deletion, and priority changes refresh sync and async renders', async (t) => {
  const f = fixture(t, {
    'b/main.njk': 'OLD {% include "child.njk" %}',
    'b/child.njk': 'child1',
  })
  for (const noCache of [false, true]) {
    f.write('b/main.njk', 'OLD {% include "child.njk" %}')
    f.write('b/child.njk', 'child1')
    fs.rmSync(f.p('a/child.njk'), { force: true })
    const env = runjucks.configure([f.a, f.b], { noCache })
    const loader = new nunjucks.FileSystemLoader([f.a, f.b], { noCache: true })
    const nj = new nunjucks.Environment(loader)
    assert.equal(env.renderTemplate('main.njk', {}), nj.render('main.njk'))
    const compiled = env.getTemplate('main.njk')

    f.write('a/child.njk', 'child2')
    assert.equal(env.renderTemplate('main.njk', {}), 'OLD child2')
    assert.equal(await env.renderTemplateAsync('main.njk', {}), nj.render('main.njk'))

    f.write('b/replacement.njk', '{% if %}')
    fs.renameSync(f.p('b/replacement.njk'), f.p('b/main.njk'))
    assert.throws(() => env.renderTemplate('main.njk', {}))
    f.write('b/main.njk', 'NEW {% include "child.njk" %}')
    assert.equal(compiled.render({}), 'NEW child2')

    fs.rmSync(f.p('a/child.njk'))
    fs.rmSync(f.p('b/child.njk'))
    assert.throws(() => env.renderTemplate('main.njk', {}), /template not found/)
  }
});

test('switching loaders invalidates named templates and failed root changes preserve loader', async (t) => {
  const f = fixture(t, { 'a/x.njk': 'DISK' })
  const env = new Environment()
  env.setTemplateMap({ 'x.njk': 'STATIC', 'dynamic.njk': '{{ v }}' })
  assert.equal(env.renderTemplate('x.njk', {}), 'STATIC')
  assert.equal(env.renderTemplate('dynamic.njk', { v: 1 }), '1')

  env.setLoaderRoot(f.a)
  assert.equal(env.renderTemplate('x.njk', {}), 'DISK')
  assert.throws(() => env.renderTemplate('dynamic.njk', {}), /template not found/)
  assert.throws(() => env.setLoaderRoot(f.p('missing')), /cannot access root/)
  assert.equal(env.renderTemplate('x.njk', {}), 'DISK')

  env.setLoaderCallback(() => ({ src: 'CALLBACK', noCache: true }))
  assert.equal(await env.renderTemplateAsync('x.njk', {}), 'CALLBACK')

  env.setTemplateMap({ 'x.njk': 'MAP {{ v }}' })
  assert.equal(env.renderTemplate('x.njk', {}), 'MAP ')
  env.setTemplateMap({})
  env.invalidateCache()
  assert.throws(() => env.renderTemplate('x.njk', {}), /template not found/)
});

function nunjucksCustom(getSource) {
  const loader = new nunjucks.Loader()
  loader.getSource = getSource
  return new nunjucks.Environment(loader)
}

test('custom loader missing values, empty sources, and thrown errors', async () => {
  for (const Entry of [Environment, require('../index.js').Environment]) {
    for (const missing of [null, undefined]) {
      const env = new Entry()
      env.setLoaderCallback(() => missing)
      const nj = nunjucksCustom(() => missing)
      assert.throws(() => nj.render('missing'), /template not found: missing/)
      assert.throws(() => env.renderTemplate('missing', {}), /template not found: missing/)
      await assert.rejects(env.renderTemplateAsync('missing', {}), /template not found: missing/)
      assert.equal(env.renderString('{% include "missing" ignore missing %}', {}), '')
    }

    const env = new Entry()
    for (const source of ['', { src: '' }]) {
      env.setLoaderCallback(() => source)
      assert.equal(env.renderTemplate('empty', {}), '')
    }
    env.setLoaderCallback(() => { throw new Error('custom loader exploded') })
    const nj = nunjucksCustom(() => { throw new Error('custom loader exploded') })
    assert.throws(() => nj.render('x'), /custom loader exploded/)
    assert.throws(() => env.renderTemplate('x', {}), /custom loader exploded/)

    for (const invalid of [42, false, {}, { src: null }, { src: 3 }, []]) {
      env.setLoaderCallback(() => invalid)
      assert.throws(() => env.renderTemplate('x', {}), /loader callback must return/)
    }
  }
});

test('custom loader path metadata anchors relative includes, extends, and imports', async (t) => {
  const f = fixture(t)
  const sources = {
    main: { src: '{% include "./child" %}|{% import "./lib" as lib %}{{ lib.value() }}', path: 'virtual/deep/main' },
    'virtual/deep/child': '{% include "../child" %}',
    'virtual/child': 'CHILD',
    'virtual/deep/lib': '{% macro value() %}LIB{% endmacro %}',
    inherit: { src: '{% extends "./base" %}', path: 'virtual/inherit' },
    'virtual/base': 'BASE',
  }
  const env = new Environment()
  env.setLoaderCallback((name) => sources[name])
  const absolute = nunjucksCustom((name) => {
    const key = path.isAbsolute(name) ? path.relative(f.dir, name).split(path.sep).join('/') : name
    const value = sources[key]
    if (value == null) return null
    return typeof value === 'string'
      ? { src: value, path: path.join(f.dir, key), noCache: true }
      : { ...value, path: path.join(f.dir, value.path), noCache: true }
  })
  assert.equal(env.renderTemplate('main', {}), absolute.render('main'))
  assert.equal(env.renderTemplate('main', {}), 'CHILD|LIB')
  assert.equal(await env.renderTemplateAsync('inherit', {}), absolute.render('inherit'))
});

test('custom loader metadata changes do not leave stale relative anchors', () => {
  const env = new Environment()
  let mode = 'relative'
  env.setLoaderCallback((name) => {
    if (name === 'logical/main') {
      if (mode === 'missing') return undefined
      if (mode === 'plain') return '{% include "./child" %}'
      return { src: '{% include "./child" %}', path: 'other/main' }
    }
    return name
  })
  assert.equal(env.renderTemplate('logical/main', {}), 'other/child')
  mode = 'plain'
  assert.equal(env.renderTemplate('logical/main', {}), 'logical/child')
  mode = 'relative'
  assert.equal(env.renderTemplate('logical/main', {}), 'other/child')
  mode = 'missing'
  assert.throws(() => env.renderTemplate('logical/main', {}), /template not found/)
});

test('per-source noCache and cached Nunjucks loaders never make Runjucks serve stale sources', async () => {
  let version = 'v1'
  let calls = 0
  const getSource = (name) => {
    calls++
    return { src: version, path: name, noCache: name === 'uncached' }
  }
  const env = new Environment()
  env.setLoaderCallback(getSource)
  const nj = nunjucksCustom(getSource)
  assert.equal(nj.render('cached'), 'v1')
  assert.equal(env.renderTemplate('cached', {}), 'v1')
  version = 'v2'
  assert.equal(nj.render('cached'), 'v1')
  assert.equal(nj.render('uncached'), 'v2')
  assert.equal(env.renderTemplate('cached', {}), 'v2')
  assert.equal(await env.renderTemplateAsync('uncached', {}), 'v2')
  nj.invalidateCache()
  assert.equal(nj.render('cached'), 'v2')
  const before = calls
  env.renderTemplate('uncached', {})
  env.renderTemplate('uncached', {})
  assert.equal(calls - before, 2)
});

test('Express maps secondary roots, dot-prefixed filenames, and symlink aliases', (t) => {
  const f = fixture(t, {
    'a/common.njk': 'A',
    'b/..hidden.njk': 'B HIDDEN',
    'b/sub/page.njk': 'B PAGE',
  })
  const alias = f.p('alias')
  fs.symlinkSync(f.a, alias, process.platform === 'win32' ? 'junction' : 'dir')

  function render(views, appViews, file) {
    let engine
    const app = {
      get(key) { return key === 'views' ? appViews : undefined },
      engine(_ext, fn) { engine = fn },
    }
    expressEngine(app, views === undefined ? {} : { views })
    let result
    engine(file, {}, (err, html) => { result = err ? { error: err.message } : { html } })
    return result
  }

  assert.deepEqual(render(undefined, [f.a, f.b], f.p('b/..hidden.njk')), { html: 'B HIDDEN' })
  assert.deepEqual(render(alias, alias, f.p('a/common.njk')), { html: 'A' })
  assert.deepEqual(render(f.a, f.a, path.join(alias, 'common.njk')), { html: 'A' })
  assert.deepEqual(render(f.b, f.a, f.p('b/sub/page.njk')), { html: 'B PAGE' })
  assert.ok(render(f.a, f.a, f.p('b/sub/page.njk')).error)
});

function response(body, status = 200, statusText = '') {
  return new Response(body, { status, statusText })
}

test('fetchTemplateMap resolves relative URLs and forwards custom fetch options', async (t) => {
  const seen = []
  const server = http.createServer((req, res) => {
    seen.push({ url: req.url, header: req.headers['x-template-test'] })
    if (req.url === '/redirect') {
      res.writeHead(302, { Location: '/base/final' })
      res.end()
    } else if (req.url === '/missing') {
      res.writeHead(404)
      res.end('missing')
    } else {
      res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' })
      res.end(req.url === '/base/empty' ? '' : 'source ' + req.url)
    }
  })
  server.listen(0, '127.0.0.1')
  t.after(() => new Promise((resolve) => {
    server.close(resolve)
    server.closeAllConnections()
  }))
  await once(server, 'listening')
  const origin = 'http://127.0.0.1:' + server.address().port
  const map = await fetchTemplateMap([
    { name: 'one', url: 'one.njk?x=1' },
    { name: 'parent', url: '../parent.njk' },
    { name: 'redirect', url: '/redirect' },
    { name: 'absolute', url: new URL(origin + '/absolute') },
    { name: 'empty', url: 'empty' },
    { name: 'missing', url: '/missing' },
  ], {
    baseUrl: origin + '/base/',
    fetchOptions: { headers: { 'x-template-test': 'yes' } },
    ignoreMissing: true,
    concurrency: 2,
  })
  assert.deepEqual(map, {
    one: 'source /base/one.njk?x=1',
    parent: 'source /parent.njk',
    redirect: 'source /base/final',
    absolute: 'source /absolute',
    empty: '',
  })
  assert.ok(seen.every((r) => r.header === 'yes'))
});

test('fetchTemplateMap supports empty input and preserves special and duplicate keys', async () => {
  let calls = 0
  const custom = async (url) => {
    calls++
    return response(url)
  }
  assert.deepEqual(await fetchTemplateMap([], { fetch: custom }), {})
  assert.equal(calls, 0)
  const map = await fetchTemplateMap([
    { name: '__proto__', url: 'https://example.test/proto' },
    { name: 'constructor', url: 'https://example.test/constructor' },
    { name: 'dup', url: 'https://example.test/first' },
    { name: 'dup', url: 'https://example.test/second' },
    { name: '', url: 'https://example.test/empty-name' },
  ], { fetch: custom, concurrency: 3 })
  assert.equal(Object.hasOwn(map, '__proto__'), true)
  assert.equal(map.__proto__, 'https://example.test/proto')
  assert.equal(Object.getPrototypeOf(map), Object.prototype)
  assert.equal(map.constructor, 'https://example.test/constructor')
  assert.equal(map.dup, 'https://example.test/second')
  assert.equal(map[''], 'https://example.test/empty-name')
});

test('fetchTemplateMap rejects invalid input before fetching', async () => {
  let calls = 0
  const custom = async () => { calls++; return response('x') }
  await assert.rejects(fetchTemplateMap([
    { name: 'ok', url: 'https://example.test/ok' },
    null,
  ], { fetch: custom }), TypeError)
  await assert.rejects(fetchTemplateMap(null), TypeError)
  await assert.rejects(fetchTemplateMap([
    { name: 'bad', url: 'http://[invalid' },
  ], { fetch: custom, baseUrl: 'https://example.test/' }), TypeError)
  for (const concurrency of [0, -1, 1.5, NaN, Infinity]) {
    await assert.rejects(fetchTemplateMap([], { concurrency }), TypeError)
  }
  await assert.rejects(fetchTemplateMap([], { fetch: 1 }), TypeError)
  assert.equal(calls, 0)
});

test('fetchTemplateMap reports HTTP failures and only ignores explicitly allowed missing responses', async () => {
  let cancelled = 0
  const custom = async () => ({
    ok: false,
    status: 503,
    statusText: 'Service Unavailable',
    body: { cancel() { cancelled++; return Promise.reject(new Error('cancel failed')) } },
  })
  await assert.rejects(
    fetchTemplateMap([{ name: 'x', url: 'https://example.test/x' }], { fetch: custom, ignoreMissing: true }),
    (err) => {
      assert.match(err.message, /HTTP 503 Service Unavailable/)
      assert.equal(err.status, 503)
      assert.equal(err.url, 'https://example.test/x')
      return true
    },
  )
  assert.equal(cancelled, 1)
  await assert.rejects(
    fetchTemplateMap([{ name: 'x', url: 'x' }], { fetch: async () => response('', 404) }),
    /HTTP 404/,
  )
  assert.deepEqual(
    await fetchTemplateMap([{ name: 'x', url: 'x' }], { fetch: async () => response('', 410), ignoreMissing: true }),
    {},
  )
  await assert.rejects(
    fetchTemplateMap([{ name: 'x', url: 'x' }], {
      fetch: async () => ({ ok: true, text: async () => { throw new Error('body failed') } }),
    }),
    /body failed/,
  )
});

test('fetchTemplateMap bounds concurrency and returns results in input order', async () => {
  let active = 0
  let max = 0
  const entries = Array.from({ length: 8 }, (_, i) => ({ name: String(i), url: String(i) }))
  const map = await fetchTemplateMap(entries, {
    concurrency: 3,
    fetch: async (url) => {
      active++
      max = Math.max(max, active)
      await new Promise((resolve) => setTimeout(resolve, (8 - Number(url)) % 3))
      active--
      return response('T' + url)
    },
  })
  assert.equal(max, 3)
  assert.equal(active, 0)
  assert.deepEqual(Object.keys(map), entries.map((e) => e.name))
  assert.equal(map['7'], 'T7')
});

test('fetchTemplateMap aborts concurrent requests after a failure and honors caller cancellation', async () => {
  const started = []
  let aborted = false
  const original = new Error('network failure')
  await assert.rejects(fetchTemplateMap([
    { name: 'pending', url: 'pending' },
    { name: 'fail', url: 'fail' },
    { name: 'later', url: 'later' },
  ], {
    concurrency: 2,
    fetch: async (url, init) => {
      started.push(url)
      if (url === 'fail') throw original
      return await new Promise((_resolve, reject) => {
        init.signal.addEventListener('abort', () => {
          aborted = true
          reject(init.signal.reason)
        }, { once: true })
      })
    },
  }), (err) => err === original)
  assert.equal(aborted, true)
  assert.deepEqual(started, ['pending', 'fail'])

  const controller = new AbortController()
  controller.abort(new Error('caller cancelled'))
  let calls = 0
  await assert.rejects(fetchTemplateMap([{ name: 'x', url: 'x' }], {
    fetchOptions: { signal: controller.signal },
    fetch: async () => { calls++; return response('x') },
  }), /caller cancelled/)
  assert.equal(calls, 0)

  const during = new AbortController()
  await assert.rejects(fetchTemplateMap([{ name: 'x', url: 'x' }], {
    fetchOptions: { signal: during.signal },
    fetch: async (_url, init) => {
      during.abort(new Error('cancelled during fetch'))
      init.signal.throwIfAborted()
      return response('unreachable')
    },
  }), /cancelled during fetch/)
});
