import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import nunjucks from 'nunjucks';
import { Environment } from '../index.js';
// Differential regressions against Nunjucks 3.2.4.
const callerCases = [
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% set a=0 %}{% for x in [1] %}{% set a=2 %}{% endfor %}{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% set a=0 %}{% for x in [1] %}{% for y in [2] %}{% set a=3 %}{% endfor %}{% endfor %}{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% set a=0 %}{% for x in [] %}{% else %}{% set a=4 %}{% endfor %}{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% set a=9 %}{% call m() %}{% set a=2 %}{{a}}{% endcall %}|{{a}}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% set a=9 %}{% call m() %}{% for x in [1] %}{% set a=2 %}{{a}}{% endfor %}{% endcall %}|{{a}}", {}],
  ["{% macro m() %}{% set a=7 %}{{caller()}}|{{a}}{% endmacro %}{% call m() %}{% set a=1 %}{% for x in [1] %}{% set a=2 %}{% endfor %}{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% for x in [1] %}{% set a=2 %}{{a}}{% endfor %}{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call(a) m() %}{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller(1)}}{% endmacro %}{% call(a) m() %}{% for x in [1] %}{% set a=2 %}{% endfor %}{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% for x in [1,2] %}{% call m() %}{% set x=8 %}{% endcall %}{{x}}{% endfor %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% set a=0 %}{% for x in [1] %}{% set a=2 %}{{a}}{% endfor %}{{a}}{% endcall %}", {"a":5}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% macro outer(a) %}{% call m() %}{% for x in [1] %}{% set a=2 %}{% endfor %}{{a}}{% endcall %}|{{a}}{% endmacro %}{{outer(1)}}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% set a=0 %}{% macro inner() %}{% set a=5 %}{{a}}{% endmacro %}{{inner()}}|{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% set a=0 %}{% block b %}{% set a=3 %}{{a}}{% endblock %}|{{a}}{% endcall %}", {}],
  ["{% macro m() %}{{ caller() }}{% endmacro %}{% for r in [1,2] %}{% set t = r + 10 %}{% call m() %}[{{ t }}|{{ t is defined }}|{{ r }}]{% endcall %}{% endfor %}", {"t":"context"}],
];

const unicodeCases = [
  ["{{ x }}", {"x":"\ue000"}],
  ["\ue000\ue7ff\ue800{{ \"\ue000\" }}", {}],
  ["{{ x }}{% for c in s %}{{c}}{% endfor %}{{y}}", {"x":"\ue000","s":"\ud83d\ude00","y":"\ue7ff\ue800"}],
  ["{% for c in s %}[{{c}}|{{c|length}}|{{c|dump|safe}}]{% endfor %}", {"s":"\ue000\ud83d\ude00\ue7ff\ue800"}],
  ["{% for c in s %}{{ c == x }},{{c|upper}},{{c|escape}},{{c|safe}};{% endfor %}", {"s":"\ue000\ud83d\ude00","x":"\ue000"}],
  ["{% set c %}{{x}}{% for c in s %}{{c}}{% endfor %}{{x}}{% endset %}{{c}}|{{c|length}}", {"x":"\ue000","s":"\ud83d\ude00"}],
  ["{% macro m() %}{{x}}{% for c in s %}{{c}}{% endfor %}{% endmacro %}{% set v=m() %}{{v}}|{{m()}}", {"x":"\ue000","s":"\ud83d\ude00"}],
  ["{% set a=\"\" %}{% for c in s %}{% set a=a+c %}{% endfor %}{{a}}", {"s":"\ue000\ud83d\ude00\ue7ff"}],
  ["{% for c in s %}{{ c ~ x }}{% endfor %}", {"s":"\ud83d\ude00","x":"\ue000"}],
  ["{% for c in s %}{{ c ~ x ~ c }}{% endfor %}", {"s":"\ud83d\ude00","x":"\ue000"}],
  ["{% for c in s %}{{ [c,x] | join(\"\") }}|{{ [c,x] }}|{{ [c,x]|dump|safe }}{% endfor %}", {"s":"\ud83d\ude00","x":"\ue000"}],
  ["{% filter upper %}{{x}}{% for c in s %}{{c}}{% endfor %}{% endfilter %}", {"x":"\ue000a","s":"\ud83d\ude00"}],
  ["{% for c in s %}{% for d in c %}{{d}}{% endfor %}{% endfor %}", {"s":"\ue000\ud83d\ude00"}],
  ["{% asyncEach c in s %}{{c}}{{x}}{% endeach %}", {"s":["\ue000","\ue800","a😀"],"x":"\ue7ff"}],
  ["{% asyncAll c in s %}{{c}}{{x}}{% endall %}", {"s":["\ue000","\ue800","a😀"],"x":"\ue7ff"}],
  ["{% for c in s %}{% if loop.first %}{{c}}{% endif %}{% endfor %}", {"s":"\ud83d\ude00"}],
  ["{% for k,c in s %}{{k}}:{{c}},{% endfor %}", {"s":"\ue000\ud83d\ude00"}],
  ["{{ x|dump|safe }} {{ xs|join(\"\") }}", {"x":"\ue000","xs":["\ue000","\ue7ff","\ue800"]}],
  ["{% for c in s %}{{ c|default(\"z\") }}{{ c|replace(c,\"R\") }}{{ [c]|first }}{% endfor %}", {"s":"\ud83d\ude00"}],
  ["{% for c in s %}{% if loop.index < 3 %}{% set z = c ~ x %}{{z|length}}{% endif %}{% endfor %}", {"s":"\ud83d\ude00","x":"\ue000"}],
];

