import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { after, afterEach, before, describe, test } from 'node:test'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
const runjucks = require('../api.js')
const nunjucks = require('nunjucks')

let dir
let root
let second

before(() => {
  dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'runjucks-template-api-')))
  root = path.join(dir, 'views')
  second = path.join(dir, 'shared')
  const files = {
    'part.njk': 'root-part',
    'empty.njk': '',
    'main.njk': 'main:[{{ x }}]',
    'sub/part.njk': 'sub-part',
    'sub/nested/part.njk': 'nested-part',
    'sub/main.njk': '{% include "./part.njk" %}',
    'sub/base.njk': 'base({% block body %}{% endblock %})',
    'sub/macros.njk': '{% macro hello() %}hello from sub{% endmacro %}',
    'sub/bad.njk': 'first line\n{% if true %}unclosed',
    'sub/runtime.njk': '{{ value | unknownFilter }}',
    'dynamic.njk': 'original',
    'views/fallback.njk': 'unused',
  }
  for (const [name, src] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true })
    fs.writeFileSync(path.join(root, name), src)
  }
  fs.mkdirSync(path.join(second, 'other'), { recursive: true })
  fs.writeFileSync(path.join(second, 'other', 'main.njk'), '{% include "./part.njk" %}')
  fs.writeFileSync(path.join(second, 'other', 'part.njk'), 'shared-part')
})

after(() => {
  runjucks.reset()
  nunjucks.reset()
  fs.rmSync(dir, { recursive: true, force: true })
})

afterEach(() => {
  runjucks.reset()
  nunjucks.reset()
})

function pair(opts = {}) {
  const r = runjucks.configure(root, opts)
  const n = nunjucks.configure(root, { ...opts, noCache: true })
  return { r, n }
}

function capture(fn) {
  try {
    return { ok: true, value: fn() }
  } catch (err) {
    return { ok: false, error: err }
  }
}

function compareSync(fn) {
  const { r, n } = pair()
  const actual = fn(runjucks, r)
  const expected = fn(nunjucks, n)
  assert.deepEqual(actual, expected)
  return actual
}

function callbackCall(fn) {
  return new Promise((resolve, reject) => {
    let calls = 0
    let returned = false
    const timer = setTimeout(() => reject(new Error('callback was not called')), 3000)
    try {
      const ret = fn(function (err, result) {
        calls++
        clearTimeout(timer)
        // Give a duplicate callback a chance to run before completing.
        setImmediate(() => {
          try {
            assert.equal(calls, 1)
            assert.equal(returned, true, 'render callback must be asynchronous')
            resolve({ err: err || null, result, ret })
          } catch (e) {
            reject(e)
          }
        })
      })
      returned = true
      assert.ok(ret == null, 'callback rendering should not return a rendered string')
    } catch (err) {
      clearTimeout(timer)
      reject(err)
    }
  })
}

async function compareCallback(fn) {
  const { r, n } = pair()
  const actual = await callbackCall((cb) => fn(runjucks, r, cb))
  const expected = await callbackCall((cb) => fn(nunjucks, n, cb))
  assert.equal(Boolean(actual.err), Boolean(expected.err), String(actual.err || expected.err || ''))
  if (expected.err) {
    assert.ok(actual.err instanceof Error)
    assert.equal(actual.result, undefined)
  } else {
    assert.equal(actual.result, expected.result)
  }
  return actual
}

test('uses Nunjucks 3.2.4 as the reference implementation', () => {
  assert.equal(require('nunjucks/package.json').version, '3.2.4')
})

