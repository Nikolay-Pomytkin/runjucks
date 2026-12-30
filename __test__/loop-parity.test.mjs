import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import nunjucks from 'nunjucks';
import { Environment } from '../index.js';

// Differential parity for `{% for %}`, `{% asyncEach %}` and `{% asyncAll %}` against Nunjucks 3.2.4.
const cases = [
  ["{% for x in xs %}{{ x }},{% else %}E{% endfor %}", { xs: [1, 2, 3] }],
  ["{% for x in xs %}{{ x }},{% else %}E{% endfor %}", { xs: [] }],
  ["{% for x in xs %}{{ x }},{% else %}E{% endfor %}", { xs: null }],
  ["{% for x in xs %}{{ x }},{% else %}E{% endfor %}", {}],
  ["{% for x in xs %}{{ x }},{% else %}E{% endfor %}", { xs: 'abc' }],
  ["{% for k, v in xs %}{{ k }}={{ v }},{% else %}E{% endfor %}", { xs: 'ab' }],
  ["{% for x in xs | safe %}[{{ x }}]{% endfor %}", { xs: 'a😀b' }],
  ["{% for k, v in xs | safe %}[{{ k }}={{ v }}]{% endfor %}", { xs: 'ab' }],
  ["{% for x in xs %}{{ loop.index }}/{{ loop.index0 }}/{{ loop.revindex }}/{{ loop.revindex0 }}/{{ loop.first }}/{{ loop.last }}/{{ loop.length }};{% endfor %}", { xs: ['a', 'b', 'c'] }],
  ["{% for x in xs %}{{ loop | dump | safe }}{% endfor %}", { xs: [1, 2] }],
  ["{% for k, v in xs %}{{ k }}={{ v }};{% endfor %}", { xs: { b: 1, a: 2 } }],
  ["{% for x in xs %}{{ x }};{% else %}E{% endfor %}", { xs: { length: 2, 0: 'p', 1: 'q' } }],
  ["{% for x in xs %}{{ x }};{% else %}E{% endfor %}", { xs: { length: 0 } }],
  ["{% for x in xs %}{% set loop = {'index': 99} %}{{ loop.index }};{% endfor %}", { xs: [1, 2] }],
  ["{% for x in xs %}{% for y in loop %}{{ y }}{% else %}empty{% endfor %}{% endfor %}", { xs: [1], loop: ['wrong'] }],
  ["{% for row in rows %}{{ row.name }}{% if loop.first %}{% set rows = [{'name': 'replaced'}] %}{% endif %},{% endfor %}|{{ rows[0].name }}", { rows: [{ name: 'a' }, { name: 'b' }] }],
  ["{% for x in xs %}{% set x = 'X' %}{{ x }};{% endfor %}|{{ x }}", { xs: ['a', 'b'] }],
  ["{% for g in groups %}O{{ loop.index }}({% for x in g %}{{ loop.index }}{{ x }}{% endfor %})E{{ loop.last }};{% endfor %}", { groups: [['a', 'b'], ['c']] }],
  ["{% macro m() %}{{ caller() }}{% endmacro %}{% for r in rows %}{% call m() %}{{ r }}{% endcall %};{% endfor %}", { rows: ['a', 'b'] }],
  ["{% macro m() %}{{ caller() }}{% endmacro %}{% for r in rows %}{% call m() %}{% set r = 'X' %}{% endcall %}{{ r }};{% endfor %}", { rows: ['a', 'b'] }],
  ["{% macro m() %}{{ caller() }}{% endmacro %}{% for r in rows %}{% set t = r + '!' %}{% call m() %}[{{ t }}]{% endcall %}{% endfor %}", { rows: ['a', 'b'] }],
  ["{% macro m(r) %}{{ caller() }}|{{ r }}{% endmacro %}{% for r in rows %}{% call m('P') %}{{ r }}{% endcall %};{% endfor %}", { rows: ['a', 'b'] }],
  ["{% set v = 'outer' %}{% macro m() %}{% set v = 'macro' %}{{ caller() }}{% endmacro %}{% call m() %}{{ v }}{% endcall %}", {}],
  ["{% macro wrap(prefix) %}[{{ prefix }}:{{ caller('ok') }}]{% endmacro %}{% for r in rows %}{% call(tag) wrap(r.id) %}{{ r.name }}-{{ tag }}{% endcall %}{% endfor %}", { rows: [{ id: 1, name: 'a' }, { id: 2, name: 'b' }] }],
  ["{% macro m() %}{{ caller() }}{% endmacro %}{% macro n() %}{% for r in rows %}{% call m() %}{{ r }}{% endcall %}{% endfor %}{% endmacro %}{{ n() }}", { rows: ['a', 'b'] }],
  ["{% for x in [1,2] %}{% for y in [] %}{% else %}{{loop.index}}/{{loop.length}};{% endfor %}{% endfor %}", {}],
  ["{% for y in [] %}{% else %}{{loop.index}}/{{loop.length}}{% endfor %}", {}],
  ["{% for y in none %}{% else %}[{{loop.index}}/{{loop.length}}]{% endfor %}", {}],
  ["{% asyncEach y in [] %}{% else %}[{{loop.index}}]{% endeach %}", {}],
  ["{% macro m(xs) %}{% for x in xs %}{{x}}{% else %}E{% endfor %}{% endmacro %}{{m([1])}}{{m(null)}}", {}],
  ["{% for x in '😀' %}[{{x}}|{{x|length}}]{% endfor %}", {}],
  ["{% for x in '😀' %}{{x}}{% endfor %}", {}],
  ["{% for i, x in '😀' %}[{{i}}={{x}}]{% endfor %}", {}],
  ["{% asyncEach i, x in s %}[{{i}}={{x}}]{% endeach %}", { s: '😀' }],
  ["{% for x in '😀' %}{{ x | dump | safe }}{% endfor %}", {}],
  ["{% for x in xs %}{% else %}{% set b = 2 %}{% endfor %}{{ b }}", { xs: [], b: 0 }],
  ["{% for y in [] %}{% else %}{{ loop is defined }}{% endfor %}", {}],
  ["{% asyncEach x in xs %}{{ x }},{% else %}E{% endeach %}", { xs: [1, 2] }],
  ["{% asyncEach x in xs %}{{ x }},{% else %}E{% endeach %}", { xs: [] }],
  ["{% asyncAll x in xs %}{{ x }},{% else %}E{% endall %}", { xs: [3, 4] }],
  ["{% asyncEach a, b in xs %}{{ a }}={{ b }},{% else %}E{% endeach %}", { xs: 'abc' }],
  ["{% asyncAll a, b in xs %}{{ a }}={{ b }},{% else %}E{% endall %}", { xs: 'abc' }],
  ["{% asyncEach x in xs %}{{ x }},{% else %}E{% endeach %}", { xs: '' }],
  ["{% asyncEach a, b in xs %}{{ a }}{{ b }}{% else %}E{% endeach %}", { xs: [['p', 'q'], ['r']] }],
  ["{% asyncEach k, v in xs %}{{ k }}={{ v }};{% else %}E{% endeach %}", { xs: { k: 'v' } }],
  ["{% asyncEach x in xs %}{{ loop.index }}{{ loop.length }}{% endeach %}|{% for y in xs %}{{ loop.index }}{% endfor %}", { xs: [1, 2] }],
  ["{% asyncEach x in xs %}{% set b = 2 %}{% endeach %}{{ b }}", { xs: [1], b: 0 }],
  ["{% asyncAll x in xs %}{% for y in ys %}{{ y }}{{ loop.index }}{% endfor %}{{ loop.index }};{% endall %}", { xs: [1, 2], ys: [7, 8] }],
];