function njAsync(env, src, ctx) {
  return new Promise((resolve, reject) => {
    env.renderString(src, structuredClone(ctx), (e, out) => (e ? reject(e) : resolve(out)));
  });
}

for (const autoescape of [true, false]) {
  for (const [title, cases] of [['caller-body assignments', callerCases], ['private-use characters and surrogate units', unicodeCases]]) {
    describe(title + ' (autoescape: ' + autoescape + ')', () => {
      const nj = new nunjucks.Environment(null, { autoescape });
      const rj = new Environment(null, { autoescape });
      for (const [src, ctx] of cases) {
        it(JSON.stringify(src), async () => {
          const expected = await outcome(() => nj.renderString(src, structuredClone(ctx)));
          const expectedAsync = await outcome(() => njAsync(nj, src, ctx));
          assert.deepEqual(await outcome(() => rj.renderString(src, structuredClone(ctx))), expected, 'sync output');
          assert.deepEqual(await outcome(() => rj.renderStringAsync(src, structuredClone(ctx))), expectedAsync, 'async output');
        });
      }
    });
  }
}

async function outcome(fn) {
  try {
    return { ok: await fn() };
  } catch {
    return { err: true };
  }
}

describe('adjacent surrogate units and repeated renders', () => {
  const src = '{% for c in s %}{{ c }}{% endfor %}|{{ x }}';
  const cases = [
    { s: '\ud83d'.concat('\ude00'), x: '\ue800\ue801' },
  ];
  it('preserves code units across successive sync and async renders', async () => {
    const nj = new nunjucks.Environment(null, { autoescape: true });
    const rj = new Environment(null, { autoescape: true });
    const templates = [src, '{% for c in emoji %}{{ c }}{% endfor %}', src, '{{ x }}'];
    for (const ctx0 of cases) {
      const ctx = { ...ctx0, emoji: '😀' };
      for (const t of templates) {
        assert.equal(rj.renderString(t, ctx), nj.renderString(t, ctx));
        assert.equal(await rj.renderStringAsync(t, ctx), await njAsync(nj, t, ctx));
      }
    }
    const templatesMap = { base: src };
    rj.setTemplateMap(templatesMap);
    const ctx = { s: '😀', x: '\ue000' };
    const expected = ctx.s + '|' + ctx.x;
    assert.equal(rj.renderTemplate('base', ctx), expected);
    assert.equal(await rj.renderTemplateAsync('base', ctx), expected);
  });

  it('updates an existing caller local inside a nested loop', async () => {
    const t = '{% macro m() %}{{caller()}}{% endmacro %}{% call m() %}{% set a=0 %}{% for x in [1] %}{% set a=2 %}{% endfor %}{{a}}{% endcall %}';
    const nj = new nunjucks.Environment(null, { autoescape: true });
    const rj = new Environment(null, { autoescape: true });
    assert.equal(nj.renderString(t, {}), '2');
    assert.equal(rj.renderString(t, {}), '2');
    assert.equal(await rj.renderStringAsync(t, {}), '2');
  });
});

