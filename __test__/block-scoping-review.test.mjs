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
  {
    name: "caller body macro shadows captured loop variable",
    t: "{% macro w() %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{{ x() }}{% endcall %}{{ x }}{% endfor %}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "caller body macro shadows captured macro parameter",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}|{% macro x() %}C{% endmacro %}{{ x() }}{% endcall %}|{{ x }}{% endmacro %}{{ m('O') }}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "caller body from import shadows captured loop variable",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{{ x }}|{% from 'lib' import x %}{{ x() }}{% endcall %}|{{ x }}{% endfor %}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "caller body aliased value import shadows captured macro parameter",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}|{% from 'lib' import v as x %}{{ x }}|{% include 'inc' %}{% endcall %}|{{ x }}{% endmacro %}{{ m('O') }}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "caller body namespace import shadows captured loop variable",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% import 'lib' as x %}{{ x.x() }}{% endcall %}|{{ x }}{% endfor %}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "loop inside caller body limits macro and import shadowing",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% for i in [1,2] %}{% macro x() %}C{% endmacro %}{{ x() }}{% endfor %}|{{ x }}|{% for i in [1] %}{% from 'lib' import x %}{{ x() }}{% endfor %}|{{ x }}{% endcall %}{% endfor %}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "nested caller body sees shadowing macro and import",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{% call w() %}{{ x() }}{% from 'lib' import x %}{{ x() }}{% endcall %}|{{ x() }}{% endcall %}|{{ x }}{% endfor %}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "inner loop variable shadows caller body macro",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{% for x in ['L'] %}{{ x }}{% endfor %}{{ x() }}{% endcall %}{% endfor %}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "assignment after caller body macro preserves outer local",
    t: "{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{% set x='S' %}{{ x }}{% endcall %}|{{ x }}{% endfor %}",
    m: { lib: "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}", inc: "inc={{ x }}" },
  },
  {
    name: "import inside block inherits parent exports",
    t: "{% block b %}{% from 'child' import m %}{{ m() }}{% endblock %}",
    m: {"base": "{% macro m() %}BASE{% endmacro %}P[{% block b %}B{% endblock %}]", "child": "{% extends 'base' %}", "nested": "{% extends 'child2' %}", "child2": "{% extends 'base' %}"},
  },
  {
    name: "namespace import inside block inherits parent namespace",
    t: "{% block b %}{% import 'child' as c %}{{ c.m() }}{% endblock %}",
    m: {"base": "{% macro m() %}BASE{% endmacro %}P[{% block b %}B{% endblock %}]", "child": "{% extends 'base' %}", "nested": "{% extends 'child2' %}", "child2": "{% extends 'base' %}"},
  },
  {
    name: "contextual import inside block inherits parent exports",
    t: "{% block b %}{% from 'child' import m with context %}{{ m() }}{% endblock %}",
    m: {"base": "{% macro m() %}BASE{% endmacro %}P[{% block b %}B{% endblock %}]", "child": "{% extends 'base' %}", "nested": "{% extends 'child2' %}", "child2": "{% extends 'base' %}"},
  },
  {
    name: "multilevel imported inheritance inside block",
    t: "{% block b %}{% from 'nested' import m %}{{ m() }}{% endblock %}",
    m: {"base": "{% macro m() %}BASE{% endmacro %}P[{% block b %}B{% endblock %}]", "child": "{% extends 'base' %}", "nested": "{% extends 'child2' %}", "child2": "{% extends 'base' %}"},
  },
  {
    name: "outer inheritance survives importing inherited template",
    t: "{% extends 'outer' %}{% block b %}{% from 'child' import m %}{{ super() }}{{ m() }}{% endblock %}",
    m: {"outer": "Q[{% block b %}OUTER{% endblock %}]", "base": "{% macro m() %}BASE{% endmacro %}P[{% block b %}B{% endblock %}]", "child": "{% extends 'base' %}", "nested": "{% extends 'child2' %}", "child2": "{% extends 'base' %}"},
  },
  {
    name: "parent block reached through super exports its macro",
    t: "{% from 'child' import m %}{{ m() }}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "nested super parent block exports its macro",
    t: "{% from 'great' import m %}{{ m() }}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "ordinary child block exports its macro",
    t: "{% from 'base' import m %}{{ m() }}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "wrapper loop does not expose caller inside block",
    t: "{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% call w() %}{{ caller is defined }}{% endcall %}{% endblock %}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "wrapper loop does not expose caller at root",
    t: "{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% call w() %}{{ caller is defined }}{% endcall %}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "wrapper loop does not expose caller inside macro",
    t: "{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% macro h() %}{% call w() %}{{ caller is defined }}{% endcall %}{% endmacro %}{{ h() }}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "wrapper loop preserves block runtime variables",
    t: "{% macro w() %}{% set x='W' %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% set x='B' %}{% call w() %}{{ x }}{% endcall %}{% endblock %}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "wrapper loop preserves inherited block super",
    t: "{% extends 'child' %}{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% call w() %}{{ caller is defined }}{% endcall %}{{ super() }}{% endblock %}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
  },
  {
    name: "nested call inside block and wrapper loop",
    t: "{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% macro v() %}{% for j in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% call w() %}A{{ caller is defined }}{% call v() %}B{{ caller is defined }}{% endcall %}{% endcall %}{% endblock %}",
    m: {"base": "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}", "child": "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}", "grand": "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}", "great": "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"},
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