function outcome(fn) {
  try {
    return { ok: fn() };
  } catch (e) {
    return { err: true };
  }
}

async function asyncOutcome(fn) {
  try {
    return { ok: await fn() };
  } catch (e) {
    return { err: true };
  }
}

function njAsync(env, src, ctx) {
  return new Promise((resolve, reject) => {
    env.renderString(src, structuredClone(ctx), (e, out) => (e ? reject(e) : resolve(out)));
  });
}

describe('for / asyncEach / asyncAll loop parity with Nunjucks 3.2.4', () => {
  const nj = new nunjucks.Environment(null, { autoescape: true });
  const rj = new Environment(null, { autoescape: true });
  for (const [src, ctx] of cases) {
    it(`${src} ${JSON.stringify(ctx)}`, async () => {
      const expectedSync = outcome(() => nj.renderString(src, structuredClone(ctx)));
      const expectedAsync = await asyncOutcome(() => njAsync(nj, src, ctx));
      const actualSync = outcome(() => rj.renderString(src, structuredClone(ctx)));
      const actualAsync = await asyncOutcome(() => rj.renderStringAsync(src, structuredClone(ctx)));
      if (expectedSync.err) {
        assert.ok(actualSync.err, `sync should fail like Nunjucks`);
      } else {
        assert.equal(actualSync.ok, expectedSync.ok, 'sync output');
      }
      if (expectedAsync.err) {
        assert.ok(actualAsync.err, `async should fail like Nunjucks`);
      } else {
        assert.equal(actualAsync.ok, expectedAsync.ok, 'async output');
      }
    });
  }

  it('sync render executes asyncEach like Nunjucks renderString', () => {
    const src = '{% asyncEach x in items %}{{ x }}{% endeach %}';
    const ctx = { items: [1, 2] };
    assert.equal(rj.renderString(src, ctx), nunjucks.renderString(src, ctx));
  });
});
