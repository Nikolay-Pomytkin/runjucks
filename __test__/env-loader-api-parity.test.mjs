// Environment loader argument and Environment API parity with nunjucks@3.2.4.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { createRequire } from 'node:module'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

const require = createRequire(import.meta.url)

function tmpdir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rj-env-loader-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}

function write(dir, name, content) {
  const file = path.join(dir, name)
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, content)
}

function outcome(fn) {
  try {
    return { value: fn() }
  } catch (err) {
    return { error: String(err && err.message ? err.message : err).split('\n').filter(Boolean).pop().replace(/^GenericFailure, (Error|TypeError): /, '') }
  }
}

function cbOutcome(fn) {
  return new Promise((resolve) => {
    try {
      fn((err, res) => resolve(err ? { error: String(err.message).split('\n').filter(Boolean).pop().replace(/^GenericFailure, (Error|TypeError): /, '') } : { value: res }))
    } catch (err) {
      resolve({ thrown: String(err.message).split('\n').filter(Boolean).pop() })
    }
  })
}

test('new Environment() and null/undefined loaders default to FileSystemLoader("views")', (t) => {
  const dir = tmpdir(t)
  write(dir, 'views/v.njk', 'V')
  write(dir, 't.njk', 'T')
  const cwd = process.cwd()
  process.chdir(dir)
  t.after(() => process.chdir(cwd))
  for (const args of [[], [null], [undefined]]) {
    const n = new nunjucks.Environment(...args)
    const r = new runjucks.Environment(...args)
    assert.deepEqual(r.loaders.map((l) => [l.constructor.name, l.searchPaths]), n.loaders.map((l) => [l.constructor.name, l.searchPaths]))
    assert.equal(r.render('v.njk'), n.render('v.njk'))
    assert.deepEqual(outcome(() => r.render('t.njk')), outcome(() => n.render('t.njk')))
  }
  assert.equal(new runjucks.Environment([]).loaders.length, 0)
  assert.deepEqual(outcome(() => new runjucks.Environment([]).render('v.njk')), outcome(() => new nunjucks.Environment([]).render('v.njk')))
})

test('FileSystemLoader searchPaths, arrays, noCache and caching match Nunjucks', (t) => {
  const dir = tmpdir(t)
  write(dir, 'a/x.njk', 'A-x')
  write(dir, 'b/x.njk', 'B-x')
  write(dir, 'b/y.njk', 'B-y')
  write(dir, 'a/sub/rel.njk', '{% include "./x.njk" %}|{% include "../x.njk" %}')
  write(dir, 'a/sub/x.njk', 'A-sub-x')
  const A = path.join(dir, 'a')
  const B = path.join(dir, 'b')
  const cases = [
    (lib) => new lib.Environment(new lib.FileSystemLoader(A)).render('x.njk'),
    (lib) => new lib.Environment(new lib.FileSystemLoader([B, A])).render('x.njk'),
    (lib) => new lib.Environment([new lib.FileSystemLoader(B), new lib.FileSystemLoader(A)]).render('x.njk'),
    (lib) => new lib.Environment([new lib.FileSystemLoader(A), new lib.FileSystemLoader(B)]).render('y.njk'),
    (lib) => new lib.Environment(new lib.FileSystemLoader(A)).render('sub/rel.njk'),
    (lib) => new lib.Environment([new lib.FileSystemLoader(B), new lib.FileSystemLoader(A)]).render('sub/rel.njk'),
    (lib) => new lib.Environment(new lib.FileSystemLoader(A)).render('missing.njk'),
    (lib) => new lib.Environment(new lib.FileSystemLoader(path.join(dir, 'nope'))).render('x.njk'),
    (lib) => new lib.FileSystemLoader().searchPaths,
    (lib) => new lib.FileSystemLoader(['a/', './b']).searchPaths,
    (lib) => new lib.FileSystemLoader(A) instanceof lib.Loader,
  ]
  for (const fn of cases) assert.deepEqual(outcome(() => fn(runjucks)), outcome(() => fn(nunjucks)))

  write(dir, 'a/c.njk', 'one')
  const rf = new runjucks.Environment(new runjucks.FileSystemLoader(A))
  const nf = new nunjucks.Environment(new nunjucks.FileSystemLoader(A))
  assert.equal(rf.render('c.njk'), nf.render('c.njk'))
  write(dir, 'a/c.njk', 'two')
  assert.equal(rf.render('c.njk'), nf.render('c.njk'))
  rf.invalidateCache()
  nf.invalidateCache()
  assert.equal(rf.render('c.njk'), nf.render('c.njk'))
  const rn = new runjucks.Environment(new runjucks.FileSystemLoader(A, { noCache: true }))
  const nn = new nunjucks.Environment(new nunjucks.FileSystemLoader(A, { noCache: true }))
  write(dir, 'a/c.njk', 'three')
  assert.equal(rn.render('c.njk'), nn.render('c.njk'))
  assert.equal(rn.render('c.njk'), 'three')
})

