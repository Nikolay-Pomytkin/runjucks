import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import rj from '../index.js';

const require = createRequire(import.meta.url);
const nunjucks = require('nunjucks');

const cases = [
  "{{ (items|reverse)|first == items[3] }}|{{ (items|reverse)|last == items[0] }}",
  "{{ (items|reverse|reverse)|first == items[0] }}|{{ (items|reverse|reverse)|last == items[3] }}",
  "{{ (items|reverse|list)|first == items[3] }}|{{ (items|list|reverse)|last == items[0] }}",
  "{{ (items|reverse)|first == items[0] }}|{{ (items|reverse)|last == items[3] }}",
  "{% set a=[1] %}{% set b=[2] %}{{ ([a,b]|reverse)|first == b }}|{{ ([a,b]|reverse)|last == a }}",
  "{{ ([]|reverse)|first }}|{{ ([]|reverse)|last }}|{{ ([[1]]|reverse)|first }}",
  "{{ (items|last == items[3]) }}",
  "{% macro m(p) %}{{ p==glob }}{% endmacro %}{{ m(glob) }}",
  "{% macro m(p) %}{{ p==glob }}{% endmacro %}{{ m((glob)) }}",
  "{% macro m(p) %}{{ p==glob }}{% endmacro %}{{ m(p=glob) }}",
  "{% macro m(p) %}{{ p==obj }}|{{ p.x==obj.x }}|{{ p.arr==obj.arr }}|{{ p.arr[0]==obj.arr[0] }}{% endmacro %}{{ m(obj) }}",
  "{% macro m(p) %}{{ p==empty }}|{{ p==emptyObj }}{% endmacro %}{{ m(empty) }}|{{ m(emptyObj) }}",
  "{% macro m(p) %}{{ p==glob }}|{{ p==[[1],[2]] }}{% endmacro %}{{ m([[1],[2]]) }}|{{ m(glob=[1,2]) }}",
  "{% macro m(p) %}{{ p==glob }}{% endmacro %}{% set glob=[1,2] %}{{ m(glob) }}",
  "{% macro c() %}{{caller(glob)}}|{{caller(p=obj)}}{% endmacro %}{% call(p) c() %}{{p==glob}},{{p==obj}}{% endcall %}",
  "{% macro outer(p) %}{{ inner(p) }}{% endmacro %}{% macro inner(q) %}{{q==glob}}{% endmacro %}{{ outer(glob) }}",
  "{% for x in [glob] %}{% macro m(p) %}{{p==glob}}{% endmacro %}{{m(x)}}{% endfor %}",
  "{% set v=[glob] %}{% macro m(p) %}{{p[0]==glob}}{% endmacro %}{{m(glob=1)}}"
];

function setup(env) {
  env.addGlobal('glob', [[1], [2]]);
  env.addGlobal('obj', { x: { k: 1 }, arr: [[2], [3]] });
  env.addGlobal('empty', []);
  env.addGlobal('emptyObj', {});
  return env;
}

for (const tpl of cases) {
  test('reversed and global identities match Nunjucks: ' + tpl, async () => {
    const reference = setup(new nunjucks.Environment(null, { autoescape: false }));
    const actual = setup(new rj.Environment(null, { autoescape: false }));
    const context = () => ({ items: [[1], [2], [3], [4]] });
    const expected = reference.renderString(tpl, context());
    assert.equal(actual.renderString(tpl, context()), expected);
    assert.equal(await actual.renderStringAsync(tpl, context()), expected);

    actual.addAsyncFilter('awaited', (v) => v);
    assert.equal(
      await actual.renderStringAsync("{% set forced = 1 | awaited %}" + tpl, context()),
      expected,
    );
  });
}

test('asynchronous evaluation preserves reversed and global identities', async () => {
  const reference = setup(new nunjucks.Environment(null, { autoescape: false }));
  const actual = setup(new rj.Environment(null, { autoescape: false }));
  let calls = 0;
  actual.addAsyncFilter('awaited', (v) => {
    calls++;
    return v;
  });
  actual.addAsyncGlobal('wait', () => '');

  const macroCases = [
    ['{% macro m(p, other) %}{{ p == glob }}|{{ p[0] == glob[0] }}{% endmacro %}', '{{ m(glob, 1) }}', '{{ m(glob, 1 | awaited) }}'],
    ['{% macro m(p, other) %}{{ p == obj }}|{{ p.x == obj.x }}{% endmacro %}', '{{ m(p=obj, other=1) }}', '{{ m(p=obj, other=1 | awaited) }}'],
  ];
  for (const [def, syncCall, asyncCall] of macroCases) {
    assert.equal(await actual.renderStringAsync(def + asyncCall, {}), reference.renderString(def + syncCall, {}), def + asyncCall);
  }

  const pendingCases = [
    '{% macro m(p) %}{{ p == glob }}{{ wait() }}{% endmacro %}{{ m(glob) }}',
    '{% macro c() %}{{ caller(obj) }}{% endmacro %}{% call(p) c() %}{{ p == obj }}|{{ p.x == obj.x }}{{ wait() }}{% endcall %}',
  ];
  reference.addGlobal('wait', () => '');
  for (const tpl of pendingCases) {
    assert.equal(await actual.renderStringAsync(tpl, {}), reference.renderString(tpl, {}), tpl);
  }

  const context = () => ({ items: [[1], [2], [3], [4]] });
  const reverse = '{{ (items | reverse(1)) | first == items[3] }}|{{ (items | reverse(1)) | last == items[0] }}';
  assert.equal(
    await actual.renderStringAsync(reverse.replaceAll('reverse(1)', 'reverse(1 | awaited)'), context()),
    reference.renderString(reverse, context()),
  );
  assert.ok(calls >= 4);
});

test('block tags closed by variable delimiters are rejected like Nunjucks', async () => {
  const reference = new nunjucks.Environment(null, { autoescape: false });
  const actual = new rj.Environment(null, { autoescape: false });
  for (const tpl of [
    '{% if x }}y{% endif %}',
    '{% if true - }}y{% endif %}',
    '{% endif }}',
    '{% set a=1 -}}',
    '{% set a = {k: {q: 1}} %}',
  ]) {
    assert.throws(() => reference.renderString(tpl, { x: 1 }), undefined, tpl);
    assert.throws(() => actual.renderString(tpl, { x: 1 }), undefined, tpl);
    await assert.rejects(async () => actual.renderStringAsync(tpl, { x: 1 }), undefined, tpl);
  }
});
