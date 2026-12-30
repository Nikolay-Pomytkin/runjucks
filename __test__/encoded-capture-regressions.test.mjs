import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { Environment } from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

async function both(env, template, context, expected) {
  assert.equal(env.renderString(template, { ...context }), expected, 'sync: ' + JSON.stringify(template))
  assert.equal(await env.renderStringAsync(template, { ...context }), expected, 'async: ' + JSON.stringify(template))
}

test('custom filters preserve nested arrays and objects containing captured strings', async () => {
  for (const autoescape of [false, true]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    let seen
    const inspect = (v) => {
      seen.push(JSON.parse(JSON.stringify(v)))
      return JSON.stringify({ array: Array.isArray(v), value: v }).split(String.fromCharCode(92)).join('/')
    }
    rj.addFilter('inspectContainer', inspect)
    nj.addFilter('inspectContainer', inspect)
    for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1, 2), '😀', 'plain']) {
      for (const expr of [
        '[x]',
        '[[x, {a: x}], 1]',
        '{a: x, b: [x]}',
        'x',
      ]) {
        for (const call of ['inspectContainer', 'inspectContainer(x)']) {
          const t = '{% set x %}{{ icon }}{% endset %}{{ ' + expr + '|' + call + ' }}'
          seen = []
          const expected = nj.renderString(t, { icon })
          const expectedSeen = seen
          seen = []
          await both(rj, t, { icon }, expected)
          assert.deepEqual(seen, [expectedSeen[0], expectedSeen[0]], JSON.stringify({ t, icon }))
        }
      }
    }
  }
})

test('unescaped extension results preserve genuine control and private-use characters', async () => {
  for (const autoescape of [false, true]) {
    for (const extensionAutoescape of [false, true]) {
      const rj = new Environment()
      rj.setAutoescape(autoescape)
      const nj = new nunjucks.Environment(null, { autoescape })
      rj.addExtension('echo', ['echo'], { echo: 'endecho' }, (ctx, args, body) => body, {
        autoescape: extensionAutoescape,
      })
      nj.addExtension('echo', {
        tags: ['echo'],
        parse(parser, nodes) {
          const tok = parser.nextToken()
          const args = parser.parseSignature(null, true)
          parser.advanceAfterBlockEnd(tok.value)
          const body = parser.parseUntilBlocks('endecho')
          parser.advanceAfterBlockEnd()
          return new nodes.CallExtension(this, 'run', args, [body])
        },
        run(context, body) {
          const value = body()
          return extensionAutoescape ? value : new nunjucks.runtime.SafeString(value)
        },
      })
      for (const text of [
        'A' + String.fromCharCode(1, 2) + 'B',
        'A' + String.fromCharCode(1, 3, 0xE000) + 'B',
        '<b>' + String.fromCharCode(0xE000) + '</b>',
        '😀',
        'plain',
      ]) {
        for (const t of [
          '{% echo %}{{ text }}{% endecho %}',
          '{% set captured %}{% echo %}{{ text }}{% endecho %}{% endset %}{{ captured }}',
        ]) {
          await both(rj, t, { text }, nj.renderString(t, { text }))
        }
      }
    }
  }
})

test('switch matches encoded captures as primitive strings', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1), String.fromCharCode(1, 2), '😀', 'a']) {
    for (const t of [
      '{% set x %}{{ icon }}{% endset %}{% switch x %}{% case icon %}YES{% default %}NO{% endswitch %}',
      '{% set x %}{{ icon }}{% endset %}{% switch icon %}{% case x %}YES{% default %}NO{% endswitch %}',
      '{% set x %}{{ icon }}{% endset %}{% set y %}{{ icon }}{% endset %}{% switch x %}{% case y %}YES{% default %}NO{% endswitch %}',
      '{% set x %}{{ icon }}{% endset %}{% switch x %}{% case "other" %}A{% default %}NO{% endswitch %}',
      '{% set x %}{{ icon }}{% endset %}{% switch x %}{% case icon|safe %}SAFE{% default %}NO{% endswitch %}',
      '{% macro m() %}{{ icon }}{% endmacro %}{% switch m() %}{% case icon %}YES{% default %}NO{% endswitch %}',
    ]) {
      await both(rj, t, { icon }, nj.renderString(t, { icon }))
    }
  }
})