test('custom sync loaders, caching, noCache and update events match Nunjucks', () => {
  const mk = (lib, files, opts = {}) => {
    const calls = []
    const base = opts.plain ? {} : new lib.Loader()
    const loader = Object.assign(base, {
      calls,
      getSource(name) {
        calls.push(name)
        if (!(name in files)) return null
        const out = { src: files[name], noCache: !!opts.noCache }
        if (!opts.pathless) out.path = (opts.prefix ?? '') + name
        return out
      },
    })
    return loader
  }
  for (const opts of [{}, { plain: true }, { pathless: true }, { prefix: '/r/' }, { noCache: true }]) {
    const files = {
      'main.njk': '{% include "./p.njk" %}|{% include "../u.njk" %}|{% include "q.njk" %}|{% extends "./base.njk" %}{% block b %}B{% endblock %}',
      'p.njk': 'P', './p.njk': 'DP', '/r/p.njk': 'RP', '../u.njk': 'U', '/u.njk': 'RU', 'q.njk': 'Q',
      'base.njk': '[{% block b %}{% endblock %}]', './base.njk': 'DB', '/r/base.njk': 'RB',
    }
    const nl = mk(nunjucks, { ...files }, opts)
    const rl = mk(runjucks, { ...files }, opts)
    const n = outcome(() => new nunjucks.Environment(nl).render('main.njk'))
    const r = outcome(() => new runjucks.Environment(rl).render('main.njk'))
    assert.equal('error' in r, 'error' in n, JSON.stringify(opts))
    if (!('error' in n)) assert.deepEqual(r, n, JSON.stringify(opts))
    if (!('error' in n)) assert.deepEqual([...rl.calls].sort(), [...nl.calls].sort(), 'loader calls ' + JSON.stringify(opts))
  }

  // caching
  for (const noCache of [false, true]) {
    const mkCount = () => {
      let n = 0
      return { get n() { return n }, getSource(name) { n++; return { src: 'v' + n, path: name, noCache } } }
    }
    const nc = mkCount()
    const rc = mkCount()
    const ne = new nunjucks.Environment(nc)
    const re = new runjucks.Environment(rc)
    assert.equal(re.render('a'), ne.render('a'))
    assert.equal(re.render('a'), ne.render('a'))
    assert.equal(rc.n, nc.n)
    re.invalidateCache()
    ne.invalidateCache()
    assert.equal(re.render('a'), ne.render('a'))
    assert.equal(rc.n, nc.n)
  }

  class NL extends nunjucks.Loader { constructor() { super(); this.n = 0 } getSource() { this.n++; return { src: 'v' + this.n, path: 'p' } } }
  class RL extends runjucks.Loader { constructor() { super(); this.n = 0 } getSource() { this.n++; return { src: 'v' + this.n, path: 'p' } } }
  const nl = new NL()
  const rl = new RL()
  const ne = new nunjucks.Environment(nl)
  const re = new runjucks.Environment(rl)
  const nevents = []
  const revents = []
  ne.on('update', (name, full) => nevents.push([name, full]))
  re.on('update', (name, full) => revents.push([name, full]))
  assert.equal(re.render('x'), ne.render('x'))
  rl.emit('update', 'x', '/full')
  nl.emit('update', 'x', '/full')
  assert.equal(re.render('x'), ne.render('x'))
  assert.equal(re.render('x'), 'v2')
  assert.deepEqual(revents, nevents)
})