for (const mode of ['compile', 'constructor']) {
  describe(mode, () => {
    const make = (lib, ...args) =>
      mode === 'compile' ? lib.compile(...args) : new lib.Template(...args)

    test('creates an independent fallback environment when env is omitted, undefined, or null', () => {
      const { r, n } = pair({ autoescape: false })
      for (const env of [r, n]) env.addGlobal('configured', 'yes')
      for (const args of [[], [undefined], [null]]) {
        const src = '{{ configured }}|{{ text }}'
        const actual = make(runjucks, src, ...args).render({ text: '<' })
        const expected = make(nunjucks, src, ...args).render({ text: '<' })
        assert.equal(actual, expected)
        assert.equal(actual, '|&lt;')
      }
    })

    test('fallback environment loads templates from the views directory', () => {
      const cwd = process.cwd()
      try {
        process.chdir(dir)
        const src = '{% include "./part.njk" %}'
        for (const args of [[], [undefined], [null]]) {
          const actual = make(runjucks, src, args[0], path.join(root, 'sub', 'inline.njk'))
          const expected = make(nunjucks, src, args[0], path.join(root, 'sub', 'inline.njk'))
          assert.equal(actual.render({}), expected.render({}))
          assert.equal(actual.render({}), 'sub-part')
        }
      } finally {
        process.chdir(cwd)
      }
    })

    test('uses the supplied environment and exposes the same environment on the template', () => {
      const { r, n } = pair()
      for (const [lib, env] of [[runjucks, r], [nunjucks, n]]) {
        const t = make(lib, '{{ value }}', env)
        assert.ok(t instanceof lib.Template)
        assert.equal(t.env, env)
        env.addGlobal('value', 'later')
        assert.equal(t.render({}), 'later')
      }
    })

    test('preserves path metadata', () => {
      for (const p of [undefined, 'sub/inline.njk', '', path.join(root, 'sub', 'inline.njk')]) {
        compareSync((lib, env) => make(lib, 'hello', env, p).path ?? null)
      }
    })

    test('eager compilation throws immediately and lazy compilation defers syntax errors', () => {
      const { r, n } = pair()
      const src = 'hello\n{% if true %}oops'
      for (const [lib, env] of [[runjucks, r], [nunjucks, n]]) {
        assert.throws(
          () => make(lib, src, env, 'sub/broken.njk', true),
          (err) => err.message.includes('(sub/broken.njk)'),
        )
        for (const eager of [undefined, null, false]) {
          const t = make(lib, src, env, 'sub/broken.njk', eager)
          assert.throws(
            () => t.render({}),
            (err) => err.message.includes('(sub/broken.njk)'),
          )
          assert.throws(() => t.compile(), lib === runjucks ? /\(sub\/broken\.njk\)/ : /Template render error|parseIf/)
        }
        const good = make(lib, 'good {{ x }}', env, 'good.njk', true)
        assert.equal(good.compile(), undefined)
        assert.equal(good.render({ x: 1 }), 'good 1')
      }
    })

    test('accepts Nunjucks string source descriptors and rejects invalid sources', () => {
      compareSync((lib, env) => make(lib, { type: 'string', obj: 'value={{ x }}' }, env).render({ x: 2 }))
      const { r, n } = pair()
      for (const src of [undefined, null, 42, [], { type: 'unknown', obj: '' }]) {
        assert.throws(() => make(runjucks, src, r))
        assert.throws(() => make(nunjucks, src, n))
      }
    })
  })
}