describe('filters and attributes on mixed surrogate strings', () => {
  const expressions = [
    's|first', 's|last', 's|reverse', 's|list', 's|length',
    's|upper', 's|lower', 's|trim', 's|replace(x, x)', 's|center(7)',
    '[s, x]|join(c)', '[s, x]|sort', '[s, x]|sort(true, true)',
    '[s, x]|dictsort', '{a: s, b: x}|dictsort(false, "value")',
    's.length', 's.0', 's.1', 's.3', 's.missing',
    "s['length']", "s['1']", 'c.length', '(c ~ x).length',
    '(s|safe).length', 's|urlencode', '[c]|urlencode'
  ];
  const nj = new nunjucks.Environment(null, { autoescape: true });
  const rj = new Environment(null, { autoescape: true });
  for (const expression of expressions) {
    it(expression, async () => {
      const src = '{% for c in emoji %}{% set s = c ~ x ~ "a" %}{{ ' + expression + '|safe }};{% endfor %}';
      const ctx = { emoji: '😀', x: '\ue000\ue800\uf8ff' };
      assert.deepEqual(
        await outcome(() => rj.renderString(src, ctx)),
        await outcome(() => nj.renderString(src, ctx)),
        'sync output'
      );
      assert.deepEqual(
        await outcome(() => rj.renderStringAsync(src, ctx)),
        await outcome(() => njAsync(nj, src, ctx)),
        'async output'
      );
    });
  }

  it('reads nested and conditional attributes like string properties', async () => {
    const src = '{% for c in emoji %}{% set o = {v: c ~ x} %}{{ o.v.length }}|{% if c.length == 1 %}one{% endif %}|{{ c.length|string }};{% endfor %}';
    const ctx = { emoji: '😀', x: '\ue000' };
    assert.equal(rj.renderString(src, ctx), nj.renderString(src, ctx));
    assert.equal(await rj.renderStringAsync(src, ctx), await njAsync(nj, src, ctx));
  });

  it('preserves the first and last private-use characters', async () => {
    const src = '{% for c in "😀" %}{% set s = c ~ x %}{{ s|last }}{{ s|reverse }}{% endfor %}';
    const ctx = { x: '\ue000' };
    const expected = nj.renderString(src, ctx);
    assert.equal(rj.renderString(src, ctx), expected);
    assert.equal(await rj.renderStringAsync(src, ctx), expected);
  });
});

describe('tests, comparisons, and callbacks for surrogate strings', () => {
  const nj = new nunjucks.Environment(null, { autoescape: true });
  const rj = new Environment(null, { autoescape: true });
  const expressions = [
    'c is string', 'c is iterable', 'c is mapping', 'c is lower', 'c is upper',
    '(c|safe) is mapping', '(c|safe) is string',
    'c == r', 'c != r', 'c == (c ~ "")', 'c is equalto(c ~ "")',
    'c < r', 'c > r', 'c is lessthan(r)', 'c in [c, r]', 'r in [c]',
    'c in (c ~ r)', 'r in (c ~ r)', 'c == 0', 'c == none', 'c == [c]'
  ];
  for (const expression of expressions) {
    it(expression, async () => {
      const src = '{% for c in emoji %}{{ ' + expression + ' }};{% endfor %}';
      const ctx = { emoji: '😀', r: '\ufffd' };
      assert.deepEqual(await outcome(() => rj.renderString(src, ctx)),
        await outcome(() => nj.renderString(src, ctx)), 'sync output');
      assert.deepEqual(await outcome(() => rj.renderStringAsync(src, ctx)),
        await outcome(() => njAsync(nj, src, ctx)), 'async output');
    });
  }

  it('passes exact strings to sync and async filters, tests, and globals', async () => {
    const env = new Environment(null, { autoescape: true });
    const describeValue = (v, nested = {}) => [
      typeof v,
      typeof v === 'string' ? v.charCodeAt(0) : '',
      typeof (nested.list || [])[0]
    ].join(':');
    env.addFilter('inspect', (v, list) => describeValue(v.toUpperCase(), { list }));
    env.addAsyncFilter('inspectAsync', (v, list) => describeValue(v.toUpperCase(), { list }));
    env.addTest('customString', v => typeof v === 'string');
    env.addGlobal('inspectGlobal', v => describeValue(v));

    const sync = '{% for c in emoji %}{{ c|inspect([c]) }}|{{ c is customString }}|{{ inspectGlobal(c) }};{% endfor %}';
    const ctx = { emoji: '😀' };
    const expectedSync = 'string:55357:string|true|string:55357:undefined;string:56832:string|true|string:56832:undefined;';
    assert.equal(env.renderString(sync, ctx), expectedSync);
    assert.equal(await env.renderStringAsync(sync, ctx), expectedSync);

    const asyncSrc = '{% for c in emoji %}{% filter inspectAsync([c]) %}{{ c }}{% endfilter %}|{{ c|inspectAsync([c]) }};{% endfor %}';
    assert.equal(await env.renderStringAsync(asyncSrc, ctx),
      'string:55357:string|string:55357:string;string:56832:string|string:56832:string;');
  });
});