test('async loaders match Nunjucks for sync and callback APIs', async () => {
  const files = { 'm.njk': 'M{% include "a.njk" %}|{% extends "b.njk" %}{% block x %}X{% endblock %}', 'a.njk': 'ASYNC', 'b.njk': 'BASE[{% block x %}{% endblock %}]' }
  const mkAsync = (delay) => ({ async: true, getSource(name, cb) { const done = () => cb(null, name in files ? { src: files[name], path: name } : null); if (delay) setTimeout(done, delay); else done() } })
  for (const delay of [0, 5]) {
    for (const name of ['m.njk', 'a.njk']) {
      const n = outcome(() => new nunjucks.Environment(mkAsync(delay)).render(name))
      const r = outcome(() => new runjucks.Environment(mkAsync(delay)).render(name))
      assert.deepEqual(r, n, 'sync render ' + name + ' delay ' + delay)
      const nc = await cbOutcome((cb) => new nunjucks.Environment(mkAsync(delay)).render(name, {}, cb))
      const rc = await cbOutcome((cb) => new runjucks.Environment(mkAsync(delay)).render(name, {}, cb))
      assert.deepEqual(rc, nc, 'cb render ' + name + ' delay ' + delay)
    }
    const src = '{% include "a.njk" %}'
    assert.deepEqual(
      outcome(() => new runjucks.Environment(mkAsync(delay)).renderString(src)),
      outcome(() => new nunjucks.Environment(mkAsync(delay)).renderString(src)),
    )
    assert.deepEqual(
      await cbOutcome((cb) => new runjucks.Environment(mkAsync(delay)).renderString(src, {}, cb)),
      await cbOutcome((cb) => new nunjucks.Environment(mkAsync(delay)).renderString(src, {}, cb)),
    )
  }
  const errLoader = () => ({ async: true, getSource(name, cb) { setTimeout(() => cb(new Error('loadfail')), 2) } })
  const ne = await cbOutcome((cb) => new nunjucks.Environment(errLoader()).render('a.njk', {}, cb))
  const re = await cbOutcome((cb) => new runjucks.Environment(errLoader()).render('a.njk', {}, cb))
  assert.equal(Boolean(re.error), Boolean(ne.error))
  assert.match(re.error, /loadfail/)

  // callback rendering with an async loader also runs custom filters and globals
  const withFns = (lib) => {
    const env = new lib.Environment(mkAsync(3))
    env.addFilter('ex', (v) => v + '!')
    env.addGlobal('g', () => 'G')
    return env
  }
  assert.deepEqual(
    await cbOutcome((cb) => withFns(runjucks).renderString('{{ "a"|ex }}{{ g() }}{% include "a.njk" %}', {}, cb)),
    await cbOutcome((cb) => withFns(nunjucks).renderString('{{ "a"|ex }}{{ g() }}{% include "a.njk" %}', {}, cb)),
  )
})

test('getTemplate with parentName, ignoreMissing and callbacks matches Nunjucks', async (t) => {
  const dir = tmpdir(t)
  write(dir, 'a/sub/x.njk', 'SX')
  const A = path.join(dir, 'a')
  const cwd = process.cwd()
  process.chdir(dir)
  t.after(() => process.chdir(cwd))
  const mk = (lib) => new lib.Environment(new lib.FileSystemLoader(A))
  assert.deepEqual(
    outcome(() => runjucks && mk(runjucks).getTemplate('./x.njk', false, 'sub/rel.njk').render()),
    outcome(() => mk(nunjucks).getTemplate('./x.njk', false, 'sub/rel.njk').render()),
  )
  assert.equal(mk(runjucks).getTemplate('sub/x.njk').render(), 'SX')
  assert.equal(mk(runjucks).getTemplate('sub/x.njk').path, mk(nunjucks).getTemplate('sub/x.njk').path)
  assert.equal(new runjucks.Environment([]).getTemplate('zz', false, null, true).render(), '')
  assert.deepEqual(outcome(() => new runjucks.Environment([]).getTemplate('zz')), outcome(() => new nunjucks.Environment([]).getTemplate('zz')))
  const got = await new Promise((resolve) => mk(runjucks).getTemplate('sub/x.njk', (err, tmpl) => resolve(err ? err.message : tmpl.render())))
  assert.equal(got, 'SX')
  const missing = await new Promise((resolve) => mk(runjucks).getTemplate('nope', (err) => resolve(err && err.message)))
  assert.match(missing, /template not found: nope/)
})

test('Environment filter, global, test and extension API matches Nunjucks', () => {
  for (const lib of [nunjucks, runjucks]) {
    const e = new lib.Environment()
    const f = (x) => 'F' + x
    assert.equal(e.addFilter('f1', f), e)
    assert.equal(e.getFilter('f1'), f)
    assert.throws(() => e.getFilter('nope'), /filter not found: nope/)
    assert.equal(typeof e.getFilter('upper'), 'function')
    assert.equal(e.getFilter('upper')('ab'), 'AB')
    assert.equal(e.getFilter('upper'), e.getFilter('upper'))
    e.addFilter('f1', (x) => 'G' + x)
    assert.equal(e.renderString('{{ "a"|f1 }}'), 'Ga')

    assert.equal(e.addGlobal('g1', 5), e)
    assert.equal(e.getGlobal('g1'), 5)
    assert.throws(() => e.getGlobal('nope'), /global not found: nope/)
    assert.deepEqual(e.getGlobal('range')(3), [0, 1, 2])
    const obj = { a: 1 }
    e.addGlobal('o', obj)
    assert.equal(e.getGlobal('o'), obj)
    e.addGlobal('u', undefined)
    assert.throws(() => e.getGlobal('u'), /global not found: u/)

    assert.equal(e.addTest('t1', () => true), e)
    assert.equal(typeof e.getTest('t1'), 'function')
    assert.equal(e.getTest('odd')(3), true)
    assert.throws(() => e.getTest('nope'), /test not found: nope/)
  }
  const e = new runjucks.Environment()
  const ext = { tags: ['foo'], process() { return null } }
  assert.equal(e.addExtension('foo', ext), e)
  assert.equal(e.getExtension('foo'), ext)
  assert.equal(e.hasExtension('foo'), true)
  assert.equal(e.removeExtension('foo'), undefined)
  assert.equal(e.hasExtension('foo'), false)
  assert.equal(e.getExtension('foo'), undefined)
  assert.equal(e.removeExtension('nope'), undefined)

  // declarative extension API keeps returning descriptors
  const d = new runjucks.Environment()
  d.addExtension('decl', ['bar'], null, () => 'x')
  assert.equal(d.getExtension('decl').name, 'decl')
  assert.equal(d.removeExtension('decl'), true)
})