describe('template paths', () => {
  const sources = [
    ['include', '{% include "./part.njk" %}'],
    ['parent include', '{% include "../part.njk" %}'],
    ['extends', '{% extends "./base.njk" %}{% block body %}child{% endblock %}'],
    ['import', '{% import "./macros.njk" as m %}{{ m.hello() }}'],
    ['from import', '{% from "./macros.njk" import hello %}{{ hello() }}'],
    ['macro', '{% macro local() %}{% include "./part.njk" %}{% endmacro %}{{ local() }}'],
    ['nested', '{% include "./nested/../part.njk" %}'],
    ['dynamic', '{% include target %}'],
    ['missing ignored', '{% include "./absent.njk" ignore missing %}done'],
  ]

  for (const [label, src] of sources) {
    test('resolves relative ' + label + ' for logical and absolute paths', async () => {
      const { r, n } = pair()
      for (const p of ['sub/inline.njk', path.join(root, 'sub', 'inline.njk')]) {
        const ctx = { target: './part.njk' }
        const absolute = path.join(root, 'sub', 'inline.njk')
        const expected = nunjucks.compile(src, n, absolute).render(ctx)
        const actual = runjucks.compile(src, r, p).render(ctx)
        assert.equal(actual, expected)
        assert.equal(await runjucks.compile(src, r, p).renderAsync(ctx), expected)
      }
    })
  }

  test('reports runtime errors in the compiled template and nested templates', async () => {
    const { r, n } = pair()
    const cases = [
      ['{{ x | unknownFilter }}', '(sub/inline.njk)'],
      ['{% include "./runtime.njk" %}', null],
      ['{% include "./missing.njk" %}', null],
    ]
    for (const [src, prefix] of cases) {
      const t = runjucks.compile(src, r, 'sub/inline.njk')
      const nt = nunjucks.compile(src, n, path.join(root, 'sub', 'inline.njk'))
      assert.throws(() => nt.render({}))
      const err = capture(() => t.render({})).error
      assert.ok(err instanceof Error)
      if (prefix) assert.ok(err.message.startsWith(prefix), err.message)
      else assert.match(err.message, /runtime\.njk|missing\.njk/)
      await assert.rejects(t.renderAsync({}))
    }
  })

  test('does not treat an inline path as a loaded template when including that file', () => {
    compareSync((lib, env) =>
      lib.compile('{% include "./part.njk" %}', env, path.join(root, 'sub', 'part.njk')).render({}),
    )
  })

  test('supports relative paths with multiple filesystem roots', () => {
    const r = runjucks.configure([root, second])
    const n = nunjucks.configure([root, second])
    const p = path.join(second, 'other', 'inline.njk')
    const src = '{% include "./part.njk" %}'
    assert.equal(runjucks.compile(src, r, p).render({}), nunjucks.compile(src, n, p).render({}))
    const rt = r.getTemplate('other/main.njk')
    const nt = n.getTemplate('other/main.njk')
    assert.equal(rt.path, nt.path)
    assert.equal(rt.render({}), nt.render({}))
  })

  test('identical source compiled at different paths keeps separate anchors', () => {
    const { r, n } = pair()
    const src = '{% include "./part.njk" %}'
    for (const p of ['inline.njk', 'sub/inline.njk', 'sub/nested/inline.njk']) {
      const abs = path.join(root, p)
      assert.equal(runjucks.compile(src, r, abs).render({}), nunjucks.compile(src, n, abs).render({}))
    }
  })
})