test('nested loops iterate direct surrogate units as one-unit strings', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const text of ['😀', 'a😀b', String.fromCharCode(0xE000), 'plain']) {
    for (const t of [
      '{% for c in text %}{% for d in c %}{{ d }}{% endfor %}{% endfor %}',
      '{% for c in text %}{% for k, d in c %}{{ d }}{% endfor %}{% endfor %}',
      '{% for c in text %}{% for d in c %}{% for e in d %}{{ e }}{% endfor %}{% endfor %}{% endfor %}',
      '{% set x %}{{ text }}{% endset %}{% for c in x %}{% for d in c %}{{ d }}{% endfor %}{% endfor %}',
      '{% set x %}{{ text|safe }}{% endset %}{% for c in x %}{% for k, d in c %}{{ d }}{% endfor %}{% endfor %}',
    ]) {
      await both(rj, t, { text }, nj.renderString(t, { text }))
    }
  }
  // Two-variable loops yield each surrogate unit once, without exposing internal markers.
  const rj2 = new Environment()
  const nj2 = new nunjucks.Environment(null)
  for (const env of [rj2, nj2]) {
    env.addFilter('unitCode', (v) => String(v.length))
  }
  const t = '{% for c in text %}{% for k, d in c %}{{ k }}={{ d|unitCode }};{% endfor %}{% endfor %}'
  await both(rj2, t, { text: '😀' }, nj2.renderString(t, { text: '😀' }))
})

test('join ignores falsy optional arguments for encoded captures', async () => {
  const rj = new Environment()
  rj.setAutoescape(false)
  const nj = new nunjucks.Environment(null, { autoescape: false })
  for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1), 'plain']) {
    for (const falsy of ['0', 'false', 'none', '""', 'missing']) {
      for (const expr of [
        "[x, 'b']|join(" + falsy + ")",
        "[x, 'b']|join(',', " + falsy + ")",
        "[{k: x}, {k: 'b'}]|join('-', 'k')",
        "[x, 'b']|join(x)",
      ]) {
        const t = '{% set x %}{{ icon }}{% endset %}{{ ' + expr + ' }}'
        await both(rj, t, { icon }, nj.renderString(t, { icon }))
      }
    }
  }
})

test('urlencode rejects lone surrogate units from string iteration', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const text of ['😀', 'a😀b', String.fromCharCode(0xE000), 'a b']) {
    for (const t of [
      '{% for c in text %}{{ c|urlencode }}{% endfor %}',
      '{% set x %}{{ text }}{% endset %}{% for c in x %}{{ c|urlencode }}{% endfor %}',
      '{% set x %}{{ text }}{% endset %}{{ x|urlencode }}',
      '{{ text|urlencode }}',
    ]) {
      let expected
      try {
        expected = { ok: true, value: nj.renderString(t, { text }) }
      } catch (e) {
        expected = { ok: false, error: 'URI malformed' }
        assert.match(e.message, /URI malformed/)
      }
      for (const mode of ['sync', 'async']) {
        let actual
        try {
          const value = mode === 'sync' ? rj.renderString(t, { text }) : await rj.renderStringAsync(t, { text })
          actual = { ok: true, value }
        } catch (e) {
          assert.match(e.message, /URI malformed/)
          actual = { ok: false, error: 'URI malformed' }
        }
        assert.deepEqual(actual, expected, mode + ': ' + JSON.stringify({ t, text }))
      }
    }
  }
})