test('async filters registered with addFilter(name, fn, true) work in sync and callback renders', async () => {
  const mk = (lib) => {
    const e = new lib.Environment()
    e.addFilter('later', (v, cb) => cb(null, v + '!'), true)
    return e
  }
  assert.equal(mk(runjucks).renderString('{{ "a"|later }}'), mk(nunjucks).renderString('{{ "a"|later }}'))
  assert.deepEqual(
    await cbOutcome((cb) => mk(runjucks).renderString('{{ "a"|later }}', {}, cb)),
    await cbOutcome((cb) => mk(nunjucks).renderString('{{ "a"|later }}', {}, cb)),
  )
})

test('configure records opts and defaults to the current directory', (t) => {
  const dir = tmpdir(t)
  write(dir, 't.njk', 'T')
  const cwd = process.cwd()
  process.chdir(dir)
  t.after(() => {
    process.chdir(cwd)
    runjucks.reset()
    nunjucks.reset()
  })
  assert.equal(runjucks.configure().render('t.njk'), 'T')
  assert.deepEqual(runjucks.configure({ dev: true }).opts, nunjucks.configure({ dev: true }).opts)
  assert.deepEqual(new runjucks.Environment(null, { autoescape: false, trimBlocks: true }).opts, new nunjucks.Environment(null, { autoescape: false, trimBlocks: true }).opts)
})

test('configure exposes loaders and configure paths match Nunjucks lookup', (t) => {
  const dir = tmpdir(t)
  write(dir, 't.njk', 'T')
  write(dir, 'a/x.njk', 'A')
  const cwd = process.cwd()
  process.chdir(dir)
  t.after(() => {
    process.chdir(cwd)
    runjucks.reset()
    nunjucks.reset()
  })
  for (const p of [undefined, '', '.', 'a', ['a'], []]) {
    const n = p === undefined ? nunjucks.configure() : nunjucks.configure(p)
    const r = p === undefined ? runjucks.configure() : runjucks.configure(p)
    assert.deepEqual(
      r.loaders.map((l) => l.searchPaths ?? null),
      n.loaders.map((l) => l.searchPaths ?? null),
      'loaders for ' + JSON.stringify(p),
    )
  }
  assert.deepEqual(outcome(() => runjucks.configure('missing-dir').render('t.njk')).error !== undefined, true)
})

test('async loader errors and Template.render callbacks match Nunjucks', async () => {
  const files = { 'm.njk': 'M{% include "a.njk" %}', 'a.njk': 'ASYNC' }
  const mk = (delay) => ({ async: true, getSource(name, cb) { const done = () => cb(null, name in files ? { src: files[name], path: name } : null); if (delay) setTimeout(done, delay); else done() } })
  const errLoader = () => ({ async: true, getSource(name, cb) { setTimeout(() => cb(new Error('loadfail')), 2) } })
  const ne = await cbOutcome((cb) => new nunjucks.Environment(errLoader()).render('a.njk', {}, cb))
  const re = await cbOutcome((cb) => new runjucks.Environment(errLoader()).render('a.njk', {}, cb))
  assert.deepEqual(re, ne)

  for (const delay of [0, 5]) {
    const renderTmpl = (lib) => new Promise((resolve) => {
      new lib.Environment(mk(delay)).getTemplate('m.njk', (err, tmpl) => {
        if (err) return resolve({ error: err.message })
        tmpl.render({}, (e, html) => resolve(e ? { error: e.message } : { value: html }))
      })
    })
    assert.deepEqual(await renderTmpl(runjucks), await renderTmpl(nunjucks), 'template callback delay ' + delay)
  }
})

test('relative references to same-named templates in different directories are not cycles', () => {
  const files = { main: 'A{% include "./sub/main" %}', '/v/sub/main': 'B{% include "./sub/main" %}', '/v/sub/sub/main': 'C' }
  const mk = (lib) => Object.assign(new lib.Loader(), { getSource(name) { return name in files ? { src: files[name], path: name.startsWith('/') ? name : '/v/' + name } : null } })
  assert.equal(new runjucks.Environment(mk(runjucks)).render('main'), new nunjucks.Environment(mk(nunjucks)).render('main'))
  assert.equal(new runjucks.Environment(mk(runjucks)).render('main'), 'ABC')
})