describe('callback return values and repeated caller invocations', () => {
  it('preserves surrogate units returned by callbacks', async () => {
    const nj = new nunjucks.Environment(null, { autoescape: true });
    const rj = new Environment(null, { autoescape: true });
    for (const env of [nj, rj]) {
      env.addFilter('identity', v => v);
      env.addFilter('nested', v => ({ list: [v, '\ufffd'] }));
      env.addFilter('safeIdentity', v => new nunjucks.runtime.SafeString(v));
      env.addGlobal('globalIdentity', v => v);
    }
    rj.addAsyncFilter('asyncIdentity', v => v);
    const cases = [
      ['{% for c in emoji %}{{ c|identity }}{% endfor %}', '😀'],
      ['{% for c in emoji %}{{ globalIdentity(c) }}{% endfor %}', '😀'],
      ['{% for c in emoji %}{{ (c|nested).list[0] }}{{ (c|nested).list[1] }}{% endfor %}', null],
      ['{% for c in emoji %}{{ c|safeIdentity }}{% endfor %}', '😀'],
      ['{{ x|identity }}', '\ufffd\ue000']
    ];
    const ctx = { emoji: '😀', x: '\ufffd\ue000' };
    for (const [src, literal] of cases) {
      const expected = nj.renderString(src, ctx);
      if (literal !== null) assert.equal(expected, literal);
      assert.equal(rj.renderString(src, ctx), expected, src);
      assert.equal(await rj.renderStringAsync(src, ctx), expected, src);
    }
    const src = '{% for c in emoji %}{% filter asyncIdentity %}{{ c }}{% endfilter %}{% endfor %}|{% for c in emoji %}{{ c|asyncIdentity }}{% endfor %}';
    assert.equal(await rj.renderStringAsync(src, ctx), '😀|😀');
  });

  it('starts each caller invocation with fresh loop lengths', async () => {
    const nj = new nunjucks.Environment(null, { autoescape: true });
    const rj = new Environment(null, { autoescape: true });
    const src = '{% macro m() %}{{caller([1])}}{{caller(null)}}{% endmacro %}{% call(xs) m() %}{% for x in xs %}{{x}}{% else %}E{% endfor %}{% endcall %}';
    assert.equal(nj.renderString(src, {}), '1E');
    assert.equal(rj.renderString(src, {}), '1E');
    assert.equal(await rj.renderStringAsync(src, {}), '1E');

    const outer = '{% macro m() %}{{ caller() }}{% endmacro %}{% for i in [1] %}{% for x in [1] %}{{x}}{% else %}O{% endfor %}{% call m() %}{% for x in [2] %}{{x}}{% else %}I{% endfor %}{% endcall %}{% for x in none %}{{x}}{% else %}O{% endfor %}{% endfor %}';
    assert.equal(rj.renderString(outer, {}), nj.renderString(outer, {}));
    assert.equal(await rj.renderStringAsync(outer, {}), await njAsync(nj, outer, {}));
  });
});