test('async filter blocks decode positional and keyword capture arguments', async () => {
  const rj = new Environment()
  rj.setAutoescape(false)
  const nj = new nunjucks.Environment(null, { autoescape: false })
  const inspect = (v, ...args) => JSON.stringify({ v, args })
  rj.addAsyncFilter('inspectBlock', inspect)
  rj.addFilter('inspectSync', inspect)
  nj.addFilter('inspectBlock', inspect)
  nj.addFilter('inspectSync', inspect)
  for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1), 'plain']) {
    for (const args of ['x', '[x, {a: x}]', 'x, extra=[x]']) {
      const t = '{% set x %}{{ icon }}{% endset %}{% filter inspectBlock(' + args + ') %}{{ x }}{% endfilter %}'
      const st = t.replace('inspectBlock', 'inspectSync')
      const expected = nj.renderString(t, { icon })
      assert.equal(await rj.renderStringAsync(t, { icon }), expected, JSON.stringify({ t, icon }))
      await both(rj, st, { icon }, nj.renderString(st, { icon }))
    }
  }
})

test('replace uses the same count rules for surrogate arguments', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const text of ['😀', 'ab', String.fromCharCode(0xE000)]) {
    for (const count of ['-2', '-1', '0', '0.2', '1', '1.5', '2', '"2"', 'false', 'none', 'missing']) {
      for (const t of [
        '{% for c in text %}{{ c|replace(c, "X", ' + count + ') }}{% endfor %}',
        '{{ text|replace(text, "X", ' + count + ') }}',
      ]) {
        await both(rj, t, { text }, nj.renderString(t, { text }))
      }
    }
  }
})

test('structure-preserving builtin filters retain safe nested values', async () => {
  for (const autoescape of [true, false]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    const prefix = "{% macro m() %}<b>{{icon}}</b>{% endmacro %}{% set x %}{{icon}}{% endset %}"
    for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1, 2), 'plain']) {
      const templates = [
        prefix + "{% for item in [x, {'html':m()}]|selectattr('html') %}{{item.html}}{% endfor %}",
        prefix + "{% for item in [x, {'html':m()}]|rejectattr('skip') %}{{item.html}}|{{item}}{% endfor %}",
        prefix + "{% set groups = [x, {'k':'a','html':m()}, {'k':'a','html':x}]|groupby('k') %}{% for k, group in groups|dictsort %}{% for item in group %}{{k}}:{{item.html}};{% endfor %}{% endfor %}",
        prefix + "{% set groups = [x, m(), m()]|groupby() %}{% for k, group in groups|dictsort %}{% for item in group %}{{k}}:{{item}};{% endfor %}{% endfor %}",
      ]
      for (const filter of ["selectattr('html')", "rejectattr('html')", "selectattr(key)", "rejectattr(key)", "reverse", "list"]) {
        templates.push(prefix + "{% for item in [x, {'html':m(), 'raw':x}, {'html':m(), 'flag':false}, {'html':''}, {}, [m()]]|" + filter + " %}[{{item.html}}|{{item.raw}}|{{item}}]{% endfor %}")
      }
      const context = { icon, key: 'html' }
      for (const t of templates) {
        await both(rj, t, context, nj.renderString(t, context))
      }
    }
    const context = { icon: String.fromCharCode(0xE000), text: '😀' }
    const t = prefix + '{% for item in [[m()], [], [x, m()]]|selectattr(0) %}{{ item[0] }}{% endfor %}'
    await both(rj, t, context, nj.renderString(t, context))
    const units = '{% for c in text %}{% set items = [c, c]|rejectattr("missing") %}{{ items|length }};{% endfor %}'
    await both(rj, units, context, nj.renderString(units, context))
  }
})