describe('Template.render', () => {
  const contexts = [
    ['omitted', []],
    ['undefined', [undefined]],
    ['null', [null]],
    ['empty object', [{}]],
    ['object', [{ x: 'provided' }]],
  ]
  for (const [label, args] of contexts) {
    test('renders with ' + label + ' context', async () => {
      const { r, n } = pair()
      for (const src of ['', 'static', 'main:[{{ x }}]']) {
        assert.equal(runjucks.compile(src, r).render(...args), nunjucks.compile(src, n).render(...args))
        assert.equal(await runjucks.compile(src, r).renderAsync(...args), nunjucks.compile(src, n).render(...args))
      }
      assert.equal(r.getTemplate('main.njk').render(...args), n.getTemplate('main.njk').render(...args))
    })
  }

  test('supports callback-only, context-and-callback, and three-argument forms', async () => {
    await compareCallback((lib, env, cb) => lib.compile('static', env).render(cb))
    for (const ctx of [undefined, null, {}, { x: 'yes' }]) {
      await compareCallback((lib, env, cb) => lib.compile('x={{ x }}', env).render(ctx, cb))
      await compareCallback((lib, env, cb) => env.getTemplate('main.njk').render(ctx, cb))
    }
    await compareCallback((lib, env, cb) => lib.compile('x={{ x }}', env).render({ x: 3 }, null, cb))
  })

  test('delivers syntax and runtime errors to callbacks', async () => {
    for (const src of ['{% if true %}', '{{ x | unknownFilter }}', '{% include "missing.njk" %}']) {
      const a = await compareCallback((lib, env, cb) => lib.compile(src, env, 'sub/a.njk').render(cb))
      assert.ok(a.err)
      await compareCallback((lib, env, cb) => lib.compile(src, env).render({}, cb))
    }
    await assert.rejects(runjucks.compile('{% if true %}', new runjucks.Environment()).renderAsync())
  })

  test('renders asynchronous filters and tags through callbacks and renderAsync', async () => {
    const { r, n } = pair()
    r.addAsyncFilter('later', (v) => v + '!')
    n.addFilter('later', (v, cb) => cb(null, v + '!'), true)
    const src = '{{ "value" | later }}'
    assert.equal(
      (await callbackCall((cb) => runjucks.compile(src, r).render(cb))).result,
      (await callbackCall((cb) => nunjucks.compile(src, n).render(cb))).result,
    )
    assert.equal(await runjucks.compile(src, r).renderAsync({}), 'value!')
    assert.equal(await r.getTemplate('sub/main.njk').renderAsync(), 'sub-part')

    const file = path.join(root, 'async.njk')
    fs.writeFileSync(file, '{{ "named" | later }}')
    try {
      assert.equal((await callbackCall((cb) => r.render('async.njk', cb))).result, 'named!')
      assert.equal((await callbackCall((cb) => r.renderString(src, {}, cb))).result, 'value!')
    } finally {
      fs.rmSync(file, { force: true })
    }
  })

  test('does not invoke a throwing callback twice', () => {
    const child = require('node:child_process').spawnSync(
      process.execPath,
      [
        '-e',
        "const rj=require(process.argv[1]); let calls=0;" +
          "process.on('exit',()=>process.stdout.write(String(calls)));" +
          "rj.compile('ok',new rj.Environment()).render(()=>{calls++;throw new Error('callback failure')});",
        require.resolve('../api.js'),
      ],
      { encoding: 'utf8', timeout: 5000 },
    )
    assert.notEqual(child.status, 0)
    assert.match(child.stderr, /callback failure/)
    assert.equal(child.stdout, '1')
  })
})

