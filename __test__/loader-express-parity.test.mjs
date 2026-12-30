// Loader / configure / Express drop-in parity vs nunjucks@3.2.4.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import express from 'express'
import nunjucks from 'nunjucks'
import request from 'supertest'
import runjucks from '../api.js'
const { Environment } = runjucks
import { expressEngine } from '../express.js'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
let counter = 0

function makeViews(files) {
  const dir = path.join(__dirname, `.loader-parity-${process.pid}-${counter++}`)
  fs.mkdirSync(dir, { recursive: true })
  for (const [rel, src] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, rel)), { recursive: true })
    fs.writeFileSync(path.join(dir, rel), src)
  }
  return dir
}

function outcome(fn) {
  try {
    return { ok: true, value: fn() }
  } catch (err) {
    return { ok: false }
  }
}

const tree = {
  'a/b/page.njk': 'PAGE[{% include "./sib.njk" %}][{% include "../up.njk" %}][{% include "top.njk" %}]',
  'a/b/sib.njk': 'SIB',
  'a/up.njk': 'UP',
  'top.njk': 'TOP',
  'a/b/ext.njk': '{% extends "../layout.njk" %}{% block c %}CHILD{% endblock %}',
  'a/layout.njk': 'L<{% block c %}{% endblock %}>',
  'a/b/imp.njk': '{% import "./macros.njk" as m %}{{ m.hi() }}',
  'a/b/macros.njk': '{% macro hi() %}HI{% endmacro %}',
  'a/b/from.njk': '{% from "../m2.njk" import hi %}{{ hi() }}',
  'a/m2.njk': '{% macro hi() %}HI2{% endmacro %}',
  'a/b/chain.njk': '{% include "./deep/c.njk" %}',
  'a/b/deep/c.njk': 'C[{% include "../sib.njk" %}][{% include "../../up.njk" %}]',
  'a/b/dd.njk': '[{% include "./../../top.njk" %}][{% include ".././up.njk" %}]',
  'a/b/dyn.njk': '{% include t %}',
  'a/b/plain.njk': '[{% include "sib.njk" %}]',
  'a/b/ign.njk': '[{% include "./nope.njk" ignore missing %}]',
  'a/layout2.njk': 'L2<{% block c %}{% endblock %}>[{% include "./up.njk" %}]',
  'a/b/ext2.njk': '{% extends "../layout2.njk" %}{% block c %}CH{% endblock %}',
  'esc.njk': '{% include "../../outside-never.njk" %}',
}

const cases = [
  'a/b/page.njk',
  'a/b/ext.njk',
  'a/b/imp.njk',
  'a/b/from.njk',
  'a/b/chain.njk',
  'a/b/dd.njk',
  'a/b/ign.njk',
  'a/b/ext2.njk',
  'esc.njk',
  './top.njk',
  'a/../top.njk',
  '../outside-never.njk',
]