test('regex and literal replacements coerce encoded replacement arrays', async () => {
  for (const autoescape of [false, true]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1, 2), '<b>', 'plain', '😀']) {
      const templates = []
      for (const replacement of ['[x]', '[x, none, missing, [x, 2]]', 'x', 'none', '0']) {
        templates.push("{% set x %}{{icon}}{% endset %}{{ 'aa'|replace(r/a/g, " + replacement + ") }}")
        templates.push("{% set x %}{{icon}}{% endset %}{% for c in '😀' %}{{ c|replace(c, " + replacement + ") }}{% endfor %}")
      }
      templates.push("{% for c in '😀' %}{{ 'a'|replace(r/a/, [[c]]) }}{% endfor %}|{% for c in '😀' %}{{ 'a'|replace(r/a/, c) }}{% endfor %}")
      for (const t of templates) {
        await both(rj, t, { icon }, nj.renderString(t, { icon }))
      }
    }
  }
})

test('replacement defaults to undefined when its replacement argument is omitted', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const text of ['😀', 'abc', String.fromCharCode(0xE000)]) {
    for (const t of [
      '{% for c in text %}{{ c|replace(c) }};{% endfor %}',
      '{% for c in text %}{{ c|replace(c, missing) }};{% endfor %}',
      '{% for c in text %}{{ c|replace(c, "") }};{% endfor %}',
      '{% for c in text %}{{ c|replace(c) ~ c|replace(c) }};{% endfor %}',
      '{{ text|replace(text) }}',
      '{% set x %}{{text}}{% endset %}{{ x|replace(x) }}',
      '{{ text|replace(r/a/) }}',
    ]) {
      await both(rj, t, { text }, nj.renderString(t, { text }))
    }
  }
})

test('property lookups distinguish lone surrogate keys from replacement characters', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  const fffd = String.fromCharCode(0xFFFD)
  const context = {
    obj: {
      [fffd]: 'BAD',
      [fffd + ',x']: 'BAD ARRAY',
      '😀': 'emoji',
      [String.fromCharCode(0xE000)]: 'private',
      plain: 'plain',
    },
  }
  for (const text of ['😀', fffd, '😀' + fffd, String.fromCharCode(0xE000), 'plain']) {
    for (const t of [
      '{% for c in text %}[{{ obj[c] }}]{% endfor %}',
      "{% for c in text %}[{{ obj[[c]] }}|{{ obj[[c, 'x']] }}]{% endfor %}",
      '{% for c in text %}{{ obj[c ~ "😀"] }}{% endfor %}',
      '{% set pair = "" %}{% for c in text %}{% set pair = pair ~ c %}{% endfor %}{{ obj[pair] }}',
      '{{ obj[text] }}',
      '{% set x %}{{text}}{% endset %}{{ obj[x] }}',
      '{% for c in text %}[{{ [1,2][c] }}|{{ "ab"[c] }}]{% endfor %}',
      '{% for c in text %}{{ cycler(1,2)[c] }}{% endfor %}',
      '{% for c in text %}{{ r/a/ [c] }}{% endfor %}',
    ]) {
      const ctx = { ...context, text }
      await both(rj, t, ctx, nj.renderString(t, ctx))
    }
  }
})

test('builtin filters normalize nested encoded arguments and retain fill values', async () => {
  for (const autoescape of [false, true]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1, 2), 'plain']) {
      for (const expr of [
        "'a'|replace('a', [x])",
        "'a'|replace([x], 'a')",
        "[1,2]|join([x])",
        "[x,2]|join([x])",
        "[{k:1},{k:2}]|join([x], ['k'])",
        "'abcdef'|truncate(3, true, [x])",
        "[1]|batch(2, [m()])",
        "[1,2,3]|slice(2, [m()])",
        "missing|default([x])",
        "'aa'|replace(r/a/g, [x])",
      ]) {
        const t = '{% set x %}{{icon}}{% endset %}{% macro m() %}<b>{{icon}}</b>{% endmacro %}{{ (' + expr + ') }}'
        await both(rj, t, { icon }, nj.renderString(t, { icon }))
      }
    }
    const templates = [
      "{% for c in '😀' %}{{ 'a'|replace('a', [c]) }}{% endfor %}",
      "{% for c in '😀' %}{{ ['', '']|join([c]) }}{% endfor %}",
      "{% for c in '😀' %}{{ 'abcdef'|truncate(0, true, [c]) }}{% endfor %}",
      "{% for c in '😀' %}{% set out = [1]|batch(2, [c]) %}{{ out|length }};{% endfor %}",
    ]
    for (const t of templates) {
      await both(rj, t, {}, nj.renderString(t, {}))
    }
  }
})