describe('empty loop bodies and autoescaped filter fast paths', () => {
  const cases = [
    ["{% for x in [1] %}{% endfor %}{% for y in none %}{% else %}E{% endfor %}", {}],
    ["{% for x in xs %}{% endfor %}{% for y in missing %}{% else %}E{% endfor %}", {"xs": [1]}],
    ["{% for x in [1] %}{% endfor %}{% for y in [2] %}{% endfor %}{% for z in none %}{% else %}E{% endfor %}", {}],
    ["{% for i in [[1],none] %}{% for x in i %}{% else %}E{% endfor %}{% endfor %}", {}],
    ["{% for i in [1,2] %}{% for x in i %}{% endfor %}{% for y in none %}{% else %}E{% endfor %}{% endfor %}", {}],
    ["{% for k,x in {'a':1} %}{% endfor %}{% for k,y in none %}{% else %}E{% endfor %}", {}],
    ["{% macro m() %}{% for x in [1] %}{% endfor %}{% for y in none %}{% else %}E{% endfor %}{% endmacro %}{{m()}}", {}],
    ["{{ '\ue000<&\ue7ff\ue800\ue801 a'|upper }}", {}],
    ["{{ x|upper }}", {"x": "\ue000<&\ue7ff\ue800\ue801 a"}],
    ["{{ '\ue000<&\ue7ff\ue800\ue801 a'|lower }}", {}],
    ["{{ x|lower }}", {"x": "\ue000<&\ue7ff\ue800\ue801 a"}],
    ["{{ '\ue000<&\ue7ff\ue800\ue801 a'|capitalize }}", {}],
    ["{{ x|capitalize }}", {"x": "\ue000<&\ue7ff\ue800\ue801 a"}],
    ["{{ '\ue000<&\ue7ff\ue800\ue801 a'|title }}", {}],
    ["{{ x|title }}", {"x": "\ue000<&\ue7ff\ue800\ue801 a"}],
    ["{{ '\ue000<&\ue7ff\ue800\ue801 a'|trim }}", {}],
    ["{{ x|trim }}", {"x": "\ue000<&\ue7ff\ue800\ue801 a"}],
    ["{{ ' \ue000\ue800<'|trim|upper|lower }}|{{ '\ue800'|length }}", {}],
    ["{% for c in emoji %}{{ '\ue000<'|upper }}{{c}}{{ '\ue800'|lower }}{% endfor %}", {"emoji": "\ud83d\ude00"}]
  ];
  for (const autoescape of [true, false]) {
    const nj = new nunjucks.Environment(null, { autoescape });
    const rj = new Environment(null, { autoescape });
    // Compare HTML escaping with autoescape enabled; retain private-use coverage in both modes.
    const selected = autoescape ? cases : JSON.parse(JSON.stringify(cases).replace(/[<&]/g, ':'));
    for (const [src, ctx] of selected) {
      it(JSON.stringify(src) + ' (autoescape: ' + autoescape + ')', async () => {
        assert.deepEqual(await outcome(() => rj.renderString(src, structuredClone(ctx))),
          await outcome(() => nj.renderString(src, structuredClone(ctx))), 'sync output');
        assert.deepEqual(await outcome(() => rj.renderStringAsync(src, structuredClone(ctx))),
          await outcome(() => njAsync(nj, src, ctx)), 'async output');
      });
    }
  }
});