describe('Environment.getTemplate', () => {
  test('returns templates with filesystem paths and supports empty templates', () => {
    const { r, n } = pair()
    for (const name of ['main.njk', 'sub/main.njk', 'empty.njk']) {
      for (const eager of [undefined, false, true]) {
        const rt = r.getTemplate(name, eager)
        const nt = n.getTemplate(name, eager)
        assert.ok(rt instanceof runjucks.Template)
        assert.equal(rt.path, nt.path)
        assert.equal(rt.env, r)
        assert.equal(rt.render({ x: 'a' }), nt.render({ x: 'a' }))
      }
    }
  })

  test('defers syntax errors unless eager compilation is requested', () => {
    const { r, n } = pair()
    for (const env of [r, n]) {
      const lazy = env.getTemplate('sub/bad.njk')
      assert.throws(() => lazy.render({}), /sub\/bad\.njk/)
      assert.throws(() => env.getTemplate('sub/bad.njk', true), /sub\/bad\.njk/)
    }
  })

  test('reports missing templates immediately', () => {
    const { r, n } = pair()
    for (const eager of [undefined, false, true]) {
      const a = capture(() => r.getTemplate('absent.njk', eager))
      const b = capture(() => n.getTemplate('absent.njk', eager))
      assert.equal(a.ok, false)
      assert.equal(a.error.message, b.error.message)
    }
  })

  test('supports all callback overloads and returns undefined', () => {
    const { r, n } = pair()
    for (const env of [r, n]) {
      const parent = path.join(root, 'sub', 'main.njk')
      const calls = []
      const cb = (err, tmpl) => calls.push([err || null, tmpl ? tmpl.render({ x: 'cb' }) : undefined])
      assert.equal(env.getTemplate('main.njk', cb), undefined)
      assert.equal(env.getTemplate('sub/main.njk', true, cb), undefined)
      assert.equal(env.getTemplate('main.njk', false, cb), undefined)
      assert.equal(env.getTemplate('./part.njk', false, parent, false, cb), undefined)
      assert.equal(env.getTemplate('absent.njk', cb), undefined)
      assert.equal(env.getTemplate('absent.njk', true, cb), undefined)
      assert.equal(calls.length, 6)
      assert.deepEqual(calls.slice(0, 4), [
        [null, 'main:[cb]'],
        [null, 'sub-part'],
        [null, 'main:[cb]'],
        [null, 'sub-part'],
      ])
      for (const [err, value] of calls.slice(4)) {
        assert.match(err.message, /template not found: absent\.njk/)
        assert.equal(value, undefined)
      }
    }
  })

  test('propagates exceptions thrown by a getTemplate callback without calling it again', () => {
    const { r, n } = pair()
    for (const env of [r, n]) {
      for (const name of ['main.njk', 'absent.njk']) {
        let calls = 0
        const failure = new Error('lookup callback')
        assert.throws(
          () => env.getTemplate(name, () => {
            calls++
            throw failure
          }),
          (err) => err === failure,
        )
        assert.equal(calls, 1)
      }
    }
  })

  test('resolves parentName and supports ignoreMissing', () => {
    const { r, n } = pair()
    const parent = path.join(root, 'sub', 'nested', 'main.njk')
    for (const name of ['./part.njk', '../part.njk', 'part.njk']) {
      assert.equal(
        r.getTemplate(name, false, parent).render({}),
        n.getTemplate(name, false, parent).render({}),
      )
    }
    assert.equal(r.getTemplate('./part.njk', false, 'sub/main.njk').render({}), 'sub-part')
    for (const env of [r, n]) {
      assert.equal(env.getTemplate('absent.njk', false, undefined, true).render({}), '')
      let received
      env.getTemplate('absent.njk', true, undefined, true, (err, t) => {
        assert.ifError(err)
        received = t.render({})
      })
      assert.equal(received, '')
    }
  })

  test('accepts an existing template and rejects invalid names', () => {
    const { r, n } = pair()
    for (const [lib, env] of [[runjucks, r], [nunjucks, n]]) {
      const t = lib.compile('ready', env)
      assert.equal(env.getTemplate(t), t)
      env.getTemplate(t, (err, got) => {
        assert.ifError(err)
        assert.equal(got, t)
      })
      for (const invalid of [undefined, null, 0, 12, {}, []]) {
        assert.throws(() => env.getTemplate(invalid), /template names must be a string/)
      }
    }
  })

  test('exposes metadata from in-memory and custom loaders', () => {
    const r = new runjucks.Environment()
    r.setTemplateMap({ 'sub/a.njk': '{% include "./b.njk" %}', 'sub/b.njk': 'B' })
    const t = r.getTemplate('./a.njk', false, 'sub/parent.njk')
    assert.equal(t.path, 'sub/a.njk')
    assert.equal(t.render({}), 'B')

    let calls = 0
    r.setLoaderCallback((name) => {
      calls++
      if (name === 'alias') return { src: '{% include "./part.njk" %}', path: path.join(root, 'sub/a.njk') }
      if (name === path.join(root, 'sub/part.njk')) return 'sub-part'
      if (name === 'error') throw new Error('custom loader failure')
      return null
    })
    const alias = r.getTemplate('alias')
    assert.equal(alias.path, path.join(root, 'sub/a.njk'))
    assert.equal(calls, 1)
    assert.equal(alias.render({}), 'sub-part')
    assert.throws(() => r.getTemplate('error'), /custom loader failure/)
    assert.throws(() => r.getTemplate('error', false, undefined, true), /custom loader failure/)
  })

  test('preserves the configured filesystem path through a symlinked root', () => {
    const link = path.join(dir, 'linked-views')
    fs.symlinkSync(root, link, 'dir')
    try {
      const r = runjucks.configure(link)
      const n = nunjucks.configure(link)
      assert.equal(r.getTemplate('sub/main.njk').path, n.getTemplate('sub/main.njk').path)
      const p = r.getTemplate('sub/main.njk').path
      const src = '{% include "./part.njk" %}'
      assert.equal(runjucks.compile(src, r, p).render({}), nunjucks.compile(src, n, p).render({}))
    } finally {
      fs.unlinkSync(link)
    }
  })
})