test('builtin filter getters return native values', () => {
  const n = new nunjucks.Environment()
  const r = new runjucks.Environment()
  assert.equal(r.getFilter('length')([1, 2]), n.getFilter('length')([1, 2]))
  assert.deepEqual(r.getFilter('list')('ab'), n.getFilter('list')('ab'))
  assert.equal(r.getFilter('safe')('<b>').val, n.getFilter('safe')('<b>').val)
})

test('async loaders preserve tests, renderString paths, and deferred async filters in callbacks', async () => {
  const files = { '/v/child': 'CHILD' }
  const mk = (lib) => Object.assign(new lib.Loader(), { async: true, getSource(name, cb) { setTimeout(() => cb(null, name in files ? { src: files[name], path: name } : null), 3) } })
  const withTest = (lib) => {
    const env = new lib.Environment(mk(lib))
    env.addTest('custom', (v) => v === 42)
    return env
  }
  assert.deepEqual(
    await cbOutcome((cb) => withTest(runjucks).renderString('{{ 42 is custom }}', {}, cb)),
    await cbOutcome((cb) => withTest(nunjucks).renderString('{{ 42 is custom }}', {}, cb)),
  )
  assert.deepEqual(
    await cbOutcome((cb) => new runjucks.Environment(mk(runjucks)).renderString('{% include "./child" %}', {}, { path: '/v/main' }, cb)),
    await cbOutcome((cb) => new nunjucks.Environment(mk(nunjucks)).renderString('{% include "./child" %}', {}, { path: '/v/main' }, cb)),
  )
  const deferred = (lib) => {
    const env = new lib.Environment()
    env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 5), true)
    return env
  }
  assert.deepEqual(
    await cbOutcome((cb) => deferred(runjucks).renderString('{{ "a"|later }}', {}, cb)),
    await cbOutcome((cb) => deferred(nunjucks).renderString('{{ "a"|later }}', {}, cb)),
  )
  assert.equal(deferred(runjucks).renderString('{{ "a"|later }}'), deferred(nunjucks).renderString('{{ "a"|later }}'))
  const immediate = (lib) => {
    const env = new lib.Environment(mk(lib))
    env.addFilter('later', (v, cb) => cb(null, v + '!'), true)
    return env
  }
  assert.deepEqual(
    await cbOutcome((cb) => immediate(runjucks).renderString('{{ "a"|later }}', {}, cb)),
    await cbOutcome((cb) => immediate(nunjucks).renderString('{{ "a"|later }}', {}, cb)),
  )
})

test('nested relative includes keep each frame path', () => {
  const files = { main: 'A{% include "./sub/main" %}Z', '/v/sub/main': 'B{% include "./sub/main" %}{% include "./other" %}', '/v/sub/sub/main': 'C', '/v/sub/other': 'OUTER', '/v/sub/sub/other': 'INNER' }
  const mk = (lib) => Object.assign(new lib.Loader(), { getSource(name) { return name in files ? { src: files[name], path: name.startsWith('/') ? name : '/v/' + name } : null } })
  assert.equal(new runjucks.Environment(mk(runjucks)).render('main'), 'ABCOUTERZ')
  assert.equal(new nunjucks.Environment(mk(nunjucks)).render('main'), 'ABCOUTERZ')
})

test('callback rendering keeps template paths, compiled templates, extensions, and native loaders', async () => {
  const files = { '/v/main': 'M{% include "./child" %}', '/v/child': 'CHILD' }
  const mk = (lib) => Object.assign(new lib.Loader(), { async: true, getSource(name, cb) { setTimeout(() => cb(null, name in files ? { src: files[name], path: name } : null), 3) } })
  const tmplCb = (lib) => new Promise((resolve) => {
    new lib.Environment(mk(lib)).getTemplate('/v/main', (err, tmpl) => {
      if (err) return resolve({ error: err.message })
      tmpl.render({}, (e, html) => resolve(e ? { error: e.message } : { value: html }))
    })
  })
  assert.deepEqual(await tmplCb(runjucks), await tmplCb(nunjucks))
  const compiled = (lib) => cbOutcome((cb) => lib.compile('{% include "./child" %}', new lib.Environment(mk(lib)), '/v/main').render({}, cb))
  assert.deepEqual(await compiled(runjucks), await compiled(nunjucks))

  const env = new runjucks.Environment(mk(runjucks))
  env.addExtension('ext', ['foo'], null, () => 'FOO')
  assert.equal(env.renderString('{% foo %}'), 'FOO')
  assert.deepEqual(await cbOutcome((cb) => env.renderString('{% foo %}', {}, cb)), { value: 'FOO' })

  const mapped = new runjucks.Environment()
  mapped.setTemplateMap({ main: '{{ "a" | later }}' })
  mapped.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 5), true)
  assert.deepEqual(await cbOutcome((cb) => mapped.render('main', {}, cb)), { value: 'a!' })
})