test('urlencode rejects unpaired surrogates in dictionaries and query pairs', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  const exprs = [
    "{'q':c}|urlencode",
    "{'q':[c]}|urlencode",
    "[[c,'v']]|urlencode",
    "[['q',c]]|urlencode",
    "[['q',[none,[c]]]]|urlencode",
    "[c]|urlencode",
    "{'q':{'nested':c} }|urlencode",
    "[['q','ok',c]]|urlencode",
    "{'q':c,'other':'ok'}|urlencode",
  ]
  for (const text of ['😀', 'ab', String.fromCharCode(0xE000), String.fromCharCode(1), String.fromCharCode(0xFFFD)]) {
    for (const expr of exprs) {
      for (const t of [
        '{% for c in text %}{{ ' + expr + ' }};{% endfor %}',
        '{% set c %}{{text}}{% endset %}{{ ' + expr + ' }}',
      ]) {
        let expected
        try {
          expected = { ok: true, value: nj.renderString(t, { text }) }
        } catch (e) {
          assert.match(e.message, /URI malformed/)
          expected = { ok: false }
        }
        for (const mode of ['sync', 'async']) {
          let actual
          try {
            const value = mode === 'sync' ? rj.renderString(t, { text }) : await rj.renderStringAsync(t, { text })
            actual = { ok: true, value }
          } catch (e) {
            assert.match(e.message, /URI malformed/)
            actual = { ok: false }
          }
          assert.deepEqual(actual, expected, mode + ': ' + JSON.stringify({ t, text }))
        }
      }
    }
  }
})

test('selection tests preserve encoded SafeString argument types', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1), 'plain']) {
    for (const filter of ['select', 'reject']) {
      for (const test of ['equalto', 'eq', 'sameas', 'ne']) {
        for (const arg of ['m()', 'x', 'icon', '[m()]']) {
          // The ne test compares two SafeStrings by value, for both plain and encoded text,
          // whereas Nunjucks compares separate SafeString objects by identity.
          const items = test === 'ne' && arg === 'm()' ? '[icon, x]' : '[icon, x, m()]'
          const t = "{% macro m() %}{{icon}}{% endmacro %}{% set x %}{{icon}}{% endset %}{{ " + items + "|" + filter + "('" + test + "', " + arg + ")|length }}"
          await both(rj, t, { icon }, nj.renderString(t, { icon }))
        }
      }
    }
  }
  for (const t of [
    "{% for c in '😀' %}{{ [c, replacement, '😀']|select('equalto', c)|length }}{{ [c, replacement]|reject('equalto', c)|length }};{% endfor %}",
    "{% macro m() %}{{icon}}{% endmacro %}{% for item in [1,2,3]|slice(2,m()) %}{{ item|last }}|{% endfor %}",
    "{% macro m() %}{{icon}}{% endmacro %}{% for item in [1]|batch(2,m()) %}{{ item|last }}|{% endfor %}",
  ]) {
    const ctx = { icon: String.fromCharCode(0xE000), replacement: String.fromCharCode(0xFFFD) }
    await both(rj, t, ctx, nj.renderString(t, ctx))
  }
})