describe('Environment and module render overloads', () => {
  test('Environment.render matches Nunjucks for synchronous and callback calls', async () => {
    compareSync((lib, env) => [undefined, null, {}, { x: 4 }].map((ctx) => env.render('main.njk', ctx)))
    compareSync((lib, env) => env.render('main.njk'))
    compareSync((lib, env) => env.render(lib.compile('inline', env)))
    compareSync((lib, env) => lib.render(lib.compile('inline', env)))
    await compareCallback((lib, env, cb) => env.render('main.njk', cb))
    await compareCallback((lib, env, cb) => env.render('main.njk', { x: 5 }, cb))
    await compareCallback((lib, env, cb) => env.render('main.njk', null, cb))
    await compareCallback((lib, env, cb) => env.render('absent.njk', cb))
    await compareCallback((lib, env, cb) => env.render('absent.njk', {}, cb))
    await compareCallback((lib, env, cb) => env.render('sub/bad.njk', {}, cb))
  })

  test('Environment.renderString supports path options and callback overloads', async () => {
    const p = path.join(root, 'sub', 'inline.njk')
    const src = '{% include "./part.njk" %}:{{ x }}'
    compareSync((lib, env) => env.renderString(src, { x: 1 }, { path: p }))
    compareSync((lib, env) => env.renderString('plain {{ x }}'))
    await compareCallback((lib, env, cb) => env.renderString(src, { x: 2 }, { path: p }, cb))
    await compareCallback((lib, env, cb) => env.renderString('{{ x }}', { x: 3 }, cb))
    await compareCallback((lib, env, cb) => env.renderString('{{ x }}', null, cb))
    await compareCallback((lib, env, cb) => env.renderString('{{ x }}', cb))
    await compareCallback((lib, env, cb) => env.renderString('{% if true %}', {}, cb))
  })

  test('module-level rendering uses the currently configured default environment', async () => {
    for (const suffix of ['one', 'two']) {
      const { r, n } = pair({ autoescape: false })
      r.addGlobal('g', suffix)
      n.addGlobal('g', suffix)
      assert.equal(runjucks.renderString('{{ g }}<'), nunjucks.renderString('{{ g }}<'))
      assert.equal(runjucks.render('main.njk'), nunjucks.render('main.njk'))
      for (const [lib] of [[runjucks], [nunjucks]]) {
        assert.equal((await callbackCall((cb) => lib.renderString('{{ g }}', cb))).result, suffix)
        assert.equal((await callbackCall((cb) => lib.renderString('{{ g }}', {}, cb))).result, suffix)
        assert.equal((await callbackCall((cb) => lib.render('main.njk', cb))).result, 'main:[]')
        assert.equal((await callbackCall((cb) => lib.render('main.njk', { x: 1 }, cb))).result, 'main:[1]')
        const missing = await callbackCall((cb) => lib.render('absent.njk', cb))
        assert.match(missing.err.message, /absent\.njk/)
      }
    }
  })

  test('reset clears the default environment for later module-level calls', async () => {
    for (const lib of [runjucks, nunjucks]) {
      const env = lib.configure({ autoescape: false })
      env.addGlobal('g', 'configured')
      assert.equal(lib.renderString('{{ g }}<', {}), 'configured<')
      lib.reset()
      assert.equal(lib.renderString('[{{ g }}]', {}), '[]')
      assert.equal((await callbackCall((cb) => lib.renderString('[{{ g }}]', cb))).result, '[]')
    }
  })

  test('ESM named exports refer to the same public API', async () => {
    const esm = await import('../api.js')
    assert.equal(esm.Template, runjucks.Template)
    assert.equal(esm.compile, runjucks.compile)
    assert.equal(esm.render, runjucks.render)
    assert.equal(esm.renderString, runjucks.renderString)
    class Custom extends esm.Template {}
    const custom = new Custom('custom', new esm.Environment())
    assert.ok(custom instanceof Custom)
    assert.ok(custom instanceof esm.Template)
    assert.equal(custom.render(), 'custom')
  })
})