// Nunjucks fails when an async loop is placed directly inside a synchronous for loop,
// including for ordinary strings. Positive async iteration cases invoke a macro instead.
describe('surrogate strings in regular expressions and async loops', () => {
  const cases = [
  "{% for c in s %}{{ c|replace(r/./g,'X') }}{% endfor %}",
  "{% for c in s %}{{ c|replace(r/Z/g,'X') }}{% endfor %}",
  "{% for c in s %}{{ c|replace(r/Z/,'X')|dump|safe }}{% endfor %}",
  "{% for c in s %}{{ c|replace(r/(.)/, '$&$1$1') }}{% endfor %}",
  "{% for c in s %}{{ (c ~ 'a' ~ c)|replace(r/a/, '$`:$\\'') }}{% endfor %}",
  "{% for c in s %}{{ (c ~ 'a')|replace(r/(?<n>a)/, '[$<n>]') }}{% endfor %}",
  "{% for c in s %}{{ (c ~ '\ue000\ue800')|replace(r/\ue000/, '[') }}{% endfor %}",
  "{% for c in s %}{{ (c ~ '\ue000\ue800')|replace(r/Z/, '[') }}{% endfor %}",
  "{% for c in s %}{{ c|safe|replace(r/./, c) }}{% endfor %}",
  "{% for c in s %}{{ '<>'|replace(r/./g,c) }}{% endfor %}",
  "{% for c in s %}{{ '<>'|replace(r/<>/, [c, 'z', none]) }}{% endfor %}",
  "{% for c in s %}{{ c|replace(r/(?:)/g, '-')|dump|safe }}{% endfor %}",
  "{% for c in s %}{{ (c ~ c)|replace(r/./u, 'Y') }}{% endfor %}",
  "{% for c in s %}{{ r/[\\uD800-\\uDFFF]/.test(c) }}{% endfor %}",
  "{% for c in s %}{{ r/\\uFFFD/.test(c) }}{% endfor %}",
  "{% for c in s %}{{ r/[\\uD800-\\uDFFF]/u.test(c) }}{% endfor %}",
  "{% for c in s %}{{ c|replace(r/\\uFFFD/g,'wrong') }}{% endfor %}",
  "{% for c in s %}{{ c|replace(r/./y,c ~ '!')|replace(r/./g,'Q') }}{% endfor %}",
  "{{ '\ud83d\ude00'|replace(r/\\uDE00/,'') }}",
  "{{ '\ud83d\ude00'|replace(r/\\uD83D/,'X') }}",
  "{{ '\ud83d\ude00'|replace(r/(?:)/g,'-') }}",
  "{{ '\ud83d\ude00'|replace(r/(?:)/gu,'-') }}",
  "{% set h = s|first %}{% set l = s|last %}{{ (h ~ 'a' ~ l)|replace(r/a/,'') }}",
  "{{ s|replace(r/./g, 'X') }}{{ p|replace(r/a/,'b') }}",
  "{% for c in s %}{% asyncEach q in c %}[{{q|dump|safe}}]{% endeach %};{% endfor %}",
  "{% for c in s %}{% asyncEach q in c %}[{{q|dump|safe}}]{% else %}E{% endeach %};{% endfor %}",
  "{% macro m(c) %}{% asyncEach q in c %}[{{q|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncEach q in (c ~ c) %}[{{q|dump|safe}}]{% endeach %};{% endfor %}",
  "{% for c in s %}{% asyncEach q in (c ~ c) %}[{{q|dump|safe}}]{% else %}E{% endeach %};{% endfor %}",
  "{% macro m(c) %}{% asyncEach q in (c ~ c) %}[{{q|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncEach q in (c ~ '\ue000') %}[{{q|dump|safe}}]{% endeach %};{% endfor %}",
  "{% for c in s %}{% asyncEach q in (c ~ '\ue000') %}[{{q|dump|safe}}]{% else %}E{% endeach %};{% endfor %}",
  "{% macro m(c) %}{% asyncEach q in (c ~ '\ue000') %}[{{q|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncEach k,v in c %}[{{k|dump|safe}},{{v|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncEach k,v in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncEach k,v in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncEach k,v,w in c %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endeach %};{% endfor %}",
  "{% for c in s %}{% asyncEach k,v,w in c %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% else %}E{% endeach %};{% endfor %}",
  "{% macro m(c) %}{% asyncEach k,v,w in c %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncEach k,v,w in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endeach %};{% endfor %}",
  "{% for c in s %}{% asyncEach k,v,w in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% else %}E{% endeach %};{% endfor %}",
  "{% macro m(c) %}{% asyncEach k,v,w in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncEach k,v,w in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endeach %};{% endfor %}",
  "{% for c in s %}{% asyncEach k,v,w in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% else %}E{% endeach %};{% endfor %}",
  "{% macro m(c) %}{% asyncEach k,v,w in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncEach k,v in c|safe %}[{{k}},{{v}}]{% endeach %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncAll q in c %}[{{q|dump|safe}}]{% endall %};{% endfor %}",
  "{% for c in s %}{% asyncAll q in c %}[{{q|dump|safe}}]{% else %}E{% endall %};{% endfor %}",
  "{% macro m(c) %}{% asyncAll q in c %}[{{q|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncAll q in (c ~ c) %}[{{q|dump|safe}}]{% endall %};{% endfor %}",
  "{% for c in s %}{% asyncAll q in (c ~ c) %}[{{q|dump|safe}}]{% else %}E{% endall %};{% endfor %}",
  "{% macro m(c) %}{% asyncAll q in (c ~ c) %}[{{q|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncAll q in (c ~ '\ue000') %}[{{q|dump|safe}}]{% endall %};{% endfor %}",
  "{% for c in s %}{% asyncAll q in (c ~ '\ue000') %}[{{q|dump|safe}}]{% else %}E{% endall %};{% endfor %}",
  "{% macro m(c) %}{% asyncAll q in (c ~ '\ue000') %}[{{q|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncAll k,v in c %}[{{k|dump|safe}},{{v|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncAll k,v in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncAll k,v in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncAll k,v,w in c %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endall %};{% endfor %}",
  "{% for c in s %}{% asyncAll k,v,w in c %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% else %}E{% endall %};{% endfor %}",
  "{% macro m(c) %}{% asyncAll k,v,w in c %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncAll k,v,w in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endall %};{% endfor %}",
  "{% for c in s %}{% asyncAll k,v,w in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% else %}E{% endall %};{% endfor %}",
  "{% macro m(c) %}{% asyncAll k,v,w in (c ~ c) %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% for c in s %}{% asyncAll k,v,w in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endall %};{% endfor %}",
  "{% for c in s %}{% asyncAll k,v,w in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% else %}E{% endall %};{% endfor %}",
  "{% macro m(c) %}{% asyncAll k,v,w in (c ~ '\ue000') %}[{{k|dump|safe}},{{v|dump|safe}},{{w|dump|safe}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{% macro m(c) %}{% asyncAll k,v in c|safe %}[{{k}},{{v}}]{% endall %};{% endmacro %}{% for c in s %}{{m(c)}}{% endfor %}",
  "{{ s|first }}|{{ s|last }}|{{ s[0] }}|{{ s[1] }}",
  "{% set h = s|first %}{% set l = s|last %}{{ (h ~ 'a' ~ l)|replace(r/a/,'') }}",
  "{{ ('a' ~ s)|reverse|dump|safe }}{{ (s ~ p)|reverse|length }}",
];
  for (const autoescape of [true, false]) {
    const nj = new nunjucks.Environment(null, { autoescape });
    const rj = new Environment(null, { autoescape });
    for (const src of cases) {
      it(JSON.stringify(src) + ' (autoescape: ' + autoescape + ')', async () => {
        const context = { s: '😀', p: 'a' };
        assert.deepEqual(await outcome(() => rj.renderString(src, structuredClone(context))),
          await outcome(() => nj.renderString(src, structuredClone(context))), 'sync output');
        assert.deepEqual(await outcome(() => rj.renderStringAsync(src, structuredClone(context))),
          await outcome(() => njAsync(nj, src, context)), 'async output');
      });
    }
  }
});