test('groupby keeps unpaired surrogate keys separate from other keys', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const text of ['😀', 'a😀a', String.fromCharCode(0xE000) + '😀', 'plain']) {
    for (const expr of [
      "[{'k':c},{'k':replacement},{'k':c}]|groupby('k')",
      "[replacement,c,'start',c,marker,'start']|groupby()",
      "[[c],[[c]],[replacement,c]]|groupby()",
      "[{'k':[c]},{'k':replacement}]|groupby('k')",
      "[c,{'x':1}]|groupby('')",
    ]) {
      const ctx = { text, replacement: String.fromCharCode(0xFFFD), marker: String.fromCharCode(0xE000) }
      const count = '{% for c in text %}{{ (' + expr + ')|length }};{% endfor %}'
      await both(rj, count, ctx, nj.renderString(count, ctx))
    }
  }
  const summarize = (groups) => {
    const sizes = Object.values(groups).map(g => g.length)
    return sizes.join(',')
  }
  rj.addFilter('groupSizes', summarize)
  nj.addFilter('groupSizes', summarize)
  for (const text of ['😀', 'a😀a', 'plain']) {
    const ctx = { text, replacement: String.fromCharCode(0xFFFD), marker: String.fromCharCode(0xE000) }
    for (const expr of [
      "[replacement,c,'start',c,marker,'start']|groupby()",
      "[{'k':c},{'k':replacement},{'k':c},{'k':marker}]|groupby('k')",
    ]) {
      const t = '{% for c in text %}{{ (' + expr + ')|groupSizes }};{% endfor %}'
      await both(rj, t, ctx, nj.renderString(t, ctx))
    }
  }
})

test('path-anchored inline and compiled templates decode final output', async () => {
  const runjucks = require('../index.js')
  for (const autoescape of [false, true]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1, 2), '<😀>', 'plain']) {
      for (const t of [
        '{{ icon }}',
        '{% set x %}{{ icon }}{% endset %}{{ x }}',
        "{% for c in '😀' %}{{ c }}{% endfor %}{{ icon }}",
        '{% macro m() %}{{ icon }}{% endmacro %}{{ m() }}',
      ]) {
        const expected = nj.renderString(t, { icon })
        assert.equal(rj.renderString(t, { icon }, { path: 'page.njk' }), expected, 'sync: ' + t)
        const callbackResult = await new Promise((resolve, reject) => {
          rj.renderString(t, { icon }, { path: 'page.njk' }, (err, result) => err ? reject(err) : resolve(result))
        })
        assert.equal(callbackResult, expected, 'callback: ' + t)
        const compiled = runjucks.compile(t, rj, 'page.njk')
        assert.equal(compiled.render({ icon }), expected, 'compiled sync: ' + t)
        assert.equal(await compiled.renderAsync({ icon }), expected, 'compiled async: ' + t)
      }
    }
  }
})

test('array-coercing builtin filters preserve unpaired UTF-16 units', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  const ctx = {
    genuine: String.fromCharCode(0xE800),
    replacement: String.fromCharCode(0xFFFD),
    icon: String.fromCharCode(0xE000),
  }
  for (const f of ['string', 'escape', 'e', 'forceescape', 'safe', 'truncate(20)', 'string|upper']) {
    for (const input of ['[c]', '[[c]]']) {
      const t = "{% for c in '😀' %}{{ " + input + '|' + f + " }}{% endfor %}"
      await both(rj, t, ctx, nj.renderString(t, ctx))
    }
  }

  for (const input of ['[c, genuine, replacement]', "[genuine, [c], '<']"]) {
    for (const f of ['string', 'escape', 'e', 'forceescape', 'safe']) {
      const t = "{% for c in '😀' %}{{ (" + input + "|" + f + ")|dump }}{% endfor %}"
      const expected = nj.renderString(t, ctx).replaceAll('&#92;', '\\')
      await both(rj, t, ctx, expected)
    }
  }

  for (const f of ['truncate(20)', 'center(5)']) {
    const values = []
    const t = "{% for c in '😀' %}{{ ([c, genuine, replacement]|" + f + ")|dump }}|{% endfor %}"
    const collect = async () => [rj.renderString(t, ctx), await rj.renderStringAsync(t, ctx)]
    values.push(...await collect())
    for (const value of values) {
      assert.ok(value.includes(String.fromCharCode(92) + 'ud83d'), value)
      assert.ok(value.includes(String.fromCharCode(92) + 'ude00'), value)
      assert.ok(value.includes(ctx.genuine), value)
    }
  }

  const sum = "{% for c in '😀' %}{{ [c]|sum('', '')|dump }}|{% endfor %}"
  const slash = String.fromCharCode(92)
  await both(rj, sum, ctx, "&quot;0" + slash + "ud83d&quot;|&quot;0" + slash + "ude00&quot;|")

  const replace = "{% for c in '😀' %}{{ [c]|replace('missing', 'x')|dump }}|{% endfor %}"
  await both(rj, replace, ctx, "[&quot;" + String.fromCharCode(92) + "ud83d&quot;]|[&quot;" + String.fromCharCode(92) + "ude00&quot;]|")
})