test('module JSON context rendering uses the configured default environment', () => {
  const { r } = pair({ autoescape: false })
  r.setTemplateMap({ 'part.njk': 'included' })
  r.addGlobal('greeting', 'hello')
  r.addFilter('decorate', (value) => '[' + value + ']')
  const source = '{% include "part.njk" %}:{{ greeting }}:{{ x | decorate }}'
  const ctx = { x: '<b>' }
  const json = JSON.stringify(ctx)
  const expected = 'included:hello:[<b>]'
  assert.equal(r.renderString(source, ctx), expected)
  assert.equal(runjucks.renderString(source, ctx), expected)
  assert.equal(runjucks.renderStringFromJson(source, json), expected)
  assert.equal(runjucks.renderStringFromJsonBuffer(source, Buffer.from(json)), expected)

  runjucks.configure({ autoescape: true })
  assert.equal(runjucks.renderStringFromJson('{{ x }}', json), '&lt;b&gt;')
  assert.equal(runjucks.renderStringFromJsonBuffer('{{ x }}', Buffer.from(json)), '&lt;b&gt;')

  runjucks.configure({ autoescape: false })
  runjucks.reset()
  assert.equal(runjucks.renderStringFromJson('{{ x }}', json), '&lt;b&gt;')
  assert.equal(runjucks.renderStringFromJsonBuffer('{{ x }}', Buffer.from(json)), '&lt;b&gt;')
})


test('asynchronous inheritance resolves overridden blocks from the inline template path', async () => {
  const { r, n } = pair({ autoescape: false })
  for (const parent of ['../../sub/base.njk', '../base.njk']) {
    const src = '{% extends "' + parent + '" %}{% block body %}{% include "./part.njk" %}{% endblock %}'
    const expected = nunjucks.compile(src, n, path.join(root, 'sub/nested/inline.njk')).render({})
    assert.equal(expected, 'base(nested-part)')
    const t = runjucks.compile(src, r, 'sub/nested/inline.njk')
    assert.equal(t.render({}), expected)
    assert.equal(await t.renderAsync({}), expected)
    const callbackResult = await new Promise((resolve, reject) =>
      t.render((err, html) => (err ? reject(err) : resolve(html))),
    )
    assert.equal(callbackResult, expected)
  }

  const named = 'sub/nested/child.njk'
  const files = {
    'sub/base.njk': 'base({% block body %}{% endblock %})',
    'sub/nested/child.njk': '{% extends "../base.njk" %}{% block body %}{% include "./part.njk" %}{% endblock %}',
    'sub/nested/part.njk': 'nested-part',
  }
  r.setTemplateMap(files)
  assert.equal(r.renderTemplate(named, {}), 'base(nested-part)')
  assert.equal(await r.renderTemplateAsync(named, {}), 'base(nested-part)')
})

