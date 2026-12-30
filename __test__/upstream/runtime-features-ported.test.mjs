/**
 * Upstream-oriented parity checks against nunjucks@3.2.4 for whitespace control,
 * builtin globals, set scoping, macros, imports, and loops.
 */
import test from 'node:test'
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')
const runjucks = require('../../index.js')

function renderBoth(template, context = {}, opts = {}) {
  const nenv = new nunjucks.Environment(null, { dev: true, ...opts })
  const renv = new runjucks.Environment()
  renv.setDev(true)
  if (Object.keys(opts).length) renv.configure(opts)
  const nj = nenv.renderString(template, context)
  const rj = renv.renderString(template, context)
  return { nj, rj, renv }
}

async function assertSame(template, context = {}, opts = {}) {
  const { nj, rj, renv } = renderBoth(template, context, opts)
  assert.equal(rj, nj, template)
  const ra = await renv.renderStringAsync(template, context)
  assert.equal(ra, nj, 'async ' + template)
}

test.describe('nunjucks 3.2.4 runtime features', () => {
  test('comment and tag whitespace control', async () => {
    await assertSame('a  {#- c #}  b')
    await assertSame('a  {# c -#}  b')
    await assertSame('a  {#- c -#}  b')
    await assertSame('a{% if true -%}{% endif %}  b')
    await assertSame('a{% raw -%}q{% endraw %}  b')
    await assertSame('{% set x -%} y {% endset %}[{{ x }}]')
  })

  test('lstripBlocks does not strip indentation before comments', async () => {
    await assertSame('  {# c #} x', {}, { lstripBlocks: true })
    await assertSame('a\n  {% if true %}\n  x\n  {% endif %}', {}, { lstripBlocks: true })
  })

  test('range, cycler, and joiner', async () => {
    await assertSame('{{ range(4) | join(",") }}')
    await assertSame('{{ range(1, 5) | join(",") }}')
    await assertSame('{{ range(1, 8, 2) | join(",") }}')
    await assertSame('{{ range(5, 0, -1) | join(",") }}')
    await assertSame('{{ range(0) | join(",") }}')
    await assertSame('{% set c = cycler("a", "b") %}{{ c.current }}|{{ c.next() }}{{ c.next() }}{{ c.next() }}|{% set d = c.reset() %}{{ c.current }}')
    await assertSame('{% set j = joiner() %}{{ j() }}{{ j() }}{{ j() }}')
    await assertSame('{% set j = joiner("-") %}{{ j() }}{{ j() }}')
    await assertSame('{% set j = joiner(0) %}{{ j() }}{{ j() }}')
  })

  test('set scoping across loops, blocks, and macros', async () => {
    await assertSame('{% for i in [1] %}{% set y = 2 %}{{ y }}{% endfor %}{{ y }}', { y: 'CTX' })
    await assertSame('{% set y = 1 %}{% for i in [1] %}{% set y = 2 %}{% endfor %}{{ y }}')
    await assertSame('{% block b %}{% set y = "blk" %}{% endblock %}|{{ y }}', { y: 'CTX' })
    await assertSame('{% macro m() %}{% set y = "mac" %}{% endmacro %}{% set y = "top" %}{{ m() }}{{ y }}')
    await assertSame('{% set x %}  hi  {% endset %}[{{ x }}]')
  })

  test('macro aliases, nested macros, and definition order', async () => {
    await assertSame('{% macro m(a) %}{{ a }}{% endmacro %}{% set f = m %}{{ f(3) }}|{{ f is callable }}')
    await assertSame('{% macro m(a) %}{{ a }}{% endmacro %}{% set f = m %}{% set g = f %}{{ g(4) }}')
    await assertSame('{% macro outer() %}{% macro inner(a=2) %}I{{ a }}{% endmacro %}{{ inner() }}{% endmacro %}{{ outer() }}')
    await assertSame('{% if false %}{% macro m() %}A{% endmacro %}{% else %}{% macro m() %}B{% endmacro %}{% endif %}{{ m() }}')
    await assertSame('{% macro m() %}A{% endmacro %}{{ m() }}{% macro m() %}B{% endmacro %}{{ m() }}')
    await assertSame('{% macro callit(f) %}{{ f(9) }}{% endmacro %}{% macro n(x) %}N{{ x }}{% endmacro %}{{ callit(n) }}')
    await assertSame('{% macro n(x) %}N{{ x }}{% endmacro %}{% macro callit(f=n) %}{{ f(8) }}{% endmacro %}{{ callit() }}')
    await assertSame('{% macro m(a, b=a) %}{{ a }}{{ b }}{% endmacro %}{{ m(3) }}')
    await assertSame('{% macro super() %}hello{% endmacro %}{{ super() }}')
  })

  test('for loops over strings and multi-target bindings', async () => {
    await assertSame('{% for c in "ab" %}{{ c }}{% endfor %}')
    await assertSame('{% for a, b, c in [[1, 2]] %}{{ a }}{{ b }}{{ c }}{% endfor %}')
    await assertSame('{% for x in [] %}{{ x }}{% else %}E{% endfor %}')
    await assertSame('{% for x in [1, 2] %}{{ loop.index }}{{ loop.first }}{{ loop.last }}{% endfor %}')
  })

  test('imports preserve module scope and context mode', async () => {
    const map = {
      'lib.njk': "{% macro m(x) %}M{{ x }}{% endmacro %}{% set v = 'V' %}",
      'lib2.njk': "{% import 'lib.njk' as lib %}{% macro n() %}{{ lib.m(2) }}{% endmacro %}{% macro p() %}{{ lib.v }}{% endmacro %}",
      'main.njk': "{% import 'lib2.njk' as l2 %}{{ l2.n() }}{{ l2.p() }}",
      'from.njk': "{% from 'lib2.njk' import n %}{{ n() }}",
      'uses.njk': '{% macro show() %}{{ cv }}{% endmacro %}',
      'without.njk': "{% import 'uses.njk' as u %}{{ u.show() }}",
      'with.njk': "{% import 'uses.njk' as u with context %}{{ u.show() }}",
      'alias.njk': "{% import 'lib.njk' as l %}{% set f = l.m %}{{ f(6) }}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: false }
      },
    })
    const nenv = new nunjucks.Environment(new L(), { dev: true })
    const renv = new runjucks.Environment()
    renv.setDev(true)
    renv.setTemplateMap(map)
    for (const name of ['main.njk', 'from.njk', 'without.njk', 'with.njk', 'alias.njk']) {
      const nj = nenv.getTemplate(name).render({ cv: 'CV' })
      const rj = renv.renderTemplate(name, { cv: 'CV' })
      assert.equal(rj, nj, name)
      const ra = await renv.renderTemplateAsync(name, { cv: 'CV' })
      assert.equal(ra, nj, 'async ' + name)
    }
  })

  test('imported macro args, caller context, and surrogate pairs', async () => {
    const map = {
      'lib.njk': "{% macro m(x) %}{{ x }}{% endmacro %}{% macro wrap() %}[{{ caller() }}]{% endmacro %}",
      'from.njk': "{% from 'lib.njk' import m %}{% set x='LOCAL' %}{{ m(x) }}",
      'call.njk': "{% import 'lib.njk' as l %}{% set x='LOCAL' %}{% call l.wrap() %}{{ x }}{% endcall %}",
      'cyc.njk': "{% import 'lib.njk' as l %}{% set c=cycler('a','b','c') %}{% set x=l.m(c.next()) %}{{ x }}|{{ c.current }}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: false }
      },
    })
    const nenv = new nunjucks.Environment(new L(), { dev: true })
    const renv = new runjucks.Environment()
    renv.setDev(true)
    renv.setTemplateMap(map)
    for (const name of ['from.njk', 'call.njk', 'cyc.njk']) {
      const nj = nenv.getTemplate(name).render({})
      const rj = renv.renderTemplate(name, {})
      assert.equal(rj, nj, name)
      const ra = await renv.renderTemplateAsync(name, {})
      assert.equal(ra, nj, 'async ' + name)
    }
    await assertSame("{% for c in '😀' %}{{ c }}{% endfor %}")
    await assertSame("{% for c in '😀' %}x{% endfor %}")
  })

  test('genuine private-use and escape characters survive rendering', async () => {
    const pua = String.fromCharCode(0xe000)
    const pua2 = String.fromCharCode(0xe400)
    await assertSame('{{ icon }}', { icon: pua })
    await assertSame('{{ icon }}', { icon: pua + pua2 })
    await assertSame('{{ icon }}', { icon: '\u0001\u0002\u0003' })
    await assertSame("{% for c in '😀' %}{{ c }}{% endfor %}|{{ icon }}", { icon: pua })
    await assertSame("{% for c in icon %}{{ c }}{% endfor %}", { icon: pua })
    await assertSame("{% set s %}{% for c in '😀' %}{{ c }}{% endfor %}{% endset %}{{ s }}|{{ s|length }}|{{ s|upper }}")
    await assertSame("{% for c in '😀' %}{{ c|upper }}{% endfor %}|{% for c in '😀' %}{{ c ~ '' }}{% endfor %}|{% for c in '😀' %}{{ '' + c }}{% endfor %}|{% for c in '😀' %}[{{ c|length }}]{% endfor %}")
    await assertSame("{% filter upper %}{% for c in '😀' %}{{ c }}{% endfor %}{% endfilter %}")
  })

  test('encoded captures keep autoescaping, filter args, arrays, and macro safeness', async () => {
    const pua = String.fromCharCode(0xe000)
    const payload = '<img src=x onerror=alert(1)>'
    await assertSame('{% set x %}{{ icon }}{% endset %}{{ x ~ payload }}', { icon: pua, payload }, { autoescape: true })
    await assertSame('{% set x %}{{ icon }}<b>{% endset %}{{ x }}', { icon: pua }, { autoescape: true })
    await assertSame('{% set x %}{{ icon }}{% endset %}{{ [x] | join }}', { icon: pua })
    await assertSame("{% set x %}{{ icon }}abc{% endset %}{{ x | replace('abc', 'XYZ') }}", { icon: pua })
    await assertSame('{% macro m() %}{{ icon }}{% endmacro %}{% set x=m() %}{{ x }}', { icon: pua })
    await assertSame('{% macro m() %}{{ icon }}<b>{% endmacro %}{% set x=m() %}{{ x }}|{{ m() }}', { icon: pua }, { autoescape: true })
  })

  test('caller parameters and non-cycler current attributes', async () => {
    const map = {
      'lib.njk': "{% macro wrap() %}[{{ caller('ARG') }}]{% endmacro %}{% macro wrap2(x) %}[{{ caller(x, k='K') }}]{% endmacro %}",
      'a.njk': "{% import 'lib.njk' as l %}{% call (p) l.wrap() %}{{ p }}{% endcall %}",
      'b.njk': "{% from 'lib.njk' import wrap %}{% call (p) wrap() %}{{ p }}{% endcall %}",
      'c.njk': "{% import 'lib.njk' as l %}{% call (p, k) l.wrap2('X') %}{{ p }}{{ k }}{% endcall %}",
      'e.njk': "{% import 'lib.njk' as l %}{% set x='L' %}{% call (p) l.wrap() %}{{ p }}{{ x }}{% endcall %}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: false }
      },
    })
    const nenv = new nunjucks.Environment(new L(), { dev: true })
    const renv = new runjucks.Environment()
    renv.setDev(true)
    renv.setTemplateMap(map)
    for (const name of ['a.njk', 'b.njk', 'c.njk', 'e.njk']) {
      const nj = nenv.getTemplate(name).render({})
      const rj = renv.renderTemplate(name, {})
      assert.equal(rj, nj, name)
      const ra = await renv.renderTemplateAsync(name, {})
      assert.equal(ra, nj, 'async ' + name)
    }
    await assertSame("{% macro wrap() %}[{{ caller('ARG') }}]{% endmacro %}{% call (p) wrap() %}{{ p }}{% endcall %}")
    await assertSame("{% set c=cycler({'current':'a'},{'current':'b'},{'current':'c'}) %}{{ c.next().current }}")
    await assertSame("{% set c=cycler({'current':'a'},{'current':'b'},{'current':'c'}) %}{% set x = c.next().current %}{{ x }}")
    await assertSame("{% set c=cycler('a','b','c') %}{{ c.next().current }}|{{ c.current }}")
    await assertSame("{% set o={'current':'z'} %}{{ o.current }}")
  })

  test('encoded captures behave as strings and surrogate units survive fallback filters', async () => {
    const pua = '\uE000'
    await assertSame('{% set x %}{{ icon }}{% endset %}{{ x == icon }}|{{ x[0] }}|{{ x|string }}|{{ x in icon }}|{{ icon in x }}', { icon: pua })
    await assertSame('{% set x %}{{ emo }}{% endset %}{{ x == emo }}|{{ x[0] == emo[0] }}|{{ x[1] == emo[1] }}', { emo: '\uD83D\uDE00' })
    await assertSame("{% for c in emo %}{% for d in emo %}{{ c == d }}{% endfor %}|{{ (c | replace('x','y')) == c }}|{{ (c | reverse) == c }}{% endfor %}", { emo: '\uD83D\uDE00' })
    await assertSame("{% macro m() %}{{ icon }}<b>{% endmacro %}{{ m() | trim }}|{{ m() | replace('q','r') }}", { icon: pua }, { autoescape: true })
  })

  test('block-local macro bindings and surrogate units through array filters', async () => {
    await assertSame('{% macro a() %}A{% endmacro %}{% block b %}{% macro a() %}B{% endmacro %}{% endblock %}{{ a() }}')
    await assertSame('{% block b %}{% macro a() %}B{% endmacro %}{% endblock %}{{ a() }}')
    await assertSame('{% macro a() %}A{% endmacro %}{% block b %}{% macro a() %}B{% endmacro %}{{ a() }}{% endblock %}{{ a() }}')
    await assertSame("{% for c in '😀' %}{{ [c]|first }}{% endfor %}")
    await assertSame("{% for c in '😀' %}{{ [c]|join }}{% endfor %}")
    await assertSame("{% for c in '😀' %}{{ [c]|last }}{% endfor %}")
    await assertSame("{% for c in '😀' %}{{ [c]|reverse|join }}{% endfor %}")
    await assertSame("{% for c in '😀' %}{{ ([c]|first) == c }}|{{ ([c]|sort|first) == c }}{% endfor %}")
    await assertSame('{% set x %}😀{% endset %}{{ [x]|join }}|{{ [x]|first == x }}')
  })

  test('macro definitions inside a macro do not overwrite the caller root', async () => {
    const def = '{% macro a() %}B{% endmacro %}'
    const innerBodies = [
      def,
      '{% if true %}' + def + '{% endif %}',
      '{% if false %}x{% elif true %}' + def + '{% endif %}',
      '{% if false %}x{% else %}' + def + '{% endif %}',
      '{% switch 1 %}{% case 1 %}' + def + '{% endswitch %}',
      '{% switch 2 %}{% case 1 %}x{% default %}' + def + '{% endswitch %}',
      '{% block b %}{% endblock %}' + def,
    ]
    for (const body of innerBodies) {
      const t = '{% macro a() %}A{% endmacro %}{% macro outer() %}' + body +
        '{{ a() }}{% endmacro %}{{ outer() }}|{{ a() }}'
      const { nj, rj, renv } = renderBoth(t)
      assert.equal(nj, 'B|A', t)
      assert.equal(rj, 'B|A', t)
      assert.equal(await renv.renderStringAsync(t, {}), 'B|A', 'async ' + t)
    }
    await assertSame('{% macro a() %}A{% endmacro %}{% macro c() %}{{ caller() }}{% endmacro %}{% macro outer() %}{% call c() %}' + def + '{{ a() }}{% endcall %}{% endmacro %}{{ outer() }}|{{ a() }}')
    for (const body of [
      '{% for i in [1] %}' + def + '{% endfor %}',
      '{% for i in [] %}x{% else %}' + def + '{% endfor %}',
      '{% block b %}' + def + '{% endblock %}',
    ]) {
      const t = '{% macro a() %}A{% endmacro %}{% macro outer() %}' + body +
        '{% endmacro %}{{ outer() }}|{{ a() }}'
      await assertSame(t)
    }
  })

  test('joining a singleton encoded value clears its HTML safeness', async () => {
    const m = '{% macro m() %}<b>{{ icon }}</b>{% endmacro %}'
    for (const icon of ['\uE000', 'x', '\u0001']) {
      for (const expr of [
        "[m()] | join",
        "[m()] | join(',')",
        "[m(), m()] | join(',')",
      ]) {
        const t = m + '{{ ' + expr + ' }}'
        const { nj, rj, renv } = renderBoth(t, { icon }, { autoescape: true })
        const one = '&lt;b&gt;' + icon + '&lt;/b&gt;'
        const expected = expr.includes('m(), m()') ? one + ',' + one : one
        assert.equal(nj, expected, t)
        assert.equal(rj, expected, t)
        assert.equal(await renv.renderStringAsync(t, { icon }), expected, 'async ' + t)
      }
      await assertSame(m + '{{ m() }}|{{ [m()] | join | safe }}', { icon }, { autoescape: true })
      await assertSame(m + '{{ [m()] | join }}', { icon }, { autoescape: false })
    }
    await assertSame(
      "{% for c in '😀' %}{{ [c] | join }}{% endfor %}{% set x %}<b>😀</b>{% endset %}{{ [x] | join }}",
      {},
    )
  })
  test('macros stored in imported arrays and objects keep their module context', async () => {
    const map = {
      'lib.njk': "{% set x='MODULE' %}{% macro read() %}{{ x }}{% endmacro %}{% set fs=[read, {'nested': [read]}] %}{% set obj={'a': read} %}",
      're.njk': "{% import 'lib.njk' as l %}{% set x='RE' %}{% set fs=[l.read, l.fs[0]] %}",
      'main.njk': "{% import 'lib.njk' as l %}{% set x='CALLER' %}{{ l.read() }}|{{ l.fs[0]() }}|{{ l.fs[1].nested[0]() }}|{{ l.obj.a() }}",
      'from.njk': "{% from 'lib.njk' import fs %}{% set x='CALLER' %}{{ fs[0]() }}",
      're-main.njk': "{% import 're.njk' as r %}{% set x='CALLER' %}{{ r.fs[0]() }}|{{ r.fs[1]() }}",
    }
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    for (const [name, expected] of [
      ['main.njk', 'MODULE|MODULE|MODULE|MODULE'],
      ['from.njk', 'MODULE'],
      ['re-main.njk', 'MODULE|MODULE'],
    ]) {
      assert.equal(env.renderTemplate(name, {}), expected, name)
      assert.equal(await env.renderTemplateAsync(name, {}), expected, 'async ' + name)
    }
  })

  test('async custom filters receive decoded captured strings', async () => {
    const env = new runjucks.Environment()
    env.configure({ autoescape: false })
    const inspect = (v) => typeof v + ':' + (typeof v === 'string' ? v : JSON.stringify(v))
    env.addFilter('typ', inspect)
    env.addAsyncFilter('atyp', (v, extra) =>
      inspect(v) + (extra === undefined ? '' : '|' + inspect(extra)))
    for (const icon of ['\uE000', '\u0001', 'x']) {
      const ctx = { icon }
      for (const prefix of [
        '{% set x %}{{ icon }}{% endset %}',
        '{% macro m() %}{{ icon }}{% endmacro %}{% set x = m() %}',
      ]) {
        // Ordinary safe macro output keeps its existing safe wrapper; encoded output is decoded.
        const expected = env.renderString(prefix + '{{ x|typ }}', ctx)
        if (!prefix.includes('macro') || icon !== 'x') assert.equal(expected, 'string:' + icon)
        assert.equal(await env.renderStringAsync(prefix + '{{ x|atyp }}', ctx), expected)
        if (!prefix.includes('macro') || icon !== 'x') {
          assert.equal(await env.renderStringAsync(prefix + '{{ [x]|atyp(x) }}', ctx),
            'object:' + JSON.stringify([icon]) + '|string:' + icon)
        }
      }
    }
    assert.equal(await env.renderStringAsync('{{ [1, 2]|atyp }}', {}), 'object:[1,2]')
  })

  test('loops iterate decoded characters of encoded strings', async () => {
    for (const icon of ['\uE000', '\u0001', 'x']) {
      const ctx = { icon }
      await assertSame('{% macro m() %}{{ icon }}{% endmacro %}{% for c in m() %}[{{ c }}]{% endfor %}', ctx)
      await assertSame('{% set x %}{{ icon }}{% endset %}{% for c in x %}[{{ c }}]{% endfor %}', ctx)
      await assertSame('{% set x %}{{ icon }}{% endset %}{% for k, c in x %}[{{ k }}:{{ c }}]{% endfor %}', ctx)
      const env = new runjucks.Environment()
      for (const prefix of [
        '{% macro m() %}{{ icon }}😀{% endmacro %}{% set x = [m()] | join %}',
        '{% set x %}{{ icon }}😀{% endset %}',
      ]) {
        for (const t of [
          prefix + '{% for c in x %}{{ c }}{% endfor %}',
          prefix + '{% for k, c in x %}{{ c }}{% endfor %}',
        ]) {
          assert.equal(env.renderString(t, ctx), icon + '😀', t)
          assert.equal(await env.renderStringAsync(t, ctx), icon + '😀', 'async ' + t)
        }
      }
    }
    await assertSame('{{ icon }}{% for k, v in obj %}{{ k }}={{ v }}{% endfor %}',
      { icon: '\uE000', obj: { a: 1 } })
  })
  test('dynamic output calls evaluate their callee only once', async () => {
    await assertSame("{% set c=cycler(cycler('a'),cycler('b'),cycler('c')) %}{{ c.next().next() }}")
    await assertSame("{% set re=r/a/ %}{{ [re][0].test('a') }}")
    await assertSame("{% macro m(x) %}<b>{{ x }}</b>{% endmacro %}{% set c=cycler([m]) %}{{ c.next()[0]('x') }}", {}, { autoescape: true })
    await assertSame("{% macro m() %}<b>m</b>{% endmacro %}{% set fs=[m] %}{{ fs[0]() }}", {}, { autoescape: true })
    await assertSame("{{ range(3) | join(',') }}")
  })

  test('filters decode encoded strings passed as arguments', async () => {
    for (const icon of ['\uE000', '\u0001', 'x']) {
      const ctx = { icon }
      for (const autoescape of [false, true]) {
        const opts = { autoescape }
        const pre = '{% set x %}{{ icon }}{% endset %}'
        await assertSame(pre + "{{ icon|replace(x, 'YES') }}", ctx, opts)
        await assertSame(pre + "{{ 'a'|replace('a', x) }}", ctx, opts)
        await assertSame(pre + "{{ ['a','b']|join(x) }}", ctx, opts)
        await assertSame(pre + "{{ x|replace(x, 'YES') }}", ctx, opts)
        await assertSame(pre + "{{ 'abcdef'|truncate(2, true, x) }}", ctx, opts)
        await assertSame(pre + "{{ missing|default(x) }}", ctx, opts)
      }
    }
    await assertSame("{% set x %}<b>{{ icon }}</b>{% endset %}{{ 'a'|replace('a', x) }}",
      { icon: '\uE000' }, { autoescape: true })
    const env = new runjucks.Environment()
    for (const [t, expected] of [
      ["{% for c in '😀' %}{{ 'a'|replace('a', c) }}{% endfor %}", '😀'],
      ["{% for c in '😀' %}{{ ''|replace('', c) }}{% endfor %}", '😀'],
      ["{% for c in '😀' %}{{ ['', '']|join(c) }}{% endfor %}", '😀'],
      ["{% for c in '😀' %}{% set x %}{{ c }}{% endset %}{{ 'a'|replace('a', x) }}{% endfor %}", '😀'],
    ]) {
      assert.equal(env.renderString(t, {}), expected, t)
      assert.equal(await env.renderStringAsync(t, {}), expected, 'async ' + t)
    }
  })

  test('imported root bindings behave as template variables in loops', async () => {
    const map = {
      'lib.njk': "{% set x='MODULE' %}",
      'import.njk': "{% from 'lib.njk' import x %}{% for i in [1] %}{% set x='X' %}{% endfor %}{{ x }}",
      'alias.njk': "{% from 'lib.njk' import x as y %}{% for i in [1] %}{% set y='Y' %}{% endfor %}{{ y }}",
      'namespace.njk': "{% import 'lib.njk' as l %}{% for i in [1] %}{% set l='L' %}{% endfor %}{{ l }}",
      'context.njk': "{% for i in [1] %}{% set x='X' %}{% endfor %}{{ x }}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: false }
      },
    })
    const ne = new nunjucks.Environment(new L())
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    const ctx = { x: 'CONTEXT' }
    for (const name of ['import.njk', 'alias.njk', 'namespace.njk', 'context.njk']) {
      const expected = ne.getTemplate(name).render(ctx)
      assert.equal(env.renderTemplate(name, ctx), expected, name)
      assert.equal(await env.renderTemplateAsync(name, ctx), expected, 'async ' + name)
    }
  })

  test('registered globals receive decoded capture arguments', async () => {
    const env = new runjucks.Environment()
    env.configure({ autoescape: false })
    const describe = (v) => typeof v === 'string' ? 'string:' + v : JSON.stringify(v)
    const cb = (a, b, kw) => [describe(a), describe(b), describe(kw)].join('|')
    env.addGlobal('typ', cb)
    env.addAsyncGlobal('atyp', cb)
    for (const icon of ['\uE000', '\u0001', 'x']) {
      const pre = '{% set x %}{{ icon }}{% endset %}'
      const expected = ['string:' + icon, JSON.stringify([icon, { nested: icon }]),
        JSON.stringify({ k: icon })].join('|')
      const call = '(x, [x, {"nested": x}], k=x) }}'
      assert.equal(env.renderString(pre + '{{ typ' + call, { icon }), expected)
      assert.equal(await env.renderStringAsync(pre + '{{ typ' + call, { icon }), expected)
      assert.equal(await env.renderStringAsync(pre + '{{ atyp' + call, { icon }), expected)
    }
  })

  test('async literal case filters output transformed text with extra keyword arguments', async () => {
    for (const autoescape of [false, true]) {
      for (const filter of ['upper', 'lower', 'capitalize']) {
        await assertSame('{{ \'aBc\'|' + filter + '(foo=1) }}', {}, { autoescape })
      }
    }
  })

  test('nested callers preserve the context where their call blocks were written', async () => {
    const prefix = "{% import 'lib.njk' as l %}{% macro wrap() %}{{ caller() }}{% endmacro %}{% set x='LOCAL' %}"
    const bodies = [
      '{% call l.wrap() %}{% call wrap() %}{{ x }}{% endcall %}{% endcall %}',
      "{% call (a) l.p() %}{% call (b) wrap() %}{{ x }}{% endcall %}{% endcall %}",
      "{% macro chain() %}{% call l.wrap() %}{{ x }}{% endcall %}{% endmacro %}{{ chain() }}",
      '{% call l.wrap() %}{% call l.wrap() %}{{ x }}{% endcall %}{% endcall %}',
    ]
    const map = {
      'lib.njk': "{% set x='MODULE' %}{% macro wrap() %}[{{ caller() }}]{% endmacro %}{% macro p(a) %}[{{ caller('P') }}]{% endmacro %}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: false }
      },
    })
    const ne = new nunjucks.Environment(new L())
    const env = new runjucks.Environment()
    bodies.forEach((body, i) => { map['main' + i] = prefix + body })
    env.setTemplateMap(map)
    for (let i = 0; i < bodies.length; i++) {
      const name = 'main' + i
      const expected = ne.getTemplate(name).render({})
      assert.equal(env.renderTemplate(name, {}), expected, map[name])
      assert.equal(await env.renderTemplateAsync(name, {}), expected, 'async ' + map[name])
    }
  })

  test('filter blocks re-encode genuine output characters', async () => {
    const env = new runjucks.Environment()
    env.addAsyncFilter('asyncSafe', (v) => v)
    for (const autoescape of [false, true]) {
      env.configure({ autoescape })
      for (const text of ['A\u0001\u0002BB', 'A\u0001\u0003\uE000B', '<b>\uE000</b>', 'plain']) {
        await assertSame('{% filter upper %}{{ text }}{% endfilter %}', { text }, { autoescape })
        for (const filter of ['upper', 'safe']) {
          const t = '{% filter ' + filter + ' %}{{ text }}{% endfilter %}'
          let expected = filter === 'upper' ? text.toUpperCase() : text
          if (autoescape) {
            const escaped = text.replaceAll('<', '&lt;').replaceAll('>', '&gt;')
            expected = filter === 'upper'
              ? escaped.toUpperCase().replaceAll('&', '&amp;')
              : escaped
          }
          assert.equal(env.renderString(t, { text }), expected, t)
          assert.equal(await env.renderStringAsync(t, { text }), expected, 'async ' + t)
        }
        const t = '{% filter asyncSafe %}{{ text }}{% endfilter %}'
        let expected = autoescape ? text.replaceAll('<', '&lt;').replaceAll('>', '&gt;') : text
        if (autoescape) expected = expected.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
        assert.equal(await env.renderStringAsync(t, { text }), expected, t)
      }
    }
  })
  test('synchronous and asynchronous custom filters preserve container structure', async () => {
    const env = new runjucks.Environment()
    env.configure({ autoescape: false })
    const seen = []
    env.addFilter('inspectContainer', (v) => {
      seen.push(v)
      return JSON.stringify(v)
    })
    for (const icon of ['\uE000', '\u0001', 'x']) {
      for (const [expr, expected] of [
        ['[x]', [icon]],
        ['[[x, {\'a\': x}]]', [[icon, { a: icon }]]],
        ['{\'a\': [x]}', { a: [icon] }],
      ]) {
        const t = '{% set x %}{{ icon }}{% endset %}{{ ' + expr + '|inspectContainer }}'
        seen.length = 0
        env.renderString(t, { icon })
        await env.renderStringAsync(t, { icon })
        assert.deepEqual(seen, [expected, expected], t)
      }
    }
  })

  test('extension output encodes genuine control and private-use characters', async () => {
    const env = new runjucks.Environment()
    env.addExtension('echo', ['echo'], { echo: 'endecho' }, (ctx, args, body) => body)
    for (const autoescape of [false, true]) {
      env.configure({ autoescape })
      for (const text of ['A\u0001\u0002BB', 'A\u0001\u0003\uE000B', '<b>\uE000</b>', 'plain']) {
        const t = '{% echo %}{{ text }}{% endecho %}'
        let expected = text
        if (autoescape) {
          expected = text.replaceAll('<', '&lt;').replaceAll('>', '&gt;')
          expected = expected.replaceAll('&', '&amp;')
        }
        assert.equal(env.renderString(t, { text }), expected)
        assert.equal(await env.renderStringAsync(t, { text }), expected)
      }
    }
  })

  test('dump serializes nested encoded captures as strings', async () => {
    for (const autoescape of [false, true]) {
      for (const icon of ['\uE000', '\u0001', 'x', '\u{1F600}']) {
        const pre = '{% set x %}{{ icon }}{% endset %}{% macro m() %}{{ icon }}{% endmacro %}'
        for (const expr of ["x", "{'x':x}", "[x]", "{'outer': [x, {'inner': x}]}", "m()", "{'m': m()}", "[m()]"]) {
          await assertSame(pre + '{{ ' + expr + '|dump|safe }}', { icon }, { autoescape })
        }
      }
    }
  })

  test('imports with context preserve caller-owned macros', async () => {
    const map = {
      'lib.njk': "{% set x='MODULE' %}{% macro own() %}{{ x }}{% endmacro %}" +
        "{% set f=read %}{% set fs=[read,own] %}{% set obj={'read':read,'own':own} %}",
      'main.njk': "{% set x='CALLER' %}{% macro read() %}{{ x }}{% endmacro %}" +
        "{% import 'lib.njk' as l with context %}" +
        "{{ l.f() }}|{{ l.fs[0]() }}|{{ l.fs[1]() }}|{{ l.obj.read() }}|{{ l.obj.own() }}|{{ read() }}",
      'names.njk': "{% macro next(x) %}N{{ x }}{% endmacro %}{% set test=next %}",
      'named.njk': "{% import 'names.njk' as l %}{{ l.next(1) }}|{{ l.test(2) }}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: false }
      },
    })
    const ne = new nunjucks.Environment(new L())
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    for (const name of ['main.njk', 'named.njk']) {
      const expected = ne.getTemplate(name).render({})
      if (name === 'main.njk') {
        assert.equal(expected, 'CALLER|CALLER|MODULE|CALLER|MODULE|CALLER')
      }
      assert.equal(env.renderTemplate(name, {}), expected, name)
      assert.equal(await env.renderTemplateAsync(name, {}), expected, 'async ' + name)
    }
  })

  test('dynamic calls evaluate their callee before arguments', async () => {
    const pre = "{% macro a(x) %}A{{ x }}{% endmacro %}{% macro b(x) %}B{{ x }}{% endmacro %}" +
      "{% set fs=[a,b] %}{% set c=cycler(0,1) %}{% set objs=[{'next':a},{'next':b}] %}"
    for (const call of [
      'fs[c.next()](c.next())',
      'fs[c.next()](x=c.next())',
      'objs[c.next()].next(c.next())',
      'objs[c.next()].next()',
    ]) {
      await assertSame(pre + '{{ ' + call + ' }}')
    }
    const env = new runjucks.Environment()
    const cyclers = "{% set c=cycler('x','y') %}{% set cs=[c] %}{{ cs[0].next() }}{{ cs[0].next() }}"
    assert.equal(env.renderString(cyclers, {}), 'xy')
    assert.equal(await env.renderStringAsync(cyclers, {}), 'xy')
  })

  test('imports inside inherited blocks use their own blocks', async () => {
    for (const statement of [
      "{% import 'lib.njk' as l %}{{ l.m() }}",
      "{% import 'lib.njk' as l with context %}{{ l.m() }}",
      "{% from 'lib.njk' import m %}{{ m() }}",
    ]) {
      for (const lib of [
        "{% block b %}LIB{% endblock %}{% macro m() %}M{% endmacro %}",
        "{% extends 'lib-base.njk' %}{% block b %}LIB{% endblock %}{% macro m() %}M{% endmacro %}",
      ]) {
        const map = {
          'base.njk': "[base:{% block b %}BASE{% endblock %}|{% block other %}OTHER{% endblock %}]",
          'lib-base.njk': '{% block b %}LIBBASE{% endblock %}',
          'lib.njk': lib,
          'main.njk': "{% extends 'base.njk' %}{% block b %}" + statement + "|{{ super() }}{% endblock %}{% block other %}CHILD{% endblock %}",
        }
        const L = nunjucks.Loader.extend({
          getSource(name) {
            const src = map[name]
            return src === undefined ? null : { src, path: name, noCache: false }
          },
        })
        const expected = new nunjucks.Environment(new L()).getTemplate('main.njk').render({})
        const env = new runjucks.Environment()
        env.setTemplateMap(map)
        assert.equal(env.renderTemplate('main.njk', {}), expected)
        assert.equal(await env.renderTemplateAsync('main.njk', {}), expected)
      }
    }
  })

  test('surrogate comparisons and membership distinguish genuine private-use characters', async () => {
    for (const icon of ['\uE03D', '\uE400', '\u0001', 'x']) {
      for (const expr of [
        'c == icon',
        'icon == c',
        'c != icon',
        'c < icon',
        'c > icon',
        'c <= icon',
        'c >= icon',
        'c == c',
        'c < \'😀\'',
        '\'😀\' > c',
        'c in icon',
        'icon in c',
        'c in [icon]',
        'c in [c]',
        'icon in [c]',
        'c in \'😀\'',
        'c in obj',
        'x == c',
        'c in x',
        'x in \'😀\'',
        'c == 1',
        'c == none',
        'c == [icon]',
      ]) {
        await assertSame(
          '{% set x %}{{ icon }}{% endset %}{% for c in \'😀\' %}{{ ' + expr + ' }}|{% endfor %}',
          { icon, obj: { [icon]: 1 } },
        )
      }
    }
  })

  test('sorting encoded captures is case-insensitive by default', async () => {
    for (const icon of ['\uE000', '\u0001', 'x']) {
      const pre = '{% set a %}{{ icon }}a{% endset %}{% set b %}{{ icon }}B{% endset %}' +
        '{% macro m() %}{{ icon }}C{% endmacro %}{% macro m2() %}{{ icon }}d{% endmacro %}'
      for (const expr of [
        "[a,b]|sort|join('|')",
        "[b,a,a ~ 'c']|sort|join('|')",
        "[m(),m2()]|sort|join('|')",
        "[a,b]|sort(true)|join('|')",
        "[a,b]|sort(false,true)|join('|')",
        "[a,'apple',b,'Banana']|sort|join('|')",
      ]) {
        await assertSame(pre + '{{ ' + expr + '|safe }}', { icon }, { autoescape: false })
      }
      await assertSame(
        pre + "{% for v in [a,b]|sort %}{{ v }}{% endfor %}",
        { icon },
      )
    }
  })

  test('included templates do not add exports to an imported module', async () => {
    for (const include of [
      "{% include 'inc.njk' %}",
      "{% include 'inc.njk' ignore missing %}",
    ]) {
      const map = {
        'inc.njk': "{% set x='INC' %}{% macro included() %}I{% endmacro %}{% import 'nested.njk' as nested %}",
        'nested.njk': "{% set z='NESTED' %}",
        'lib.njk': include + "{% set own='OWN' %}",
        'main.njk': "{% set x='CALLER' %}{% import 'lib.njk' as l with context %}" +
          "{{ l.x }}|{{ l.included }}|{{ l.nested }}|{{ l.own }}",
      }
      const L = nunjucks.Loader.extend({
        getSource(name) {
          const src = map[name]
          return src === undefined ? null : { src, path: name, noCache: false }
        },
      })
      const expected = new nunjucks.Environment(new L()).getTemplate('main.njk').render({})
      assert.equal(expected, '|||OWN')
      const env = new runjucks.Environment()
      env.setTemplateMap(map)
      assert.equal(env.renderTemplate('main.njk', {}), expected)
      assert.equal(await env.renderTemplateAsync('main.njk', {}), expected)
    }
  })

  test('imports replace existing macro parameters and local bindings', async () => {
    const mains = [
      "{% macro outer(x) %}{% import 'lib.njk' as x %}{{ x.m() }}{% endmacro %}{{ outer('X') }}",
      "{% macro outer(m) %}{% from 'lib.njk' import m %}{{ m() }}{% endmacro %}{{ outer('X') }}",
      "{% macro outer() %}{% set x='X' %}{% import 'lib.njk' as x %}{{ x.m() }}{% endmacro %}{{ outer() }}",
      "{% macro outer(m) %}{% macro m() %}INNER{% endmacro %}{{ m() }}{% endmacro %}{{ outer('X') }}",
      "{% for x in [1] %}{% macro outer() %}{% import 'lib.njk' as x %}{{ x.m() }}{% endmacro %}{{ outer() }}|{{ x }}{% endfor %}",
    ]
    for (const main of mains) {
      const map = { 'lib.njk': "{% macro m() %}LIB{% endmacro %}", 'main.njk': main }
      const L = nunjucks.Loader.extend({
        getSource(name) {
          const src = map[name]
          return src === undefined ? null : { src, path: name, noCache: false }
        },
      })
      const expected = new nunjucks.Environment(new L()).getTemplate('main.njk').render({})
      const env = new runjucks.Environment()
      env.setTemplateMap(map)
      assert.equal(env.renderTemplate('main.njk', {}), expected, main)
      assert.equal(await env.renderTemplateAsync('main.njk', {}), expected, 'async ' + main)
    }
  })

  test('extension contexts decode captured strings and preserve containers', async () => {
    const env = new runjucks.Environment()
    const seen = []
    env.addExtension('typ', ['typ'], { typ: 'endtyp' }, (ctx) => {
      seen.push({ x: ctx.x, items: ctx.items })
      return String(typeof ctx.x === 'string')
    })
    for (const icon of ['\uE000', '\u0001', 'x']) {
      seen.length = 0
      const t = '{% set x %}{{ icon }}{% endset %}{% set items=[x, {\'a\':x}] %}' +
        '{% typ %}{% endtyp %}|{% typ %}{% endtyp %}'
      assert.equal(env.renderString(t, { icon }), 'true|true')
      assert.equal(await env.renderStringAsync(t, { icon }), 'true|true')
      assert.equal(seen.length, 4)
      for (const ctx of seen) {
        assert.equal(ctx.x, icon)
        assert.deepEqual(ctx.items, [icon, { a: icon }])
      }
    }
  })

  test('join decodes encoded captures read from object attributes', async () => {
    for (const icon of ['\uE000', '\u0001', 'x']) {
      const pre = "{% set x %}{{ icon }}{% endset %}{% macro m() %}{{ icon }}{% endmacro %}"
      for (const expr of [
        "[{'name':x}]|join(',', 'name')",
        "[{'name':x},{'name':'plain'},{'name':m()}]|join('|', 'name')",
        "[{'name':m()}]|join(',', 'name')",
      ]) {
        await assertSame(pre + '{{ (' + expr + ') }}', { icon }, { autoescape: false })
      }
      await assertSame(
        "{% for c in '😀' %}{{ [{'name':c}]|join(',', 'name') }}{% endfor %}",
        {},
        { autoescape: false },
      )
    }
  })

  test('is tests and regexes treat encoded captures as strings', async () => {
    for (const icon of ['\uE000', '\u0001', 'x']) {
      const pre = '{% set x %}{{ icon }}{% endset %}{% set y %}{{ icon }}{% endset %}'
      for (const expr of [
        'x is string',
        'x is iterable',
        'x is mapping',
        'x is upper',
        'x is lower',
        'x is defined',
        'x is equalto(icon)',
        'icon is equalto(x)',
        'x is equalto(y)',
        'x is ne(icon)',
        'x is ne(' + "'z'" + ')',
        'x is gt(' + "'a'" + ')',
        'x is lt(' + "'a'" + ')',
        '[x, icon, 1]|select(' + "'string'" + ')|join(' + "'|'" + ')',
        '[x]|reject(' + "'mapping'" + ')|length',
      ]) {
        await assertSame(pre + '{{ ' + expr + ' }}', { icon })
      }
      const pattern = '\\u' + icon.charCodeAt(0).toString(16).padStart(4, '0')
      for (const expr of [
        'r/' + pattern + '/.test(x)',
        'r/^' + pattern + '$/.test([x])',
        "'abc'|replace(r/b/, x)",
        'x|replace(r/' + pattern + '/, ' + "'z'" + ')',
      ]) {
        await assertSame(pre + '{{ ' + expr + ' }}', { icon })
      }
    }
    await assertSame(
      "{% for c in '😀' %}{{ c is string }}:{{ c is equalto(c) }}:{{ r/\\uD83D/.test(c) }}|{{ c is equalto('\\uE03D') }};{% endfor %}",
    )
  })

  test('filters preserve unpaired UTF-16 units in encoded captures', async () => {
    for (const expr of [
      'x|upper',
      'x|lower',
      'x|capitalize',
      'x|title',
      'x|trim',
      'x|string',
      'x|escape',
      "x|replace('z','y')",
      'x|length',
    ]) {
      await assertSame(
        "{% for c in '😀' %}{% set x %}{{ c }}{% endset %}{{ " + expr + " }}{% endfor %}",
        {},
        { autoescape: false },
      )
    }
    await assertSame(
      "{% for c in '😀' %}{% set x %}A{{ c }}{% endset %}{{ x|lower|replace('a','') }}{% endfor %}",
    )
    await assertSame(
      "{% for c in '😀' %}{% set x %}{{ c }}A{% endset %}{{ x|reverse|first }}{% endfor %}",
    )
    await assertSame(
      "{% for c in '😀' %}{% set x %}A{{ c }}{% endset %}{{ x|reverse|first }}{% endfor %}",
    )
    await assertSame(
      "{% for c in '😀' %}{% set x %}{{ c }}A\"{% endset %}{{ x|dump }} {{ [x, c]|dump(2) }}{% endfor %}", {}, { autoescape: false },
    )
    await assertSame(
      "{% for c in '😀' %}{% set x %}{{ c }}{% endset %}{{ x|safe|dump }}{% endfor %}", {}, { autoescape: false },
    )
    await assertSame(
      "{% for c in '😀' %}{% set x %}{{ c }}{% endset %}{{ x|replace('z', marker)|replace(marker, '') }}{% endfor %}",
      { marker: '\uE800' },
    )
  })

  test('loops inside blocks update outer template variables but direct block writes stay isolated', async () => {
    const templates = [
      "{% set x='ROOT' %}{% block b %}{% for i in [1] %}{% set x='X' %}{% endfor %}{{ x }}{% endblock %}{{ x }}",
      "{% set x='ROOT' %}{% block b %}{% set x='X' %}{{ x }}{% endblock %}{{ x }}",
      "{% set x=none %}{% block b %}{% for i in [1] %}{% set x='X' %}{% endfor %}[{{ x }}]{% endblock %}[{{ x }}]",
      "{% set x='ROOT' %}{% block b %}{% set x='B' %}{% for i in [1] %}{% set x='L' %}{{ x }}{% endfor %}{{ x }}{% endblock %}{{ x }}",
      "{% set x='ROOT' %}{% block b %}{% block c %}{% for i in [1] %}{% set x='X' %}{{ x }}{% endfor %}{{ x }}{% endblock %}{{ x }}{% endblock %}{{ x }}",
      "{% set x='A' %}{% block a %}{% set x='B' %}{% block b %}{% for i in [1] %}{% set x='X' %}{% endfor %}{{ x }}{% endblock %}|{{ x }}{% endblock %}|{{ x }}",
      "{% set x='ROOT' %}{% block b %}{% for i in [1,2] %}{% for j in [1] %}{% set x %}X{{ i }}{% endset %}{% endfor %}{% endfor %}{{ x }}{% endblock %}{{ x }}",
      "{% set x='ROOT' %}{% for y in ['L'] %}{% set x='L2' %}{% block b %}{% for j in [1] %}{% set x='X' %}{% endfor %}{{ x }}{% endblock %}|{{ x }}{% endfor %}|{{ x }}",
      "{% set x='ROOT' %}{% block b %}{% for x in [1] %}{% set x='X' %}{{ x }}{% endfor %}{{ x }}{% endblock %}{{ x }}",
      "{% set x='ROOT' %}{% for i in [1] %}{% block b %}{% set x='B' %}{{ x }}{% endblock %}{{ x }}{% endfor %}{{ x }}",
      "{% block b %}{% for i in [1] %}{% set y='X' %}{{ y }}{% endfor %}[{{ y }}]{% endblock %}[{{ y }}]",
    ]
    for (const template of templates) await assertSame(template)
    await assertSame(
      "{% block b %}{% for i in [1] %}{% set x='X' %}{{ x }}{% endfor %}{{ x }}{% endblock %}{{ x }}",
      { x: 'CTX' },
    )
  })

  test('loops inside blocks update existing enclosing loop and macro frame variables', async () => {
    for (const template of [
      "{% for i in [1] %}{% set x='R' %}{% block b %}{% for j in [1] %}{% set x='M' %}{% endfor %}{{ x }}{% endblock %}{{ x }}{% endfor %}",
      "{% for i in [1] %}{% set x='R' %}{% block b %}{% set x='M' %}{{ x }}{% endblock %}{{ x }}{% endfor %}",
      "{% block b %}{% set x='R' %}{% block c %}{% for j in [1] %}{% set x='M' %}{% endfor %}{{ x }}{% endblock %}{{ x }}{% endblock %}",
      "{% for i in [1] %}{% set x='R' %}{% block b %}{% set x='B' %}{% for j in [1] %}{% set x='M' %}{% endfor %}{{ x }}{% endblock %}{{ x }}{% endfor %}",
    ]) {
      await assertSame(template)
    }
    await assertSame(
      "{% macro m(a) %}{% set x=a %}{% block b %}{% for j in [1] %}{% set x='M' %}{% set a='N' %}{% endfor %}[{{ x }}]{% endblock %}|{{ x }}{% endmacro %}{{ m('R') }}|{{ x }}",
    )
    await assertSame(
      "{% for i in [1] %}{% set x='R' %}{% block b %}{% for j in [1] %}{% block c %}{% set x='C' %}{{ x }}{% endblock %}{% endfor %}{{ x }}{% endblock %}|{{ x }}{% endfor %}",
    )
  })

  test('comparisons coerce arrays containing encoded captures to their represented strings', async () => {
    for (const icon of ['\uE000', '\u0001', '1']) {
      const pre = '{% set x %}{{ icon }}{% endset %}'
      for (const expr of [
        '[x] == icon',
        'icon == [x]',
        '[[x]] == icon',
        '[x] != icon',
        '[x] == x',
        'x == [x]',
        '[x] === icon',
        'icon === [x]',
        '[x] !== icon',
        '[x] < icon',
        '[x] <= icon',
        '[x] > icon',
        '[x] >= icon',
        'icon >= [x]',
        '[x] < [icon]',
        '[x, null, missing, 2, [x]] == icon + ",,,2," + icon',
        '[x] == 1',
        '[x] < 2',
        '2 > [x]',
        '[x] == none',
        '[x] != missing',
        '[x] == false',
        '[x] == {"a": 1}',
      ]) {
        await assertSame(pre + '{{ ' + expr + ' }}', { icon }, { autoescape: false })
      }
      await assertSame(
        '{% macro m() %}{{ icon }}{% endmacro %}{{ [m()] == icon }}|{{ [m()] >= icon }}|{{ [m()] === icon }}',
        { icon },
      )
    }
  })

  test('strict array comparisons retain the internal captured-value behavior', async () => {
    const env = new runjucks.Environment()
    const template =
      '{% set x %}{{ icon }}{% endset %}{{ [x] === [x] }}|{{ [x] === [icon] }}|{{ [x] == [x] }}|{{ [x] !== [[x]] }}'
    // Nunjucks compares distinct arrays by identity; runjucks uses structural equality.
    assert.equal(env.renderString(template, { icon: '\uE000' }), 'true|false|true|true')
    assert.equal(
      await env.renderStringAsync(template, { icon: '\uE000' }),
      'true|false|true|true',
    )
  })

  test('comparisons distinguish unpaired UTF-16 units nested in arrays', async () => {
    // Compare both halves of a surrogate pair against genuine private-use characters.
    for (const expr of [
      '[c] == marker',
      '[c] == c',
      '[c] < marker',
      '[c] > marker',
      '[[c]] >= c',
      '[c] === c',
      '[c, c] == marker',
      '[c, marker] < [marker, c]',
      '[c] < 2',
    ]) {
      await assertSame(
        '{% for c in s %}{% set x %}{{ c }}{% endset %}{{ ' + expr + ' }}|{% endfor %}',
        { s: '😀', marker: '' },
      )
    }
    for (const marker of ['', '']) {
      await assertSame(
        '{% for c in s %}{{ [c] == marker }}|{{ [c] < marker }}|{{ [c] > marker }}|{% endfor %}',
        { s: '😀', marker },
      )
    }
  })

  test('context objects with invalid surrogate tags remain ordinary objects', async () => {
    for (const value of [0, 65, 53248, 0xd7ff, 0xe000, 65536 + 0xd800, -1, 1.5]) {
      const x = { __runjucks_u16: value }
      await assertSame('{{ x }}|{{ x is mapping }}|{{ x is string }}|{{ x|dump }}', { x })
    }
    const env = new runjucks.Environment()
    const context = { x: { __runjucks_u16: 53248 } }
    assert.equal(env.renderString('{{ x }}', context), '[object Object]')
    assert.equal(await env.renderStringAsync('{{ x }}', context), '[object Object]')
    await assertSame("{% for c in '😀' %}{{ c }}{% endfor %}")
  })

  test('filter blocks preserve unpaired UTF-16 units', async () => {
    for (const autoescape of [false, true]) {
      for (const filter of [
        'upper',
        'lower',
        'capitalize',
        'title',
        'trim',
        'string',
        'escape',
        'safe',
        'length',
        'reverse',
        'first',
        'last',
      ]) {
        await assertSame(
          "{% for c in '😀' %}{% filter " + filter + " %}{{ c }}{% endfilter %}{% endfor %}",
          {},
          { autoescape },
        )
      }
      await assertSame(
        "{% filter upper %}{% for c in '😀' %}{{ c }}{% endfor %} <a>{{ icon }}{% endfilter %}",
        { icon: '\uE000' },
        { autoescape },
      )
      await assertSame(
        "{% for c in '😀' %}{% filter replace('z', c) %}{{ c }}{% endfilter %}{% endfor %}",
        {},
        { autoescape },
      )
    }
    await assertSame("{% filter upper %}{{ nested }}{% endfilter %}", { nested: 'plain' })
    await assertSame(
      "{% filter replace('z', 'c') %}{% for c in '😀' %}{{ c }}{% endfor %}<z>{% endfilter %}",
      {},
      { autoescape: false },
    )
    await assertSame(
      "{% filter replace('z', 'c') %}<z>{% for c in '😀' %}{{ c }}{% endfor %}>{% endfilter %}",
    )
  })

  test('groupby uses decoded attribute values as keys and preserves grouped objects', async () => {
    for (const icon of ['\uE000', '\u0001', '<']) {
      const pre = '{% set a %}{{ icon }}a{% endset %}{% set b %}{{ icon }}b{% endset %}'
      await assertSame(
        pre +
          "{% for k,v in [{'x':a},{'x':b},{'x':icon+'a'}]|groupby('x') %}{{ k }}:{{ v|length }};{% endfor %}",
        { icon },
      )
      await assertSame(
        pre +
          "{% for k,v in [{'x':[a,1]},{'x':[a,2]},{'x':[icon+'a',1]}]|groupby('x') %}{{ k }}:{{ v|length }};{% endfor %}",
        { icon },
      )
      await assertSame(
        "{% macro m() %}<b>{{ icon }}</b>{% endmacro %}{% set groups = [{'x':m()}]|groupby('x') %}{% for k,v in groups %}{{ k }}:{{ v[0].x }}{% endfor %}",
        { icon },
        { autoescape: true },
      )
    }
  })

  test('default filters preserve encoded and safe array elements', async () => {
    for (const autoescape of [false, true]) {
      for (const filter of ['default', 'd']) {
        await assertSame(
          '{% macro m() %}<b>{{ icon }}</b>{% endmacro %}' +
            '{{ [m()]|' + filter + '([])|first }}|' +
            '{{ [m()]|' + filter + '([], true)|first }}|' +
            '{{ missing|' + filter + '([m()])|first }}',
          { icon: '\uE000' },
          { autoescape },
        )
        await assertSame(
          "{% set units = [] %}{% for c in '😀' %}{{ [c]|" + filter + "([])|first }}{% endfor %}",
          {},
          { autoescape },
        )
      }
    }
  })

  test('property lookups decode encoded strings in keys and support dynamic subscripts', async () => {
    const context = { icon: '\uE000', obj: { '\uE000': 'YES', '\uE000z': 'ZZ' } }
    for (const k of ['0', 'length', 0, 1, 1.5, -1, [0]]) {
      await assertSame(
        '{% set x %}{{ icon }}a{% endset %}{{ x[k] }}|{{ x[0] }}',
        { ...context, k },
      )
    }
    await assertSame(
      '{% set x %}{{ icon }}{% endset %}{% set z %}{{ icon }}z{% endset %}' +
        '{{ obj[x] }}|{{ obj[z] }}|{{ [10, 20][zero] }}|{{ x[zero] }}',
      { ...context, zero: 0 },
    )
    await assertSame(
      "{% set zero %}{{ text }}{% endset %}{{ arr[zero] }}|{{ str[zero] }}|{{ arr[[zero]] }}",
      { text: '\uE000', arr: [10], str: 'ab' },
    )
    await assertSame(
      "{% set x %}{{ icon }}{% endset %}{{ arr[x] }}",
      { icon: '\uE000', arr: { '\uE000': 3 } },
    )
  })

  test('custom tests receive decoded strings nested in inputs and arguments', async () => {
    const renv = new runjucks.Environment()
    const nenv = new nunjucks.Environment(null, { dev: true })
    const check = (v, other) => {
      seen.push(JSON.stringify([v, other]))
      return Array.isArray(v) ? typeof v[0] === 'string' : typeof v === 'object' && v !== null
    }
    let seen = []
    renv.addTest('inspectencoded', check)
    nenv.addTest('inspectencoded', check)
    for (const expr of [
      '[x] is inspectencoded(x)',
      "{'a': [x, m()]} is inspectencoded([x])",
      "x is inspectencoded({'a': x})",
      "'plain' is inspectencoded([x])",
    ]) {
      const template =
        '{% set x %}{{ icon }}{% endset %}{% macro m() %}<b>{{ icon }}</b>{% endmacro %}{{ ' +
        expr +
        ' }}'
      seen = []
      const expected = nenv.renderString(template, { icon: '\uE000' })
      const expectedSeen = seen
      seen = []
      assert.equal(renv.renderString(template, { icon: '\uE000' }), expected, template)
      const syncSeen = seen
      seen = []
      assert.equal(await renv.renderStringAsync(template, { icon: '\uE000' }), expected, template)
      for (const record of [...syncSeen, ...seen]) {
        assert.equal(record.includes('__runjucks_'), false, record)
      }
      assert.equal(syncSeen.length, expectedSeen.length)
    }
    await assertSame(
      "{% set x %}{{ icon }}{% endset %}{{ [x] is mapping }}|{{ [x] is string }}",
      { icon: '\uE000' },
    )
  })

  test('custom filters receive recursively decoded argument containers', async () => {
    const renv = new runjucks.Environment()
    const nenv = new nunjucks.Environment(null, { dev: true })
    const fn = (_input, arg, extra) => {
      const values = Array.isArray(arg)
        ? arg
        : arg && typeof arg === 'object'
          ? Object.values(arg)
          : [arg]
      return values.map((v) => (typeof v === 'string' ? 's:' + v : typeof v)).join(',') +
        (extra === undefined ? '' : '|' + (typeof extra === 'string'))
    }
    renv.addFilter('argstrings', fn)
    nenv.addFilter('argstrings', fn)
    for (const expr of [
      "''|argstrings([x])",
      "x|argstrings({'a': x}, x)",
      "[x]|argstrings([x, 1])",
      "''|argstrings(['plain'])",
    ]) {
      const template = '{% set x %}{{ icon }}{% endset %}{{ ' + expr + ' }}'
      const expected = nenv.renderString(template, { icon: '\uE000' })
      assert.equal(renv.renderString(template, { icon: '\uE000' }), expected, template)
      assert.equal(await renv.renderStringAsync(template, { icon: '\uE000' }), expected, template)
    }
    renv.addFilter('deepstrings', (_input, arg) => {
      return typeof arg[0][0] === 'string' ? arg[0][0] : 'encoded'
    })
    const template = '{% set x %}{{ icon }}{% endset %}{{ x|deepstrings([[x]]) }}'
    assert.equal(renv.renderString(template, { icon: '\uE000' }), '\uE000')
    assert.equal(await renv.renderStringAsync(template, { icon: '\uE000' }), '\uE000')

    renv.addFilter('kwargsstrings', (_input, ...args) => {
      return JSON.stringify(args).includes('__runjucks_') ? 'encoded' : 'decoded'
    })
    const kw = '{% set x %}{{ icon }}{% endset %}{{ ""|kwargsstrings(arg=[x]) }}'
    assert.equal(renv.renderString(kw, { icon: '\uE000' }), 'decoded')
    assert.equal(await renv.renderStringAsync(kw, { icon: '\uE000' }), 'decoded')
  })

  test('custom filters receive decoded captures nested in input arrays', async () => {
    const renv = new runjucks.Environment()
    const nenv = new nunjucks.Environment(null, { dev: true })
    const firststring = (value) => String(typeof value[0].a === 'string')
    // Report the type of every string nested in the input (and whether any internal
    // encoding marker leaked through) without emitting backslashes.
    const desc = (value) => {
      const types = []
      const walk = (v) => {
        if (typeof v === 'string') types.push('string')
        else if (Array.isArray(v)) v.forEach(walk)
        else if (v && typeof v === 'object') {
          if (Object.keys(v).some((k) => k.startsWith('__runjucks_'))) types.push('encoded')
          Object.values(v).forEach(walk)
        } else types.push(typeof v)
      }
      walk(value)
      return types.join(',')
    }
    renv.addFilter('firststring', firststring)
    nenv.addFilter('firststring', firststring)
    renv.addFilter('desc', desc)
    nenv.addFilter('desc', desc)
    for (const icon of ['\uE000', '\u0001', '\uE7FF']) {
      for (const expr of ['[{a:x}]|firststring', '[{a:x}]|desc', '[{a:[x]}]|desc', '[[{a:x}]]|desc']) {
        const template = '{% set x %}{{ icon }}{% endset %}{{ ' + expr + ' }}'
        const expected = nenv.renderString(template, { icon })
        assert.equal(renv.renderString(template, { icon }), expected, template)
        assert.equal(await renv.renderStringAsync(template, { icon }), expected, template)
      }
      const loop = "{% for c in '😀' %}{{ [{a:c}]|firststring }}{% endfor %}"
      const expectedLoop = nenv.renderString(loop, {})
      assert.equal(renv.renderString(loop, {}), expectedLoop, loop)
      assert.equal(await renv.renderStringAsync(loop, {}), expectedLoop, loop)
    }
  })

  test('regular expression replacement preserves UTF-16 surrogate units', async () => {
    for (const expr of [
      "c|replace(r/a/, 'z')",
      "c|replace(r/[\\s\\S]/, '$&')",
      "c|replace(r/([\\s\\S])/, '$1')",
      "c|replace(r/a/g, 'z')",
      "'a'|replace(r/a/, c)",
    ]) {
      await assertSame("{% for c in '😀' %}{{ " + expr + " }}{% endfor %}")
    }
    for (const regex of ['r/a/', 'r/a/g', 'r/(a)/g']) {
      await assertSame(
        "{% for c in '😀' %}{% set x %}{{ c }}a{% endset %}{{ x|replace(" +
          regex +
          ", '') }}{% endfor %}",
      )
      await assertSame(
        "{% for c in '😀' %}{% set x %}a{% endset %}{{ x|replace(" + regex + ", c) }}{% endfor %}",
      )
    }
    await assertSame(
      "{% for c in '😀' %}{% set x %}{{ c }}{% endset %}{{ x|replace(r/z/, '') }}{% endfor %}",
    )
    await assertSame(
      "{% set x %}{{ icon }}a{% endset %}{{ x|replace(r/(a)/g, '[$1]-$$') }}",
      { icon: '\uE000' },
    )
  })

  test('membership coerces arrays containing encoded captures to strings', async () => {
    const ctx = { icon: '\uE000', obj: { '\uE000': 1, '\uE000,a': 2 }, list: ['\uE000'] }
    for (const expr of [
      '[x] in icon',
      "[x, 'a'] in 'prefix' + icon + ',a'",
      '[[x]] not in icon',
      '[x] in obj',
      "[x, 'a'] in obj",
      '[x, null, missing] in icon',
      'x in [icon]',
      'icon in [x]',
      'x in list',
      '[x] in [[x]]',
      'arr in [arr]',
      'arr in list2',
    ]) {
      await assertSame('{% set x %}{{ icon }}{% endset %}{{ ' + expr + ' }}', {
        ...ctx,
        arr: [1],
        list2: [[1]],
      })
    }
    for (const expr of [
      '[c] in c',
      "[c, 'a'] in (c + ',a')",
      '[[c]] in c',
      "[c] not in 'abc'",
      '[c] in [c]',
      'c in [c]',
    ]) {
      await assertSame(
        "{% for c in '😀' %}{% if loop.first %}{{ " + expr + " }}|{% set x %}{{ c }}{% endset %}{{ " +
          expr.replaceAll('c]', 'x]') + ' }}{% endif %}{% endfor %}',
      )
    }
  })

  test('root assignments preserve shared object identity and exports', async () => {
    await assertSame(
      '{% set x = {a: 1} %}{% set y = x %}{{ y in [x] }}|{% for i in [1] %}{% set x = y %}{% endfor %}{{ x in [y] }}',
    )
    await assertSame(
      "{% set x = [1] %}{{ x }}{% block b %}{% for i in [1] %}{% set x = [2] %}{% endfor %}{% endblock %}|{{ x }}",
    )
  })

  test('builtin filters preserve direct loop surrogate units', async () => {
    for (const expr of [
      'c|list',
      'c|list|join',
      "c|list|join('-')",
      'c|sort',
      'c|slice(1)',
      'c|batch(1)',
      "c|batch(1, 'x')",
      'c|list|first',
      'c|list|reverse|join',
      'c|list|sort|join',
      'c|list|batch(1)|first|join',
      "c|replace('\ufffd', 'X')",
      "c|replace('a', 'z')",
    ]) {
      await assertSame("{% for c in '😀' %}{{ " + expr + " }}{% endfor %}")
      await assertSame("{% set x %}😀{% endset %}{% for c in x %}{{ " + expr + " }}{% endfor %}")
      await assertSame("{% for c in 'a😀b' %}{{ " + expr + " }}{% endfor %}")
    }
  })

  test('async child rendering preserves literal output-escape characters', async () => {
    const lit = 'A\u0001\u0002ZB'
    for (const t of [
      lit,
      '{% if true %}' + lit + '{% endif %}',
      '{% for i in [1] %}' + lit + '{% endfor %}',
      '{% macro m() %}' + lit + '{% endmacro %}{{ m() }}',
      '{% if true %}{% if true %}' + lit + '{% endif %}{% endif %}',
      '{% set x %}' + lit + '{% endset %}{{ x }}',
      '{% if true %}A\uE000\u0001B{% endif %}',
    ]) {
      await assertSame(t)
    }
  })

  test('imported bindings are not automatically re-exported', async () => {
    const map = {
      dep: "{% set x='X' %}{% macro dm() %}D{% endmacro %}",
      lib: "{% from 'dep' import x, dm %}{% macro lm() %}{{ x }}{{ dm() }}{% endmacro %}{% set y = 'Y' %}",
      lib2: "{% import 'dep' as d %}",
      libb: "{% block b %}{% import 'dep' as d %}{% macro bm() %}B{% endmacro %}{% endblock %}",
      a1: "{% import 'lib' as l %}{{ l.x is defined }}|{{ l.dm is defined }}|{{ l.lm is defined }}|{{ l.y }}|{{ l.lm() }}",
      a2: "{% import 'lib2' as l %}{{ l.d is defined }}|{{ l.x is defined }}",
      a3: "{% from 'lib' import lm, y %}{{ lm() }}{{ y }}",
      a4: "{% import 'libb' as l %}{{ l.bm is defined }}|{{ l.d is defined }}",
      a5: "{% from 'lib' import x %}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: true }
      },
    })
    const ne = new nunjucks.Environment(new L(), { autoescape: false })
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    const outcome = async (f) => {
      try {
        return 'ok:' + (await f())
      } catch (e) {
        return 'err:' + /cannot import '[^']*'/.exec(e.message)[0]
      }
    }
    for (const name of ['a1', 'a2', 'a3', 'a4', 'a5']) {
      const expected = await outcome(() => ne.render(name, {}))
      assert.equal(await outcome(() => env.renderTemplate(name, {})), expected, name)
      assert.equal(await outcome(() => env.renderTemplateAsync(name, {})), expected, 'async ' + name)
    }
  })

  test('strict equality keeps encoded SafeString object semantics', async () => {
    for (const t of [
      '{% macro m() %}{{ icon }}{% endmacro %}{% set x=m() %}{{ x === icon }}|{{ x !== icon }}',
      '{% macro m() %}{{ icon }}{% endmacro %}{% set x=m() %}{{ icon === x }}|{{ icon !== x }}',
      '{% macro m() %}{{ icon }}{% endmacro %}{{ m() === icon }}|{{ m() !== icon }}',
      '{% macro m() %}{{ icon }}{% endmacro %}{% set x=m() %}{{ x == icon }}|{{ x != icon }}',
      '{% macro m() %}{{ icon }}{% endmacro %}{% set x=m() %}{{ x === x }}',
      '{% set x %}{{ icon }}{% endset %}{{ x === icon }}|{{ x !== icon }}',
    ]) {
      await assertSame(t, { icon: '\uE000' })
    }
  })

  test('caller bodies of imported macros do not write into the caller context', async () => {
    const map = {
      lib: "{% macro m() %}{{ caller() }}{% endmacro %}{% macro p(a) %}{{ caller(a) }}{% endmacro %}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: true }
      },
    })
    const ne = new nunjucks.Environment(new L(), { autoescape: false })
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    for (const body of [
      "{% set x='ROOT' %}{% import 'lib' as l %}{% call l.m() %}{% set x='CHANGED' %}{{ x }}{% endcall %}|{{ x }}",
      "{% set x='ROOT' %}{% import 'lib' as l %}{% call(a) l.p('A') %}{% set x=a %}{{ x }}{% endcall %}|{{ x }}",
      "{% set x='ROOT' %}{% import 'lib' as l %}{% call l.m() %}{% set x='C' %}{% call l.m() %}{% set x='D' %}{{ x }}{% endcall %}{{ x }}{% endcall %}|{{ x }}",
    ]) {
      map.t = body
      env.setTemplateMap(map)
      const expected = ne.render('t', {})
      assert.equal(env.renderTemplate('t', {}), expected, body)
      assert.equal(await env.renderTemplateAsync('t', {}), expected, 'async ' + body)
    }
  })

  test('block imports and macros replace context-only names outside the block', async () => {
    const map = { dep: "{% set y='Y' %}{% macro dm() %}D{% endmacro %}" }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: true }
      },
    })
    const ne = new nunjucks.Environment(new L(), { autoescape: false })
    const env = new runjucks.Environment()
    for (const [body, ctx] of [
      ["{% block b %}{% from 'dep' import y as x %}{{ x }}{% endblock %}|{{ x }}", { x: 'CTX' }],
      ["{% set x='T' %}{% block b %}{% from 'dep' import y as x %}{{ x }}{% endblock %}|{{ x }}", { x: 'CTX' }],
      ["{% block b %}{% import 'dep' as x %}{{ x.y }}{% endblock %}|{{ x.y }}", { x: 'CTX' }],
      ["{% block b %}{% from 'dep' import dm as x %}{{ x() }}{% endblock %}|{{ x is defined }}", {}],
      ["{% block b %}{% from 'dep' import y as x %}{% endblock %}|{{ x }}", {}],
    ]) {
      map.t = body
      env.setTemplateMap(map)
      const expected = ne.render('t', ctx)
      assert.equal(env.renderTemplate('t', ctx), expected, body)
      assert.equal(await env.renderTemplateAsync('t', ctx), expected, 'async ' + body)
    }
  })

  test('imported namespaces do not expose internal metadata', async () => {
    const map = {
      lib: "{% set x='X' %}",
      t: "{% import 'lib' as l %}{{ l|length }}|{% for k, v in l %}{{ k }}={{ v }};{% endfor %}|{{ l|dictsort|length }}|{{ l.x }}|{{ l.__runjucks_import_ns is defined }}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: true }
      },
    })
    const ne = new nunjucks.Environment(new L(), { autoescape: false })
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    const expected = ne.render('t', {})
    assert.equal(expected, '1|x=X;|1|X|false')
    assert.equal(env.renderTemplate('t', {}), expected)
    assert.equal(await env.renderTemplateAsync('t', {}), expected)
  })

  test('urlencode keeps query-pair arrays and dictionaries when they contain captured strings', async () => {
    const renv = new runjucks.Environment()
    // Runjucks percent-escapes with lowercase hex while Nunjucks uses uppercase.
    const norm = (s) => s.replace(/%[0-9a-f]{2}/gi, (m) => m.toUpperCase())
    for (const icon of ['\uE000', '\u0001', '\uE7FF']) {
      for (const expr of ["[['a', x]]", "[['a', x], ['b', 'c']]", "[[x, 'a']]", "[['a', x, 'extra']]", '[x, 1]', "{'q': x}", "{'q': x, 'b': 'c'}", "{'q': [x]}"]) {
        const template = '{% set x %}{{ icon }}{% endset %}{{ ' + expr + ' | urlencode }}'
        const expected = norm(nunjucks.renderString(template, { icon }))
        assert.equal(norm(renv.renderString(template, { icon })), expected, template)
        assert.equal(norm(await renv.renderStringAsync(template, { icon })), expected, 'async ' + template)
      }
    }
  })

  test('filters keep nested arrays intact when they contain captured strings', async () => {
    for (const icon of ['\uE000', '\u0001', '\uE7FF']) {
      for (const shape of ['[[x]]', '[[x], ["z"]]', '["z", [x]]', '[[x, "z"]]', '[[{a: x}]]']) {
        for (const f of ['replace("z", "y")', 'rejectattr("a")', 'dump']) {
          const template = '{% set x %}{{ icon }}{% endset %}{{ ' + shape + '|' + f + '|dump|safe }}'
          const expected = nunjucks.renderString(template, { icon })
          assert.equal(runjucks.renderString(template, { icon }), expected, template)
          assert.equal(await new runjucks.Environment().renderStringAsync(template, { icon }), expected, 'async ' + template)
        }
      }
    }
  })

  test('call block parameters do not leak out of imported macro calls', async () => {
    const map = {
      lib: "{% macro m() %}{{ caller('ARG') }}{% endmacro %}{% macro n(y) %}{{ caller(y) }}{% endmacro %}",
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: true }
      },
    })
    const ne = new nunjucks.Environment(new L(), { autoescape: true })
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    for (const body of [
      "{% set x='ROOT' %}{% import 'lib' as l %}{% call(x) l.m() %}{{x}}{% endcall %}|{{x}}",
      "{% set x='ROOT' %}{% from 'lib' import m %}{% call(x) m() %}{{x}}{% endcall %}|{{x}}",
      "{% set x='ROOT' %}{% import 'lib' as l %}{% call(x) l.n('ARG') %}{{x}}{% endcall %}|{{x}}",
      "{% set x='ROOT' %}{% import 'lib' as l %}{% call(x, y) l.m() %}{{x}}{% endcall %}|{{x}}",
      "{% import 'lib' as l %}{% call(x) l.m() %}{{x}}{% endcall %}|{{ x is defined }}",
      "{% set x='ROOT' %}{% import 'lib' as l %}{% call(x) l.m() %}{% set x='INNER' %}{{x}}{% endcall %}|{{x}}",
      "{% set x='ROOT' %}{% macro m() %}{{ caller('ARG') }}{% endmacro %}{% call(x) m() %}{{x}}{% endcall %}|{{x}}",
    ]) {
      map.t = body
      env.setTemplateMap(map)
      const expected = ne.render('t', {})
      assert.equal(env.renderTemplate('t', {}), expected, body)
      assert.equal(await env.renderTemplateAsync('t', {}), expected, 'async ' + body)
    }
  })

  test('escaping filters mark direct loop surrogate units safe', async () => {
    for (const expr of [
      'c|safe is escaped',
      'c|escape is escaped',
      'c|e is escaped',
      'c|forceescape is escaped',
    ]) {
      await assertSame("{% for c in '😀' %}{{ " + expr + " }}|{% endfor %}")
      await assertSame("{% set x %}😀{% endset %}{% for c in x %}{{ " + expr + " }}|{% endfor %}")
    }
  })

  test('dynamic template loading decodes captured template names', async () => {
    for (const icon of ['\uE000', '\u0001', '\uE7FF', 'plain']) {
      const capture = '{% set name %}{{ icon }}.njk{% endset %}'
      const bodies = [
        capture + '{% include name %}',
        capture + '{% extends name %}',
        capture + '{% extends "middle.njk" %}',
        '{% include icon ~ ".njk" %}',
      ]
      const map = {
        [icon + '.njk']: 'OK',
        'middle.njk': '{% extends name %}',
      }
      const L = nunjucks.Loader.extend({
        getSource(name) {
          const src = map[name]
          return src === undefined ? null : { src, path: name, noCache: true }
        },
      })
      const ne = new nunjucks.Environment(new L(), { autoescape: false })
      const env = new runjucks.Environment()
      env.configure({ autoescape: false })
      bodies.forEach((body, i) => {
        map['main' + i] = body
      })
      env.setTemplateMap(map)
      for (let i = 0; i < bodies.length; i++) {
        const expected = ne.getTemplate('main' + i).render({ icon, name: [icon + '.njk'] })
        assert.equal(expected, 'OK', bodies[i])
        assert.equal(
          env.renderTemplate('main' + i, { icon, name: [icon + '.njk'] }),
          expected,
          bodies[i],
        )
        assert.equal(
          await env.renderTemplateAsync('main' + i, { icon, name: [icon + '.njk'] }),
          expected,
          'async ' + bodies[i],
        )
      }
    }
  })

  test('dynamic imports decode captured template names', async () => {
    const icon = '\uE000'
    const map = {
      [icon + '.njk']: '{% macro m() %}OK{% endmacro %}',
      a: '{% set name %}{{ icon }}.njk{% endset %}{% import name as lib %}{{ lib.m() }}',
      b: '{% set name %}{{ icon }}.njk{% endset %}{% from name import m %}{{ m() }}',
    }
    const L = nunjucks.Loader.extend({
      getSource(name) {
        const src = map[name]
        return src === undefined ? null : { src, path: name, noCache: true }
      },
    })
    const ne = new nunjucks.Environment(new L(), { autoescape: false })
    const env = new runjucks.Environment()
    env.setTemplateMap(map)
    for (const name of ['a', 'b']) {
      const expected = ne.render(name, { icon })
      assert.equal(expected, 'OK')
      assert.equal(env.renderTemplate(name, { icon }), expected)
      assert.equal(await env.renderTemplateAsync(name, { icon }), expected)
    }
  })

})