test('numeric filter fallbacks preserve captured values and safety', async () => {
  for (const autoescape of [false, true]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1), 'plain']) {
      const ctx = { icon }
      for (const call of [
        'int(f())',
        'float(f())',
        'int(x)',
        'float(x)',
        'int(default=f())',
        "int([f()])",
        "float([f()])",
      ]) {
        const t = "{% macro f() %}<b>{{ icon }}</b>{% endmacro %}{% set x %}{{ icon }}{% endset %}{{ 'bad'|" + call + " }}"
        await both(rj, t, ctx, nj.renderString(t, ctx))
      }
    }
    for (const f of ['int', 'float']) {
      const t = "{% for c in '😀' %}{{ 'bad'|" + f + "(c) }}{% endfor %}"
      await both(rj, t, {}, nj.renderString(t, {}))
      const nested = "{% for c in '😀' %}{{ ('bad'|" + f + "([c]))|string }}{% endfor %}"
      await both(rj, nested, {}, nj.renderString(nested, {}))
    }
  }
})

test('filter-block regex replacements operate on original UTF-16 units', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  const slash = String.fromCharCode(92)
  const range = '[' + slash + 'uD800-' + slash + 'uDFFF]'
  const privateRange = '[' + slash + 'uE800-' + slash + 'uF8FF]'
  const cases = [
    [range, 'g', "'X'", 'c'],
    [range, '', "'X'", 'c'],
    [privateRange, 'g', "'X'", 'c'],
    ['.', 'g', "'X'", 'c'],
    [range, 'g', "'$&'", 'c'],
    [range, 'g', 'c', 'c'],
    ['a', 'g', "'<'", "'abc'"],
    ['a', '', "'X'", "'aaa'"],
  ]
  for (const [pattern, flags, replacement, input] of cases) {
    const suffix = " filter replace(r/" + pattern + "/" + flags + ", " + replacement + ") %}{{ " + input + " }}{% endfilter %}{% endfor %}"
    const t = "{% for c in '😀' %}{%" + suffix
    let expected
    try {
      expected = nj.renderString(t, {})
    } catch (e) {
      throw new Error('Nunjucks failed for ' + t + ': ' + e.message)
    }
    await both(rj, t, {}, expected)
  }
})

test('literal replacement ignores encoded and plain SafeString needles', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const icon of [String.fromCharCode(0xE000), String.fromCharCode(1), 'plain']) {
    for (const input of ['icon', 'x', 'm()']) {
      for (const needle of ['m()', 'm()|safe', "('plain'|safe)"]) {
        const t = "{% macro m() %}{{ icon }}{% endmacro %}{% set x %}{{ icon }}{% endset %}{{ " + input + "|replace(" + needle + ", 'X') }}"
        await both(rj, t, { icon }, nj.renderString(t, { icon }))
      }
      const t = "{% macro m() %}{{ icon }}{% endmacro %}{% set x %}{{ icon }}{% endset %}{{ " + input + "|replace(x, 'X') }}"
      await both(rj, t, { icon }, nj.renderString(t, { icon }))
    }
  }
  for (const needle of ['c|safe', "(c|escape)"]) {
    const t = "{% for c in '😀' %}{{ c|replace(" + needle + ", 'X') }}{% endfor %}"
    await both(rj, t, {}, nj.renderString(t, {}))
  }
  const t = "{% for c in '😀' %}{{ c|replace('missing'|safe, c) }}{% endfor %}"
  await both(rj, t, {}, nj.renderString(t, {}))
})