test('worker callback rendering keeps shared context references', async () => {
  const x = { v: 'VALUE' }
  const ctx = { a: x, b: x, l: [x, x], o: { p: x, q: x } }
  const src = '{{ a.v }}|{{ b.v }}|{{ l[0].v }}{{ l[1].v }}|{{ o.p.v }}{{ o.q.v }}'
  const asyncLoader = (lib) => new lib.Environment({ async: true, getSource(n, cb) { setTimeout(() => cb(null, { src, path: n }), 1) } })
  assert.deepEqual(
    await cbOutcome((cb) => asyncLoader(runjucks).render('t', ctx, cb)),
    await cbOutcome((cb) => asyncLoader(nunjucks).render('t', ctx, cb)),
  )
  const withFilter = (lib) => {
    const env = new lib.Environment(null)
    env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
    return env
  }
  assert.deepEqual(
    await cbOutcome((cb) => withFilter(runjucks).renderString(src, ctx, cb)),
    await cbOutcome((cb) => withFilter(nunjucks).renderString(src, ctx, cb)),
  )
  assert.equal((await cbOutcome((cb) => withFilter(runjucks).renderString(src, ctx, cb))).value, 'VALUE|VALUE|VALUEVALUE|VALUEVALUE')
})

test('worker callback rendering supports async-only tags', async () => {
  const src = '{% asyncEach i in xs %}{{ i }}{% endeach %}|{% asyncAll i in xs %}{{ i }}{% endall %}|{% ifAsync true %}Y{% endif %}'
  const ctx = { xs: [1, 2] }
  const withFilter = (lib) => {
    const env = new lib.Environment(null)
    env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
    return env
  }
  assert.deepEqual(
    await cbOutcome((cb) => withFilter(runjucks).renderString(src, ctx, cb)),
    await cbOutcome((cb) => withFilter(nunjucks).renderString(src, ctx, cb)),
  )
  const asyncLoader = (lib) => new lib.Environment({ async: true, getSource(n, cb) { setTimeout(() => cb(null, { src, path: n }), 1) } })
  assert.deepEqual(
    await cbOutcome((cb) => asyncLoader(runjucks).render('t', ctx, cb)),
    await cbOutcome((cb) => asyncLoader(nunjucks).render('t', ctx, cb)),
  )
  assert.deepEqual(
    await cbOutcome((cb) => withFilter(runjucks).renderString('{% asyncEach i in xs %}{{ i | later }}{% endeach %}', { xs: ['a', 'b'] }, cb)),
    { value: 'a!b!' },
  )
})

test('native-loader getTemplate results render through callbacks with async filters', async (t) => {
  const dir = tmpdir(t)
  write(dir, 'sub/main', 'S{% include "./child" %}|{{ "a" | later }}')
  write(dir, 'sub/child', 'C')
  const setups = {
    setTemplateMap: (e) => e.setTemplateMap({ 'sub/main': 'S{% include "./child" %}|{{ "a" | later }}', 'sub/child': 'C' }),
    setLoaderRoot: (e) => e.setLoaderRoot(dir),
    setLoaderCallback: (e) => e.setLoaderCallback((n) => ({ 'sub/main': 'S{% include "./child" %}|{{ "a" | later }}', 'sub/child': 'C' })[n] ?? null),
  }
  for (const [label, setup] of Object.entries(setups)) {
    const env = new runjucks.Environment(null)
    setup(env)
    env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
    const direct = await cbOutcome((cb) => env.render('sub/main', {}, cb))
    assert.deepEqual(direct, { value: 'SC|a!' }, label)
    assert.deepEqual(await cbOutcome((cb) => env.getTemplate('sub/main').render({}, cb)), direct, label + ' getTemplate')
    assert.deepEqual(await cbOutcome((cb) => env.render(env.getTemplate('sub/main'), {}, cb)), direct, label + ' env.render(template)')
    const viaCb = await new Promise((resolve) => {
      env.getTemplate('sub/main', (err, tmpl) => {
        if (err) return resolve({ error: err.message })
        tmpl.render({}, (e, html) => resolve(e ? { error: e.message } : { value: html }))
      })
    })
    assert.deepEqual(viaCb, direct, label + ' getTemplate callback')
  }
})

