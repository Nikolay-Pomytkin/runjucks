import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

const callback = (fn) => new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error('callback timed out')), 3000)
  fn((err, value) => {
    clearTimeout(timer)
    if (err) reject(err)
    else resolve(value)
  })
})

test('worker rendering preserves the implicit views loader of standalone templates', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rj-implicit-views-'))
  const cwd = process.cwd()
  fs.mkdirSync(path.join(dir, 'views'))
  fs.writeFileSync(path.join(dir, 'views', 'part'), 'PART')
  process.chdir(dir)
  t.after(() => {
    process.chdir(cwd)
    fs.rmSync(dir, { recursive: true, force: true })
  })
  const src = '{% include "part" %}|{{ "X" | later }}'
  for (const lib of [nunjucks, runjucks]) {
    for (const create of [(s) => lib.compile(s), (s) => new lib.Template(s)]) {
      const tmpl = create(src)
      tmpl.env.addFilter('later', (v, cb) => setTimeout(() => cb(null, v + '!'), 2), true)
      assert.equal(await callback((cb) => tmpl.render({}, cb)), 'PART|X!')

      if (lib === runjucks) {
        const replaced = create(src)
        replaced.env.addFilter('later', (v, cb) => cb(null, v), true)
        replaced.env.setTemplateMap({ part: 'REPLACED' })
        assert.equal(await callback((cb) => replaced.render({}, cb)), 'REPLACED|X')
      }
    }
  }
})

test('worker rendering normalizes raw template name objects', async () => {
  const defer = (env) => env.addFilter('unused', (v, cb) => cb(null, v), true)
  for (const asyncLoader of [false, true]) {
    for (const lib of [nunjucks, runjucks]) {
      const loader = asyncLoader
        ? { async: true, getSource(name, cb) { setTimeout(() => cb(null, { src: 'MAIN:' + name, path: name }), 1) } }
        : { getSource(name) { return { src: 'MAIN:' + name, path: name } } }
      const env = new lib.Environment(loader)
      defer(env)
      assert.equal(await callback((cb) => env.render({ raw: 'main' }, {}, cb)), 'MAIN:main')
      assert.equal(await callback((cb) => env.render('main', {}, cb)), 'MAIN:main')
    }
  }
})
