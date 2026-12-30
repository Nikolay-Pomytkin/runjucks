import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { Environment } from '../index.js';

const nunjucks = require('nunjucks');

function njEnv(map) {
  const L = nunjucks.Loader.extend({
    getSource(name) {
      const src = map[name];
      return src === undefined ? null : { src, path: name, noCache: true };
    },
  });
  return new nunjucks.Environment(new L(), { autoescape: true });
}

const cases = [
  {
    name: 'loop-local import visible to include',
    t: "{% for i in [1] %}{% from 'lib' import m %}{% include 'part' %}{% endfor %}",
    m: { lib: '{% macro m() %}M{% endmacro %}', part: '{{ m() }}' },
  },
  {
    name: 'caller body updates defining macro parameter from loop',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{% for i in [1] %}{% set x='new' %}{% endfor %}{{ x }}{% endcall %}{% endmacro %}{{ m('old') }}",
  },
  {
    name: 'caller body updates defining macro parameter directly',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{% set x='new' %}{% endcall %}{{ x }}{% endmacro %}{{ m('old') }}",
  },
  {
    name: 'caller body in block reads block set',
    t: "{% extends 'b' %}{% macro w() %}{% set x = 'wx' %}{{ caller() }}{% endmacro %}{% block c %}{% set x = 'blk' %}{% call w() %}[{{ x }}]{% endcall %}{% endblock %}",
    m: { b: '{% block c %}P{% endblock %}' },
  },
  {
    name: 'macro not defined before declaration',
    t: "{{ m is defined }}|{% macro m() %}M{% endmacro %}{{ m is defined }}",
  },
  {
    name: 'explicit caller parameter in call block',
    t: "{% macro m(caller) %}{{ caller }}{% endmacro %}{% call m('x') %}B{% endcall %}",
  },
  {
    name: 'nested caller body updates defining macro parameter',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% macro v() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{% call v() %}{% set x='new' %}{% endcall %}{% endcall %}{{ x }}{% endmacro %}{{ m('old') }}",
  },
  {
    name: 'caller body updates macro parameter named loop',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(loop) %}{% call w() %}{% for i in [1] %}{% set loop='new' %}{% endfor %}{{ loop }}{% endcall %}{% endmacro %}{{ m('old') }}",
  },
  {
    name: 'macro called from caller body keeps its own parameter in nested call',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% macro h(x) %}{% call w() %}{{ x }}{% endcall %}{% endmacro %}{% for x in ['outer'] %}{% call w() %}{{ h('inner') }}{% endcall %}{% endfor %}",
  },
  {
    name: 'nested call inside caller body keeps outer loop local',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% macro v() %}{{ caller() }}{% endmacro %}{% for x in ['outer'] %}{% call w() %}{% call v() %}{{ x }}{% endcall %}{% endcall %}{% endfor %}",
  },
  {
    name: 'defaulted caller parameter is not written back by nested call',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% call(x='d') w() %}{% call w() %}{% set x='new' %}{% endcall %}{{ x }}{% endcall %}",
  },
  {
    name: 'empty loop else in block writes through to outer binding',
    t: "{% set x='old' %}{% block b %}{% for i in [] %}{% else %}{% set x='new' %}{% endfor %}{% endblock %}{{ x }}",
  },
  {
    name: 'macro called from block keeps parameter in caller body',
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}{% endcall %}{% endmacro %}{% block b %}{{ m('old') }}{% endblock %}",
  },
  {
    name: 'caller lexical locals do not leak into includes',
    t: "{% macro w() %}{% set x = 'W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{{ x }}{% include 'part.njk' %}{% endcall %}{% endfor %}",
    m: { 'part.njk': '{{ x }}' },
  },
  {
    name: 'block-defined macro called through its value can call super',
    t: "{% extends 'base' %}{% block b %}{% macro m() %}{{ super() }}{% endmacro %}[{{ m() }}]{% endblock %}",
    m: { base: "{% block b %}P{% endblock %}" },
  },
  {
    name: 'caller body macro calls resolve at the call site',
    t: "{% macro m() %}old{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}",
  },
];

describe('block scoping review regressions', () => {
  for (const c of cases) {
    it(c.name, async () => {
      const nj = njEnv(c.m || {});
      const expected = nj.renderString(c.t, {});
      const env = new Environment();
      if (c.m) env.setTemplateMap(c.m);
      assert.equal(env.renderString(c.t, {}), expected);
      assert.equal(await env.renderStringAsync(c.t, {}), expected);
    });
  }
});