describe('mixed surrogate values in reverse and sort filters', () => {
  const cases = [
  "{% for c in s %}{{ (c ~ s)|reverse|dump|safe }};{% endfor %}",
  "{% for c in s %}{{ (c ~ s)|reverse }};{% endfor %}",
  "{% for c in s %}{{ (c ~ s)|sort|join('') }};{% endfor %}",
  "{% for c in s %}{{ (c ~ 'z😀A')|sort(false, true)|join('') }};{% endfor %}",
  "{% for c in s %}{{ (c ~ 'z😀A')|sort(true, false)|join('') }};{% endfor %}",
  "{% for c in s %}{{ (c ~ 'z😀A')|sort(true, true)|dump|safe }};{% endfor %}",
  "{% for c in s %}{{ (c ~ 'z😀A')|sort|reverse|dump|safe }};{% endfor %}",
  "{% for c in s %}{{ (c ~ s)|first }}{{ (c ~ s)|last }}{{ ('😀' ~ c)|last }};{% endfor %}",
  "{% for c in s %}{{ ((c ~ s)|reverse ~ s)|reverse|dump|safe }};{% endfor %}",
  "{% for c in s %}{{ dictsort({'a': c, 'b': 'z'})|dump|safe }};{% endfor %}",
  "{{ s|reverse|dump|safe }}{{ s|sort|join('') }}{{ ('x' ~ s)|reverse }}",
  "{% for c in s %}{{ (c ~ s)|reverse|safe|dump|safe }}{{ (c ~ s)|sort(false,false,'')|join(',') }};{% endfor %}"
];
  for (const autoescape of [true, false]) {
    const nj = new nunjucks.Environment(null, { autoescape });
    const rj = new Environment(null, { autoescape });
    for (const src of cases) {
      it(JSON.stringify(src) + ' (autoescape: ' + autoescape + ')', async () => {
        const ctx = { s: String.fromCharCode(0xd83d, 0xde00) };
        assert.deepEqual(await outcome(() => rj.renderString(src, structuredClone(ctx))),
          await outcome(() => nj.renderString(src, structuredClone(ctx))), 'sync output');
        assert.deepEqual(await outcome(() => rj.renderStringAsync(src, structuredClone(ctx))),
          await outcome(() => njAsync(nj, src, ctx)), 'async output');
      });
    }
  }
});