test('relative include/extends/import/from resolve like nunjucks (sync + async)', async () => {
  const dir = makeViews(tree)
  try {
    const nj = nunjucks.configure(dir, { autoescape: false })
    const env = new Environment()
    env.setLoaderRoot(dir)
    env.configure({ autoescape: false })
    for (const name of cases) {
      const expected = outcome(() => nj.render(name, { t: './sib.njk' }))
      const actual = outcome(() => env.renderTemplate(name, { t: './sib.njk' }))
      assert.deepEqual(actual, expected, `sync ${name}`)
      let asyncResult
      try {
        asyncResult = { ok: true, value: await env.renderTemplateAsync(name, { t: './sib.njk' }) }
      } catch {
        asyncResult = { ok: false }
      }
      assert.deepEqual(asyncResult, expected, `async ${name}`)
    }
    // Non-relative bare names stay loader-root relative in both engines.
    assert.throws(() => nj.render('a/b/plain.njk'), /template not found: sib\.njk/)
    assert.throws(() => env.renderTemplate('a/b/plain.njk', {}), /template not found: sib\.njk/)
    // Dynamic relative include names resolve against the including template.
    assert.equal(env.renderTemplate('a/b/dyn.njk', { t: './sib.njk' }), nj.render('a/b/dyn.njk', { t: './sib.njk' }))
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('relative references work with in-memory template maps', () => {
  const env = new Environment()
  env.setTemplateMap({
    'a/b/p.njk': '[{% include "./s.njk" %}][{% include "../u.njk" %}]',
    'a/b/s.njk': 'S',
    'a/u.njk': 'U',
  })
  assert.equal(env.renderTemplate('a/b/p.njk', {}), '[S][U]')
})

test('filesystem loader keeps symlink and traversal escapes blocked', () => {
  const dir = makeViews({ 'ok.njk': 'OK' })
  const outside = path.join(__dirname, `.loader-parity-outside-${process.pid}.njk`)
  fs.writeFileSync(outside, 'OUTSIDE')
  try {
    fs.symlinkSync(outside, path.join(dir, 'link.njk'))
    const env = new Environment()
    env.setLoaderRoot(dir)
    assert.equal(env.renderTemplate('ok.njk', {}), 'OK')
    assert.throws(() => env.renderTemplate('link.njk', {}), /escapes loader root/)
    assert.throws(() => env.renderTemplate(`../${path.basename(outside)}`, {}), /escapes loader root/)
    assert.throws(
      () => env.renderTemplate(path.join(path.dirname(outside), path.basename(outside)), {}),
      /escapes loader root/,
    )
    // Absolute path inside the root is allowed (Nunjucks accepts it too).
    assert.equal(env.renderTemplate(path.join(dir, 'ok.njk'), {}), 'OK')
    assert.equal(nunjucks.configure(dir).render(path.join(dir, 'ok.njk')), 'OK')
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    fs.rmSync(outside, { force: true })
  }
})

test('configure(path?, opts?) accepts Nunjucks argument shapes', () => {
  const dir1 = makeViews({ 'x.njk': 'ONE', 'only1.njk': 'R1' })
  const dir2 = makeViews({ 'y.njk': 'TWO', 'only1.njk': 'R2' })
  try {
    runjucks.reset()
    let env = runjucks.configure(dir1)
    assert.equal(env.renderTemplate('x.njk', {}), 'ONE')
    assert.equal(runjucks.render('x.njk', {}), 'ONE')
    assert.equal(nunjucks.configure(dir1).render('x.njk'), 'ONE')

    env = runjucks.configure(dir1, { autoescape: false })
    assert.equal(env.renderTemplate('x.njk', {}), 'ONE')

    env = runjucks.configure([dir1, dir2])
    assert.equal(env.renderTemplate('y.njk', {}), 'TWO')
    assert.equal(env.renderTemplate('only1.njk', {}), 'R1')
    const nj = nunjucks.configure([dir1, dir2])
    assert.equal(nj.render('y.njk'), 'TWO')
    assert.equal(nj.render('only1.njk'), 'R1')
    const outside = path.join(__dirname, `.loader-parity-cfg-outside-${process.pid}.njk`)
    fs.writeFileSync(outside, 'OUTSIDE')
    try {
      const escape = `../${path.basename(outside)}`
      assert.throws(() => nj.render(escape), /template not found/)
      assert.throws(() => env.renderTemplate(escape, {}), /template not found/)
    } finally {
      fs.rmSync(outside, { force: true })
    }

    env = runjucks.configure([dir2], { autoescape: false })
    assert.equal(env.renderTemplate('y.njk', {}), 'TWO')

    // Options-only form uses a FileSystemLoader searching the current directory, like Nunjucks.
    env = runjucks.configure({ autoescape: false })
    assert.throws(() => env.renderTemplate('x.njk', {}), /template not found/)
    assert.deepEqual(
      env.loaders.map((l) => l.searchPaths),
      nunjucks.configure({ autoescape: false }).loaders.map((l) => l.searchPaths),
    )
    env = runjucks.configure()
    assert.ok(env instanceof Environment)
    runjucks.reset()
    nunjucks.reset()
  } finally {
    fs.rmSync(dir1, { recursive: true, force: true })
    fs.rmSync(dir2, { recursive: true, force: true })
  }
})

test('noCache / view cache: edits to entry and child templates are picked up', async () => {
  const dir = makeViews({
    'e.njk': 'E1 {% include "./i.njk" %} {% include "b.njk" %}',
    'i.njk': 'I1',
    'b.njk': 'B1',
  })
  try {
    const env = runjucks.configure(dir, { noCache: true })
    assert.equal(env.renderTemplate('e.njk', {}), 'E1 I1 B1')
    fs.writeFileSync(path.join(dir, 'e.njk'), 'E2 {% include "./i.njk" %} {% include "b.njk" %}')
    fs.writeFileSync(path.join(dir, 'i.njk'), 'I2')
    fs.writeFileSync(path.join(dir, 'b.njk'), 'B2')
    assert.equal(env.renderTemplate('e.njk', {}), 'E2 I2 B2')
    const nj = nunjucks.configure(dir, { noCache: true })
    assert.equal(nj.render('e.njk'), 'E2 I2 B2')

    for (const viewCache of [false, true]) {
      const app = express()
      app.set('views', dir)
      app.set('view engine', 'njk')
      app.set('view cache', viewCache)
      expressEngine(app)
      app.get('/', (req, res) => res.render('e'))
      fs.writeFileSync(path.join(dir, 'b.njk'), 'B1')
      fs.writeFileSync(path.join(dir, 'i.njk'), `I-${viewCache}-1`)
      assert.equal((await request(app).get('/')).text, `E2 I-${viewCache}-1 B1`)
      fs.writeFileSync(path.join(dir, 'i.njk'), `I-${viewCache}-2`)
      fs.writeFileSync(path.join(dir, 'b.njk'), `B-${viewCache}-2`)
      assert.equal((await request(app).get('/')).text, `E2 I-${viewCache}-2 B-${viewCache}-2`)
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

async function exerciseExpress(setup) {
  const app = express()
  app.locals.a = 'app'
  app.locals.b = 'app'
  app.locals.c = 'app'
  setup(app)
  app.use((req, res, next) => {
    res.locals.b = 'res'
    res.locals.c = 'res'
    next()
  })
  app.get('/prec', (req, res) => res.render('p', { c: 'opts' }))
  app.get('/sub', (req, res) => res.render('sub/r'))
  app.get('/html', (req, res) => res.render('p.html'))
  app.get('/missing', (req, res) => res.render('nope'))
  app.get('/bad', (req, res) => res.render('bad'))
  const errors = []
  app.use((err, req, res, next) => {
    errors.push(err)
    res.status(500).send(`MW:${err.message}`)
  })
  const out = {}
  for (const u of ['prec', 'sub', 'html', 'missing', 'bad']) {
    const r = await request(app).get(`/${u}`)
    out[u] = { status: r.status, text: r.text }
  }
  out.errors = errors.map((e) => e.message)
  return out
}

const expressViews = {
  'p.njk': '{{ a }}|{{ b }}|{{ c }}',
  'p.html': 'HTML {{ a }}',
  'sub/r.njk': '[{% include "./s.njk" %}][{% include "../p.njk" %}]',
  'sub/s.njk': 'S',
  'bad.njk': '{% if %}',
}

test('configure(path, { express }) and env.express(app) match nunjucks.configure(..., { express })', async () => {
  const dir = makeViews(expressViews)
  try {
    const nj = await exerciseExpress((app) => {
      app.set('views', dir)
      app.set('view engine', 'njk')
      nunjucks.configure(dir, { express: app, autoescape: false })
    })
    const viaConfigure = await exerciseExpress((app) => {
      app.set('views', dir)
      app.set('view engine', 'njk')
      runjucks.configure(dir, { express: app, autoescape: false })
    })
    const viaMethod = await exerciseExpress((app) => {
      app.set('views', dir)
      app.set('view engine', 'njk')
      runjucks.configure(dir, { autoescape: false }).express(app)
    })
    for (const rj of [viaConfigure, viaMethod]) {
      for (const u of ['prec', 'sub', 'html']) {
        assert.equal(rj[u].status, 200, u)
        assert.equal(rj[u].text, nj[u].text, u)
      }
      assert.equal(rj.prec.text, 'app|res|opts')
      assert.equal(rj.missing.status, 500)
      assert.match(rj.missing.text, /template not found: nope\.njk/)
      assert.equal(rj.bad.status, 500)
      assert.match(rj.bad.text, /\(bad\.njk\)/)
    }
    assert.equal(nj.prec.text, 'app|res|opts')
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
    nunjucks.reset()
  }
})

test('expressEngine: render options win over res.locals; ext array registers multiple extensions', async () => {
  const dir = makeViews(expressViews)
  try {
    const rj = await exerciseExpress((app) => {
      app.set('views', dir)
      app.set('view engine', 'njk')
      expressEngine(app, { ext: ['njk', 'html'], configure: { autoescape: false } })
    })
    assert.equal(rj.prec.text, 'app|res|opts')
    assert.equal(rj.sub.text, '[S][app|res|res]')
    assert.equal(rj.html.text, 'HTML app')
    assert.equal(rj.bad.status, 500)
    assert.match(rj.bad.text, /bad\.njk/)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('expressEngine multi-root views reject traversal outside all roots', async () => {
  const dir1 = makeViews({ 'a.njk': 'A' })
  const dir2 = makeViews({ 'b.njk': 'B' })
  const outside = path.join(__dirname, `.loader-parity-secret-${process.pid}.njk`)
  fs.writeFileSync(outside, 'SECRET')
  try {
    const app = express()
    app.set('views', [dir1, dir2])
    app.set('view engine', 'njk')
    const env = expressEngine(app)
    assert.equal(env.renderTemplate('b.njk', {}), 'B')
    assert.throws(
      () => env.renderTemplate(`../${path.basename(outside)}`, {}),
      /template not found/,
    )
  } finally {
    fs.rmSync(dir1, { recursive: true, force: true })
    fs.rmSync(dir2, { recursive: true, force: true })
    fs.rmSync(outside, { force: true })
  }
})

test('named template errors include the template name', () => {
  const dir = makeViews({
    'syn.njk': '{% if %}',
    'inc.njk': '{% include "syn.njk" %}',
  })
  try {
    const env = new Environment()
    env.setLoaderRoot(dir)
    assert.throws(() => env.renderTemplate('syn.njk', {}), /\(syn\.njk\)/)
    assert.throws(() => env.renderTemplate('inc.njk', {}), /\(syn\.njk\)/)
    assert.throws(() => env.renderTemplate('missing.njk', {}), /template not found: missing\.njk/)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('relative includes inside inherited blocks resolve against the defining template', async () => {
  const dir = makeViews({
    'part.njk': 'ROOTPART',
    'layouts/part.njk': 'LAYOUTPART',
    'layouts/base.njk': 'BASE[{% block c %}{% include "./part.njk" %}{% endblock %}]',
    'page.njk': '{% extends "layouts/base.njk" %}{% block c %}[{% include "./part.njk" %}]{{ super() }}{% endblock %}',
    'root.njk': 'ROOT',
    'base.njk': '{% extends "./root.njk" %}{% block c %}B{% endblock %}',
    'a/parent.njk': '{% extends "../base.njk" %}{% block c %}P{% endblock %}',
    'page2.njk': '{% extends "a/parent.njk" %}{% block c %}C{% endblock %}',
    'a/root.njk': 'WRONG',
  })
  try {
    const nj = nunjucks.configure(dir)
    const env = runjucks.configure(dir)
    for (const name of ['page.njk', 'page2.njk']) {
      const expected = nj.render(name)
      assert.equal(env.renderTemplate(name, {}), expected, name)
      assert.equal(await env.renderTemplateAsync(name, {}), expected, `${name} async`)
    }
    assert.equal(env.renderTemplate('page.njk', {}), 'BASE[[ROOTPART]LAYOUTPART]')
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('package entry keeps named ESM exports', async () => {
  const { pathToFileURL } = await import('node:url')
  const entry = pathToFileURL(path.join(__dirname, '..', 'api.js')).href
  const mod = await import(entry)
  assert.equal(typeof mod.Environment, 'function')
  assert.equal(typeof mod.renderString, 'function')
  assert.equal(typeof mod.configure, 'function')
  assert.equal(mod.default.configure, mod.configure)
})

test('relative includes inside templates included from blocks, and in root ancestors', async () => {
  const dir = makeViews({
    'partials/leaf.njk': 'LEAF-PARTIALS',
    'leaf.njk': 'LEAF-ROOT',
    'partials/p.njk': '[{% include "./leaf.njk" %}]',
    'base.njk': 'BASE[{% block c %}base{% endblock %}]',
    'page.njk': '{% extends "base.njk" %}{% block c %}[{% include "partials/p.njk" %}]{% endblock %}',
    'a/part.njk': 'PART-A',
    'part.njk': 'PART-ROOT',
    'base2.njk': 'BASE2[{% include "./part.njk" %}][{% block c %}b{% endblock %}]',
    'a/parent2.njk': '{% extends "../base2.njk" %}{% block c %}P{% endblock %}',
    'page2.njk': '{% extends "a/parent2.njk" %}{% block c %}C{% endblock %}',
  })
  try {
    const nj = nunjucks.configure(dir)
    const env = runjucks.configure(dir)
    for (const name of ['page.njk', 'page2.njk']) {
      const expected = nj.render(name)
      assert.equal(env.renderTemplate(name, {}), expected, name)
      assert.equal(await env.renderTemplateAsync(name, {}), expected, `${name} async`)
    }
    assert.equal(env.renderTemplate('page.njk', {}), 'BASE[[[LEAF-PARTIALS]]]')
    assert.equal(env.renderTemplate('page2.njk', {}), 'BASE2[PART-ROOT][C]')
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('relative includes inside imported macros resolve against the macro template', async () => {
  const dir = makeViews({
    'part.njk': 'ROOT-PART',
    'macros2.njk': '{% macro m() %}[{% include "./part.njk" %}]{% endmacro %}',
    'macros.njk': '{% macro m() %}[{% include "./part.njk" %}][{{ caller() }}]{% endmacro %}',
    'sub/part.njk': 'SUB-PART',
    'sub/page.njk': '{% import "../macros2.njk" as mm %}{{ mm.m() }}',
    'sub/page2.njk': '{% from "../macros2.njk" import m %}{{ m() }}',
    'sub/page3.njk': '{% import "../macros.njk" as mm %}{% call mm.m() %}[{% include "./part.njk" %}]{% endcall %}',
    'sub/local.njk': '{% macro m() %}[{% include "./part.njk" %}]{% endmacro %}{{ m() }}',
  })
  try {
    const nj = nunjucks.configure(dir)
    const env = runjucks.configure(dir)
    const expectedByName = {
      'sub/page.njk': '[ROOT-PART]',
      'sub/page2.njk': '[ROOT-PART]',
      'sub/page3.njk': '[ROOT-PART][[SUB-PART]]',
      'sub/local.njk': '[SUB-PART]',
    }
    for (const [name, literal] of Object.entries(expectedByName)) {
      const expected = nj.render(name)
      assert.equal(expected, literal, `nunjucks ${name}`)
      assert.equal(env.renderTemplate(name, {}), expected, name)
      assert.equal(await env.renderTemplateAsync(name, {}), expected, `${name} async`)
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('multi-root relative references stay in the root that supplied the parent template', async () => {
  const a = makeViews({
    'part.njk': 'A-PART',
    'sub/part.njk': 'A-SUBPART',
    'page.njk': '[{% include "./part.njk" %}]',
    'only.njk': 'A-ONLY',
  })
  const b = makeViews({
    'part.njk': 'B-PART',
    'sub/part.njk': 'B-SUBPART',
    'sub/page.njk': '[{% include "./part.njk" %}]',
    'sub/up.njk': '[{% include "../part.njk" %}]',
    'sub/child.njk': '{% extends "./base.njk" %}{% block b %}X{% endblock %}',
    'sub/base.njk': 'BASE[{% include "./part.njk" %}][{% block b %}{% endblock %}]',
    'sub/imp.njk': '{% import "./macros.njk" as m %}{{ m.m() }}',
    'sub/macros.njk': '{% macro m() %}[{% include "./part.njk" %}]{% endmacro %}',
    'page.njk': '[{% include "./sub/part.njk" %}][{% include "./part.njk" %}]',
  })
  try {
    const roots = [a, b]
    const nj = nunjucks.configure(roots)
    const env = runjucks.configure(roots)
    const literals = {
      'sub/page.njk': '[B-SUBPART]',
      'sub/up.njk': '[B-PART]',
      'sub/child.njk': 'BASE[B-SUBPART][X]',
      'sub/imp.njk': '[B-SUBPART]',
      'page.njk': '[A-PART]',
      'only.njk': 'A-ONLY',
    }
    for (const [name, literal] of Object.entries(literals)) {
      const expected = nj.render(name)
      assert.equal(expected, literal, `nunjucks ${name}`)
      assert.equal(env.renderTemplate(name, {}), expected, name)
      assert.equal(await env.renderTemplateAsync(name, {}), expected, `${name} async`)
    }
    const njRev = nunjucks.configure([b, a])
    const envRev = runjucks.configure([b, a])
    assert.equal(njRev.render('page.njk'), '[B-SUBPART][B-PART]')
    assert.equal(envRev.renderTemplate('page.njk', {}), njRev.render('page.njk'))
    assert.equal(await envRev.renderTemplateAsync('page.njk', {}), njRev.render('page.njk'))
  } finally {
    fs.rmSync(a, { recursive: true, force: true })
    fs.rmSync(b, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('macros declared in an inheritance chain resolve relative includes against their defining template', async () => {
  const dir = makeViews({
    'part.njk': 'ROOT-PART',
    'sub/part.njk': 'SUB-PART',
    'page.njk': '{% extends "sub/base.njk" %}{% macro m() %}[{% include "./part.njk" %}]{% endmacro %}',
    'sub/base.njk': 'BASE {{ m() }}',
    'child2.njk': '{% extends "sub/base2.njk" %}{% block c %}{{ m() }}{% endblock %}',
    'sub/base2.njk': '{% macro m() %}[{% include "./part.njk" %}]{% endmacro %}P {% block c %}{% endblock %}',
    'child3.njk': '{% extends "sub/mid.njk" %}{% macro m() %}[{% include "./part.njk" %}]{% endmacro %}',
    'sub/mid.njk': '{% extends "./base3.njk" %}',
    'sub/base3.njk': 'ROOTBASE {{ m() }}',
  })
  try {
    const nj = nunjucks.configure(dir)
    const env = runjucks.configure(dir)
    const literals = {
      'page.njk': 'BASE [ROOT-PART]',
      'child2.njk': 'P [SUB-PART]',
      'child3.njk': 'ROOTBASE [ROOT-PART]',
    }
    for (const [name, literal] of Object.entries(literals)) {
      const expected = nj.render(name)
      assert.equal(expected, literal, `nunjucks ${name}`)
      assert.equal(env.renderTemplate(name, {}), expected, name)
      assert.equal(await env.renderTemplateAsync(name, {}), expected, `${name} async`)
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('sequential includes keep each local macro anchored to its own template', async () => {
  const dir = makeViews({
    'page.njk': '{% include "a/mac.njk" %}{% include "b/mac.njk" %}{% include "c/mac.njk" %}',
    'a/mac.njk': '{% macro m() %}A{% include "./part.njk" %}{% endmacro %}{{ m() }}',
    'a/part.njk': 'PART-A',
    'b/mac.njk': '{% macro m() %}B{% include "./part.njk" %}{% endmacro %}{{ m() }}',
    'b/part.njk': 'PART-B',
    'c/mac.njk': '{% macro m() %}C{% include "./part.njk" %}{% endmacro %}{{ m() }}',
    'c/part.njk': 'PART-C',
  })
  try {
    const expected = nunjucks.configure(dir).render('page.njk')
    assert.equal(expected, 'APART-ABPART-BCPART-C')
    const fsEnv = runjucks.configure(dir)
    assert.equal(fsEnv.renderTemplate('page.njk', {}), expected)
    assert.equal(await fsEnv.renderTemplateAsync('page.njk', {}), expected)
    const cbEnv = new Environment()
    cbEnv.setLoaderCallback((name) => {
      try {
        return fs.readFileSync(path.join(dir, name), 'utf8')
      } catch {
        return null
      }
    })
    assert.equal(cbEnv.renderTemplate('page.njk', {}), expected)
    assert.equal(await cbEnv.renderTemplateAsync('page.njk', {}), expected)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('blocks inside templates included from a layout resolve against the included template', async () => {
  const dir = makeViews({
    'page.njk': '{% extends "layouts/base.njk" %}',
    'layouts/base.njk': 'BASE {% include "partials/p.njk" %}',
    'layouts/part.njk': 'LAYOUT-PART',
    'partials/part.njk': 'PARTIAL-PART',
    'part.njk': 'ROOT-PART',
    'partials/p.njk': '[{% block local %}{% include "./part.njk" %}{% endblock %}]',
  })
  try {
    const expected = nunjucks.configure(dir).render('page.njk')
    assert.equal(expected, 'BASE [PARTIAL-PART]')
    const env = runjucks.configure(dir)
    assert.equal(env.renderTemplate('page.njk', {}), expected)
    assert.equal(await env.renderTemplateAsync('page.njk', {}), expected)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('caller() bodies keep the calling template when invoked through an included helper', async () => {
  const dir = makeViews({
    'part.njk': 'ROOT-PART',
    'sub/part.njk': 'SUB-PART',
    'sub/page.njk': '{% import "../macros.njk" as mm %}{% call mm.m() %}[{% include "./part.njk" %}]{% endcall %}',
    'macros.njk': '{% macro m() %}{% include "helper.njk" %}{% endmacro %}',
    'helper.njk': '{{ caller() }}',
  })
  try {
    const expected = nunjucks.configure(dir).render('sub/page.njk')
    assert.equal(expected, '[SUB-PART]')
    const env = runjucks.configure(dir)
    assert.equal(env.renderTemplate('sub/page.njk', {}), expected)
    assert.equal(await env.renderTemplateAsync('sub/page.njk', {}), expected)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})

test('blocks inside imported macros without inheritance resolve against the macro template', async () => {
  const dir = makeViews({
    'part.njk': 'ROOT-PART',
    'sub/part.njk': 'SUB-PART',
    'lib/part.njk': 'LIB-PART',
    'lib/nested/part.njk': 'NESTED-PART',
    'macros.njk': '{% macro m() %}[{% block x %}{% include "./part.njk" %}{% block inner %}{% include "./part.njk" %}{% endblock %}{% endblock %}]{% include "./part.njk" %}{% endmacro %}',
    'lib/macros.njk': '{% macro m() %}{% block y %}{% include "./part.njk" %}{% include "./nested/p.njk" %}{% include "../part.njk" %}{% endblock %}{% endmacro %}',
    'lib/nested/p.njk': '{% block z %}{% include "./part.njk" %}{% endblock %}',
    'sub/page.njk': '{% import "macros.njk" as mm %}{{ mm.m() }}|{% include "./part.njk" %}{% block after %}{% include "./part.njk" %}{% endblock %}',
    'sub/from.njk': '{% from "lib/macros.njk" import m %}{{ m() }}|{% include "./part.njk" %}',
  })
  try {
    const nj = nunjucks.configure(dir)
    const env = runjucks.configure(dir)
    for (const [name, want] of [
      ['sub/page.njk', '[ROOT-PARTROOT-PART]ROOT-PART|SUB-PARTSUB-PART'],
      ['sub/from.njk', 'LIB-PARTNESTED-PARTROOT-PART|SUB-PART'],
    ]) {
      const expected = nj.render(name)
      assert.equal(expected, want)
      assert.equal(env.renderTemplate(name, {}), expected)
      assert.equal(await env.renderTemplateAsync(name, {}), expected)
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    runjucks.reset()
  }
})