test('relative import and extends chains through same-named templates are not cycles', async () => {
  const cases = {
    importGraph: { '/v/main': 'A{% import "./sub/main" as a %}{{ a.x() }}', '/v/sub/main': 'B{% import "./sub/main" as b %}{{ b.x() }}{% macro x() %}X{% endmacro %}', '/v/sub/sub/main': '{% macro x() %}Y{% endmacro %}' },
    extendsGraph: { '/v/main': '{% extends "./sub/main" %}{% block b %}M{% endblock %}', '/v/sub/main': '{% extends "./sub/main" %}{% block b %}S{% endblock %}', '/v/sub/sub/main': '{% block b %}B{% endblock %}' },
  }
  for (const [label, files] of Object.entries(cases)) {
    const mk = (lib) => Object.assign(new lib.Loader(), { getSource(n) { const k = n.startsWith('/') ? n : '/v/' + n; return k in files ? { src: files[k], path: k } : null } })
    const expected = label === 'importGraph' ? 'AX' : 'M'
    assert.equal(new nunjucks.Environment(mk(nunjucks)).render('/v/main'), expected, label)
    assert.equal(new runjucks.Environment(mk(runjucks)).render('/v/main'), expected, label)
    assert.equal(await new runjucks.Environment(mk(runjucks)).getTemplate('/v/main').renderAsync({}), expected, label + ' async')
  }
  const cyc = { '/v/main': '{% extends "b" %}', '/v/b': '{% extends "/v/main" %}' }
  const mk = (lib) => Object.assign(new lib.Loader(), { getSource(n) { const k = n.startsWith('/') ? n : '/v/' + n; return k in cyc ? { src: cyc[k], path: k } : null } })
  assert.throws(() => new runjucks.Environment(mk(runjucks)).render('/v/main'), /circular/)
})

test('worker callback contexts follow native JSON conversion semantics', async () => {
  const safe = runjucks.Environment ? new runjucks.Environment(null).getFilter('safe')('a<b') : null
  const shared = { v: 'V' }
  const ctx = { d: new Date('2025-01-01T00:00:00Z'), o: { toJSON() { return { v: 'VALUE' } } }, a: shared, b: shared, s: safe, n: { s: safe }, u: [undefined, 1] }
  const src = '{{ d }}|{{ o.v }}|{{ a.v }}{{ b.v }}|{{ s }}|{{ n.s }}|{{ u | dump | safe }}'
  const env = new runjucks.Environment(null)
  const sync = env.renderString(src, ctx)
  const expected = new nunjucks.Environment(null, { autoescape: false }).renderString(src, ctx)
  assert.equal(sync, expected)
  assert.deepEqual(await cbOutcome((cb) => env.renderString(src, ctx, cb)), { value: sync })
  env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v), 2), true)
  assert.deepEqual(await cbOutcome((cb) => env.renderString(src, ctx, cb)), { value: sync })
  const cyc = {}
  cyc.self = cyc
  assert.ok((await cbOutcome((cb) => env.renderString('{{ c }}', { c: cyc }, cb))).error)
})

test('filter, test, and global getters return composable Nunjucks values', () => {
  for (const lib of [runjucks, nunjucks]) {
    const env = new lib.Environment(null)
    const x = env.getFilter('safe')('a<b')
    assert.equal(env.renderString('[{{ x }}]', { x }), '[a<b]')
    env.addFilter('safe2', env.getFilter('safe'))
    assert.equal(env.renderString('[{{ "a<b" | safe2 }}]'), '[a<b]')
    env.addGlobal('gx', x)
    assert.equal(env.renderString('[{{ gx }}]'), '[a<b]')
    assert.equal(env.getGlobal('gx'), x)
    const y = env.getFilter('escape')('<')
    assert.equal(env.renderString('[{{ y }}]', { y }), '[&lt;]')

    assert.equal(env.getTest('defined')(undefined), false)
    assert.equal(env.getTest('undefined')(undefined), true)
    assert.equal(env.getTest('callable')(() => {}), true)
    assert.equal(env.getTest('escaped')(x), true)
    assert.equal(env.getTest('escaped')('a'), false)

    const c = env.getGlobal('cycler')('a', 'b')
    assert.equal(c.next() + c.next() + c.next(), 'aba')
    c.reset()
    assert.equal(c.next(), 'a')
    const j = env.getGlobal('joiner')(';')
    assert.equal(j() + '|' + j() + '|' + j(), '|;|;')
  }
})

test('worker callback rendering preserves SafeString globals', async () => {
  const SafeString = require('../node_modules/nunjucks/src/runtime.js').SafeString
  for (const lib of [runjucks, nunjucks]) {
    const env = new lib.Environment(null)
    env.addGlobal('s', new SafeString('<b>'))
    env.addGlobal('n', { s: new SafeString('<i>') })
    const sync = env.renderString('{{ s }}|{{ n.s }}')
    assert.equal(sync, '<b>|<i>')
    env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
    assert.deepEqual(await cbOutcome((cb) => env.renderString('{{ s }}|{{ n.s }}', {}, cb)), { value: sync })
  }
})

