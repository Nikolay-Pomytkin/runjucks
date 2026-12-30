import assert from 'node:assert/strict'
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

test('custom loader string source descriptors work for direct and nested rendering', async () => {
  const files = {
    direct: 'Hello {{ name }}',
    part: 'PART:{% include "leaf" %}',
    leaf: 'LEAF',
    macros: '{% macro m() %}MACRO{% endmacro %}{% macro n() %}NAMED{% endmacro %}',
    base: 'BASE({% block b %}{% endblock %})',
    include: 'I:{% include "part" %}',
    imports: "{% import 'macros' as m %}{% from 'macros' import n %}{{ m.m() }},{{ n() }}",
    child: '{% extends "base" %}{% block b %}CHILD{% endblock %}',
  }
  for (const wrap of [(s) => ({ type: 'string', obj: s }), (s) => new String(s), (s) => s]) {
    for (const noCache of [false, true]) {
      const make = (lib, async) => {
        const loader = Object.assign(new lib.Loader(), {
          async,
          getSource(name, cb) {
            const value = Object.prototype.hasOwnProperty.call(files, name)
              ? { src: wrap(files[name]), path: name, noCache }
              : null
            if (async) setTimeout(() => cb(null, value), 1)
            else return value
          },
        })
        return new lib.Environment(loader)
      }
      const n = make(nunjucks, false)
      const r = make(runjucks, false)
      const na = make(nunjucks, true)
      const ra = make(runjucks, true)
      for (const name of ['direct', 'include', 'imports', 'child']) {
        const expected = n.render(name, { name: 'World' })
        assert.equal(r.render(name, { name: 'World' }), expected, name)
        assert.equal(r.getTemplate(name).render({ name: 'World' }), n.getTemplate(name).render({ name: 'World' }), name)
        assert.equal(await r.getTemplate(name).renderAsync({ name: 'World' }), expected, name + ' async')
        assert.equal(await callback((cb) => ra.render(name, { name: 'World' }, cb)),
          await callback((cb) => na.render(name, { name: 'World' }, cb)), name + ' callback')
      }
    }
  }
})