describe('code-point iteration of SafeStrings containing lone surrogates', () => {
  const cases = [
  "{% for c in s %}{% for x in (c ~ s)|safe %}{{loop.length}}:{{x|length}}:{{x|dump|safe}};{% endfor %}|{% endfor %}",
  "{% macro m(c) %}{% asyncEach x in (c ~ s)|safe %}{{x|length}}:{{x|dump|safe}};{% endeach %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% macro m(c) %}{% asyncAll x in (c ~ s)|safe %}{{x|length}}:{{x|dump|safe}};{% endall %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% for c in s %}{% for x,y in (c ~ s)|safe %}{{x|dump|safe}},{{y|dump|safe}};{% endfor %}|{% endfor %}",
  "{% for c in s %}{% for x in (s ~ c)|safe %}{{loop.length}}:{{x|length}}:{{x|dump|safe}};{% endfor %}|{% endfor %}",
  "{% macro m(c) %}{% asyncEach x in (s ~ c)|safe %}{{x|length}}:{{x|dump|safe}};{% endeach %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% macro m(c) %}{% asyncAll x in (s ~ c)|safe %}{{x|length}}:{{x|dump|safe}};{% endall %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% for c in s %}{% for x,y in (s ~ c)|safe %}{{x|dump|safe}},{{y|dump|safe}};{% endfor %}|{% endfor %}",
  "{% for c in s %}{% for x in (c ~ '' ~ s ~ c ~ 'a')|safe %}{{loop.length}}:{{x|length}}:{{x|dump|safe}};{% endfor %}|{% endfor %}",
  "{% macro m(c) %}{% asyncEach x in (c ~ '' ~ s ~ c ~ 'a')|safe %}{{x|length}}:{{x|dump|safe}};{% endeach %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% macro m(c) %}{% asyncAll x in (c ~ '' ~ s ~ c ~ 'a')|safe %}{{x|length}}:{{x|dump|safe}};{% endall %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% for c in s %}{% for x,y in (c ~ '' ~ s ~ c ~ 'a')|safe %}{{x|dump|safe}},{{y|dump|safe}};{% endfor %}|{% endfor %}",
  "{% for c in s %}{% for x in (c ~ s) %}{{loop.length}}:{{x|length}}:{{x|dump|safe}};{% endfor %}|{% endfor %}",
  "{% macro m(c) %}{% asyncEach x in (c ~ s) %}{{x|length}}:{{x|dump|safe}};{% endeach %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% macro m(c) %}{% asyncAll x in (c ~ s) %}{{x|length}}:{{x|dump|safe}};{% endall %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% for c in s %}{% for x,y in (c ~ s) %}{{x|dump|safe}},{{y|dump|safe}};{% endfor %}|{% endfor %}",
  "{% for c in s %}{% for x in s|safe %}{{loop.length}}:{{x|length}}:{{x|dump|safe}};{% endfor %}|{% endfor %}",
  "{% macro m(c) %}{% asyncEach x in s|safe %}{{x|length}}:{{x|dump|safe}};{% endeach %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% macro m(c) %}{% asyncAll x in s|safe %}{{x|length}}:{{x|dump|safe}};{% endall %}{% endmacro %}{% for c in s %}{{m(c)}}|{% endfor %}",
  "{% for c in s %}{% for x,y in s|safe %}{{x|dump|safe}},{{y|dump|safe}};{% endfor %}|{% endfor %}"
];
  for (const autoescape of [true, false]) {
    const nj = new nunjucks.Environment(null, { autoescape });
    const rj = new Environment(null, { autoescape });
    for (const src of cases) {
      it(JSON.stringify(src) + ' (autoescape: ' + autoescape + ')', async () => {
        const ctx = { s: String.fromCharCode(0xd83d, 0xde00) };
        assert.deepEqual(await outcome(() => rj.renderString(src, structuredClone(ctx))),
          await outcome(() => nj.renderString(src, structuredClone(ctx))), 'sync output');
        assert.deepEqual(await outcome(() => rj.renderStringAsync(src, structuredClone(ctx))),
          await outcome(() => njAsync(nj, src, ctx)), 'async output');
      });
    }
  }
});