test('template objects render with their owning environment in callbacks', async () => {
  for (const lib of [runjucks, nunjucks]) {
    const a = new lib.Environment(null)
    a.addGlobal('g', 'A')
    const b = new lib.Environment(null)
    b.addGlobal('g', 'B')
    b.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
    const t = lib.compile('{{ g }}', a)
    assert.equal(b.render(t, {}), 'A')
    assert.deepEqual(await cbOutcome((cb) => b.render(t, {}, cb)), { value: 'A' })
  }
})

test('native loader templates are dispatched by lookup name, not loader path metadata', async () => {
  const env = new runjucks.Environment(null)
  env.setLoaderCallback((n) => (n === 'main' ? { src: '{{ "a" | later }}', path: '/v/main' } : n === 'sub/child' ? 'C' : null))
  env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
  assert.deepEqual(await cbOutcome((cb) => env.render('main', {}, cb)), { value: 'a!' })
  assert.deepEqual(await cbOutcome((cb) => env.getTemplate('main').render({}, cb)), { value: 'a!' })
  const viaCb = await new Promise((resolve) => {
    env.getTemplate('main', (err, tmpl) => {
      if (err) return resolve({ error: err.message })
      tmpl.render({}, (e, html) => resolve(e ? { error: e.message } : { value: html }))
    })
  })
  assert.deepEqual(viaCb, { value: 'a!' })
  const rel = await new Promise((resolve) => {
    env.getTemplate('./child', false, 'sub/main', false, (err, tmpl) => {
      if (err) return resolve({ error: err.message })
      tmpl.render({}, (e, html) => resolve(e ? { error: e.message } : { value: html }))
    })
  })
  assert.deepEqual(rel, { value: 'C' })
})

test('builtin filter getters preserve undefined operands and ignore later overrides', () => {
  for (const lib of [runjucks, nunjucks]) {
    const env = new lib.Environment(null)
    assert.equal(env.getFilter('default')(undefined, 'F'), 'F')
    assert.equal(env.getFilter('d')(undefined, 'F'), 'F')
    assert.equal(env.getFilter('default')(null, 'F'), null)
    const e2 = new lib.Environment(null)
    const old = e2.getFilter('upper')
    e2.addFilter('upper', (v) => old(v) + '!')
    assert.equal(old('hi'), 'HI')
    assert.equal(e2.renderString('{{ "hi" | upper }}'), 'HI!')
  }
})

test('ignored-missing native templates render empty through worker callbacks', async () => {
  const env = new runjucks.Environment(null)
  env.setTemplateMap({ main: 'M' })
  const t = env.getTemplate('missing', false, null, true)
  assert.equal(t.render({}), '')
  env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
  assert.deepEqual(await cbOutcome((cb) => t.render({}, cb)), { value: '' })
})

test('worker callback rendering honors setAutoescape and template-map snapshots', async () => {
  const later = (v, cb) => setTimeout(() => cb(null, v + '!'), 2)
  for (const [initial, next] of [[false, true], [true, false]]) {
    const env = new runjucks.Environment(null, { autoescape: initial })
    env.setAutoescape(next)
    const sync = env.renderString('{{ x }}', { x: '<b>' })
    env.addFilter('later', later, true)
    assert.deepEqual(await cbOutcome((cb) => env.renderString('{{ x }}', { x: '<b>' }, cb)), { value: sync })
    assert.equal(sync, next ? '&lt;b&gt;' : '<b>')
  }
  const env = new runjucks.Environment(null)
  const map = { main: 'OLD' }
  env.setTemplateMap(map)
  map.main = 'NEW'
  assert.equal(env.render('main'), 'OLD')
  env.addFilter('later', later, true)
  assert.deepEqual(await cbOutcome((cb) => env.render('main', {}, cb)), { value: 'OLD' })
})

test('addAsyncFilter replacement clears callback-style metadata and worker keeps random seed', async () => {
  const env = new runjucks.Environment(null)
  env.addFilter('f', (v, cb) => cb(null, 'OLD'), true)
  env.addAsyncFilter('f', (v) => 'NEW')
  assert.equal(await env.renderStringAsync('{{ "x" | f }}'), 'NEW')
  const cbResult = await Promise.race([
    cbOutcome((cb) => env.renderString('{{ "x" | f }}', {}, cb)),
    new Promise((resolve) => setTimeout(() => resolve({ timeout: true }), 2000)),
  ])
  assert.deepEqual(cbResult, { value: 'NEW' })

  const seeded = new runjucks.Environment(null)
  seeded.setRandomSeed(123)
  const src = '{{ [1,2,3,4,5,6,7,8,9] | random }}{{ [1,2,3,4,5,6,7,8,9] | random }}{{ [1,2,3,4,5,6,7,8,9] | random }}'
  const sync = seeded.renderString(src)
  seeded.addFilter('later', (v, cb) => setTimeout(() => cb(null, v), 2), true)
  assert.deepEqual(await cbOutcome((cb) => seeded.renderString(src, {}, cb)), { value: sync })
  assert.equal(sync, '555')
})