test('callbacks can render nested templates through the same default environment', () => {
  const script = [
    "const assert = require('node:assert/strict');",
    "const r = require(process.argv[1]);",
    "const e = r.configure({ autoescape: false });",
    "e.setTemplateMap({ page: 'loaded {{ x }}' });",
    "e.addFilter('after', x => x + '!');",
    "e.addFilter('nested', x => {",
    "  const values = [",
    "    r.renderString('<{{ x }}>', { x }),",
    "    r.renderStringFromJson('{{ x }}', JSON.stringify({ x })),",
    "    r.renderStringFromJsonBuffer('{{ x }}', Buffer.from(JSON.stringify({ x }))),",
    "    r.render('page', { x }),",
    "    e.renderString('{{ x }}', { x }),",
    "    r.compile('{{ x }}', e).render({ x }),",
    "    e.getTemplate('page').render({ x }),",
    "  ];",
    "  assert.throws(() => e.setAutoescape(true), /cannot change the environment/);",
    "  return values.join(',');",
    "});",
    "(async () => {",
    "  const source = '{{ \"ok\" | nested | after }}';",
    "  const expected = '<ok>,ok,ok,loaded ok,ok,ok,loaded ok!';",
    "  assert.equal(e.renderString(source, {}), expected);",
    "  assert.equal(r.renderString(source, {}), expected);",
    "  assert.equal(r.renderStringFromJson(source, '{}'), expected);",
    "  assert.equal(await r.compile(source, e).renderAsync({}), expected);",
    "  e.setAutoescape(true);",
    "  assert.equal(r.renderString('{{ x }}', { x: '<' }), '&lt;');",
    "})().catch(err => { console.error(err); process.exit(1); });",
  ].join('\n')
  const { spawnSync } = require('node:child_process')
  const result = spawnSync(process.execPath, ['-e', script, require.resolve('../api.js')], {
    encoding: 'utf8',
    timeout: 10000,
  })
  assert.equal(result.status, 0, String(result.error || '') + result.stdout + result.stderr)
})


test('async rendering supports nested async and callback renders', () => {
  const script = [
    "const assert = require('node:assert/strict');",
    "const r = require(process.argv[1]);",
    "const e = r.configure({ autoescape: false });",
    "e.setTemplateMap({ page: '{% asyncEach v in [\"a\", \"b\"] %}{{ v }}{% endeach %}' });",
    "const received = [];",
    "let callbacks = 0;",
    "let done;",
    "const allCallbacks = new Promise(resolve => { done = resolve; });",
    "const cb = (err, html) => { received.push(err ? err.message : html); if (++callbacks === 4) done(); };",
    "e.addFilter('nested', x => {",
    "  r.compile('inner {{ x }}', e).render({ x }, cb);",
    "  e.render('page', {}, cb);",
    "  r.renderString('module {{ x }}', { x }, cb);",
    "  r.compile('{% if %}', e).render({}, cb);",
    "  r.compile('direct {{ x }}', e).renderAsync({ x }).then(v => received.push(v));",
    "  return 'ok';",
    "});",
    "(async () => {",
    "  assert.equal(await r.compile('{{ 1 | nested }}', e).renderAsync({}), 'ok');",
    "  await allCallbacks;",
    "  assert.deepEqual(received.slice(0, 1), ['direct 1']);",
    "  for (const value of ['inner 1', 'ab', 'module 1']) assert.ok(received.includes(value));",
    "  assert.equal(received.length, 5);",
    "  assert.equal(await e.renderTemplateAsync('page', {}), 'ab');",
    "})().catch(err => { console.error(err); process.exit(1); });",
  ].join('\n')
  const { spawnSync } = require('node:child_process')
  const result = spawnSync(process.execPath, ['-e', script, require.resolve('../api.js')], {
    encoding: 'utf8',
    timeout: 10000,
  })
  assert.equal(result.status, 0, String(result.error || '') + result.stdout + result.stderr)
})