test('string loops isolate else bodies and register caller-visible loop variables', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const s of ['', 'ab', String.fromCharCode(0xE000), String.fromCharCode(1), '😀']) {
    for (const setup of ['', '{% set s %}{{ original }}{% endset %}']) {
      for (const body of [
        "{% for c in s %}{% else %}{% set leaked='YES' %}{% endfor %}{{ leaked }}",
        "{% for k, c in s %}{% else %}{% set leaked='YES' %}{% endfor %}{{ leaked }}",
        "{% macro w() %}{{ caller() }}{% endmacro %}{% for c in s %}{% call w() %}{% set c='X' %}{% endcall %}{{ c }}{% endfor %}",
        "{% macro w() %}{{ caller() }}{% endmacro %}{% for k, c in s %}{% call w() %}{% set k='X' %}{% set c='Y' %}{% endcall %}{{ k }}{{ c }}{% endfor %}",
      ]) {
        const t = setup + body
        const ctx = { s, original: s }
        await both(rj, t, ctx, nj.renderString(t, ctx))
      }
    }
  }
})

test('strict equality distinguishes surrogate strings from SafeString objects', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  for (const [left, right] of [
    ['c', 'c|safe'],
    ['c|safe', 'c'],
    ['captured', 'captured|safe'],
    ['captured|safe', 'c'],
    ['captured', 'c'],
    ["'plain'|safe", 'c'],
  ]) {
    const t = "{% for c in 'a😀' %}{% set captured %}{{ c }}{% endset %}" +
      "{{ " + left + " === (" + right + ") }}|{{ " + left + " !== (" + right + ") }}|" +
      "{{ " + left + " == (" + right + ") }};{% endfor %}"
    await both(rj, t, {}, nj.renderString(t, {}))
  }
  const same = "{% for c in '😀' %}{% set safeC = c|safe %}{{ safeC === safeC }}|{% endfor %}"
  await both(rj, same, {}, 'true|true|')
})

test('relational tests preserve UTF-16 comparison operands', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  const ctx = {
    pua: String.fromCharCode(0xE000),
    replacement: String.fromCharCode(0xFFFD),
  }
  for (const name of ['greaterthan', 'gt', 'lessthan', 'lt', 'ge', 'le']) {
    for (const [left, right] of [
      ['c', 'pua'],
      ['pua', 'c'],
      ['c', 'replacement'],
      ['c', 'c'],
      ['captured', 'pua'],
      ['pua', 'captured'],
    ]) {
      const t = "{% for c in 'a😀' %}{% set captured %}{{ c }}{% endset %}{{ " + left + " is " + name + "(" + right + ") }};{% endfor %}"
      await both(rj, t, ctx, nj.renderString(t, ctx))
    }
  }
})

test('truncate preserves input units when the suffix contains surrogates', async () => {
  const rj = new Environment()
  const nj = new nunjucks.Environment(null)
  const cases = [
    'c|truncate(1,true,c~c)',
    'c|truncate(255,true,c)',
    'c|truncate(0,true,c)',
    "c|truncate(-1,true,c)",
    "c|truncate(1,false,c)",
    "captured|truncate(1,true,c)",
    "(c|safe)|truncate(1,true,c)",
    "('a'~c)|truncate(1,true,c)",
    "('a'~c)|truncate(2,true,c)",
    "(c~'a')|truncate(1,false,c)",
  ]
  for (const expr of cases) {
    const t = "{% for c in '😀' %}{% set captured %}{{ c }}{% endset %}{{ (" + expr + ")|dump }}{% endfor %}"
    const expected = nj.renderString(t, {}).replaceAll('&#92;', String.fromCharCode(92))
    await both(rj, t, {}, expected)
  }
})
