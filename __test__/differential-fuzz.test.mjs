/**
 * Differential fuzzing against Nunjucks 3.2.4 plus parser/lexer stress checks.
 *
 * 1. Curated lexer/parser edge cases (stray comment ends, whitespace control, delimiters,
 *    multi-byte text) must render exactly like Nunjucks, in sync and async modes.
 * 2. A seeded generator produces pseudo-random templates. Runjucks must never crash, and its
 *    sync and async renderers must agree with each other. Templates built only from constructs
 *    where runjucks already matches Nunjucks are also compared against Nunjucks.
 * 3. Deeply nested templates must not overflow the stack (run in child processes).
 */
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

import nj from 'nunjucks'
import rj from '../api.js'

const apiPath = fileURLToPath(new URL('../api.js', import.meta.url))

function mulberry32(a) {
  return function () {
    a |= 0
    a = (a + 0x6d2b79f5) | 0
    let t = Math.imul(a ^ (a >>> 15), 1 | a)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

function outcome(fn) {
  try {
    return { ok: true, v: fn() }
  } catch (e) {
    return { ok: false, e: String(e && e.message ? e.message : e) }
  }
}

async function outcomeAsync(fn) {
  try {
    return { ok: true, v: await fn() }
  } catch (e) {
    return { ok: false, e: String(e && e.message ? e.message : e) }
  }
}

const same = (p, q) => p.ok === q.ok && (!p.ok || p.v === q.v)
const show = (o) => (o.ok ? JSON.stringify(o.v) : `ERR ${o.e.replace(/\s+/g, ' ').slice(0, 120)}`)

const CTX = { x: 3, y: 'abc', foo: [1, 2, 3], bar: { a: 1 }, i: 1 }

function njRender(tpl, opts, ctx = CTX) {
  return outcome(() => new nj.Environment(null, { autoescape: true, ...opts }).renderString(tpl, structuredClone(ctx)))
}
function rjRender(tpl, opts, ctx = CTX) {
  return outcome(() => new rj.Environment(null, { autoescape: true, ...opts }).renderString(tpl, structuredClone(ctx)))
}
function rjRenderAsync(tpl, opts, ctx = CTX) {
  return outcomeAsync(() => new rj.Environment(null, { autoescape: true, ...opts }).renderStringAsync(tpl, structuredClone(ctx)))
}

const curated = [
  // Stray comment end delimiters are errors; inside comments, raw bodies, and code they are not.
  ['a #} b', {}],
  ['x #}', {}],
  ['#}', {}],
  ['{# c #}#}', {}],
  ['{{ x }}#}', {}],
  ['{#- c -#}  #}', {}],
  ['{% raw %}a #} b{% endraw %}', {}],
  ['{% verbatim %}#}{% endverbatim %}', {}],
  ['{{ "#}" }}', {}],
  ['{% if "#}" %}y{% endif %}', {}],
  ['{# a #}{# b #}', {}],
  // Whitespace control: JavaScript whitespace (U+FEFF) and each tag's own close marker.
  ['{{ "a" -}}\ufeff  b', {}],
  ['x-}}\ufeff y', {}],
  ['a{{- "" -}}{# c #}  b', {}],
  ['a{{- "" }}{# c -#}  b', {}],
  ['a-{# c #}  b', {}],
  ['{% if true -%}\n  x{% endif %}', {}],
  ['  {% if true %}x{% endif %}', { lstripBlocks: true }],
  ['{% if true %}\n  x{% endif %}\n', { trimBlocks: true }],
  ['{% if true -%}\n  x{% endif %}', { trimBlocks: true, lstripBlocks: true }],
  ['{% set cap -%}\n  body{% endset %}{{ cap }}', {}],
  // A tag/variable is only closed by its own end delimiter.
  ['{% if x }}y{% endif %}', {}],
  ['{{ x %}', {}],
  ['{% for i in [1] }}{{ i }}{% endfor %}', {}],
  ['{% set a = 1 }}{{ a }}', {}],
  ['[[ if x }}y[[ endif ]]', { tags: { blockStart: '[[', blockEnd: ']]' } }],
  ['{{ x ]]', { tags: { blockStart: '[[', blockEnd: ']]' } }],
  // Multi-byte characters in and around tags.
  ['\ufeff{{ x }}\ufeff', {}],
  ['{% if x %}é{% endif %}日本', {}],
  ['{{ "😀" }}{# 😀 #}', {}],
  // Raw blocks and comments.
  ['{% raw %}{{ x }}{% if %}{% endraw %}', {}],
  ['{% raw %}{% raw %}x{% endraw %}{% endraw %}', {}],
  ['{# {{ x }} {% if %} #}y', {}],
  ['{# unclosed', {}],
  ['{{ x ', {}],
  ['{% if x %}', {}],
]

test('curated lexer/parser edge cases match Nunjucks (sync and async)', async () => {
  for (const [tpl, opts] of curated) {
    const n = njRender(tpl, opts)
    const r = rjRender(tpl, opts)
    const a = await rjRenderAsync(tpl, opts)
    const label = `${JSON.stringify(tpl)} ${JSON.stringify(opts)}`
    assert.ok(same(n, r), `sync differs from Nunjucks for ${label}: nj=${show(n)} rj=${show(r)}`)
    assert.ok(same(r, a), `async differs from sync for ${label}: rj=${show(r)} async=${show(a)}`)
  }
})

// Generator restricted to constructs that runjucks renders like Nunjucks today. Expression
// grammar differences (e.g. `$` identifiers, hex/octal literals, lone surrogates) are covered by
// the expression grammar work and deliberately excluded here.
// Simple expressions only: richer expression grammar (slices, `not` precedence, unary minus,
// list literals, unusual literals) still differs from Nunjucks and is covered elsewhere.
const simpleExprs = [
  'x', 'y', 'foo', 'bar', 'i', 'foo[0]', 'bar.a', 'x + 1', 'y ~ "!"', 'x > 1', 'foo | length',
  'y | upper', 'foo | join(",")', 'x | default(0)', 'loop.index', 'range(3) | first', 'true', '"lit"',
  '(x)', 'foo[1]', 'bar["a"]', 'x * 2', 'not x', 'y == "abc"',
]

function makeGen(seed) {
  const f = mulberry32(seed)
  const pick = (a) => a[Math.floor(f() * a.length)]
  const chance = (p) => f() < p
  const expr = () => pick(simpleExprs)
  const texts = ['a', ' ', '\n', '\n  ', 'hello ', '\t', '\r\n', 'é', '😀', '\ufeff', '%', '  \n', '#', '}']
  const comments = ['{# c #}', '{#- c #}', '{# c -#}', '{#- c -#}', '{# #}', '{#\nmulti\n#}']
  function stmt() {
    switch (Math.floor(f() * 15)) {
      case 0: return `if ${expr()}`
      case 1: return `elif ${expr()}`
      case 2: return 'else'
      case 3: return 'endif'
      case 4: return `if ${expr()}`
      case 5: return 'endif'
      case 6: return `set ${pick(['q', 'a, b'])} = ${expr()}`
      case 7: return 'set cap'
      case 8: return 'endset'
      case 9: return `macro m(${pick(['', 'a', 'a, b=1'])})`
      case 10: return 'endmacro'
      case 11: return `block ${pick(['b', 'c'])}`
      case 12: return 'endblock'
      case 13: return pick(['raw', 'endraw', 'filter upper', 'endfilter'])
      default: return `call m(${expr()})`
    }
  }
  function template(depth) {
    const n = 1 + Math.floor(f() * 6)
    let out = ''
    for (let k = 0; k < n; k++) {
      const r = f()
      if (r < 0.32) out += pick(texts)
      else if (r < 0.6) out += `${pick(['{{', '{{-', '{{ '])}${expr()}${pick(['}}', '-}}', ' }}'])}`
      else if (r < 0.72) out += pick(comments)
      else if (r < 0.76) out += '#}'
      else out += `${pick(['{%', '{%-', '{% ', '{%\n'])}${stmt()}${pick(['%}', '-%}', ' %}'])}`
    }
    if (depth > 0 && chance(0.25)) {
      const inner = template(depth - 1)
      const r = f()
      if (r < 0.4) out = `{% if ${expr()} %}${inner}{% endif %}`
      else if (r < 0.7) out = `{% if ${expr()} %}${inner}{% else %}{% endif %}`
      else out = `{% raw %}${inner}{% endraw %}`
    }
    return out
  }
  return { template, pick }
}

// `trimBlocks` is left out of the random comparison: newline handling after comments and loop
// end tags still differs from Nunjucks on main. The curated cases above cover it directly.
const optSets = [{}, { lstripBlocks: true }, { autoescape: false }]

test('seeded differential fuzz: runjucks matches Nunjucks, sync matches async', async () => {
  const perSeed = 400
  let compared = 0
  let renderedOk = 0
  for (const seed of [1, 2, 3, 4, 5]) {
    const g = makeGen(seed)
    for (let k = 0; k < perSeed; k++) {
      const tpl = g.template(2)
      const opts = g.pick(optSets)
      const n = njRender(tpl, opts)
      const r = rjRender(tpl, opts)
      const a = await rjRenderAsync(tpl, opts)
      const label = `seed=${seed} case=${k} ${JSON.stringify(tpl)} ${JSON.stringify(opts)}`
      assert.ok(same(r, a), `async differs from sync for ${label}: rj=${show(r)} async=${show(a)}`)
      assert.ok(same(n, r), `sync differs from Nunjucks for ${label}: nj=${show(n)} rj=${show(r)}`)
      compared++
      if (r.ok) renderedOk++
    }
  }
  assert.equal(compared, perSeed * 5)
  assert.ok(renderedOk > compared / 10, `only ${renderedOk} of ${compared} generated templates rendered`)
})

// Broader generator: includes malformed and unusual constructs. Only crash-freedom and
// sync/async agreement are asserted, since some expression forms still differ from Nunjucks.
const wildPieces = [
  '{{ $x }}', '{{ 0x1f }}', '{{ 0o17 }}', '{{ 1_000 }}', '{{ 1e }}', '{{ --1 }}', '{{ é }}', '{{ 1e+3 }}',
  '{{ "\\n" }}', '{{ r/a/gi }}', '{{ "\ud83d" }}', '#}', '{#', '{{', '{%', '%}', '}}', '{% endcall %}',
  '{% unknown x %}', '{% if %}', '{{ [ }}', '{{ ( }}', '{{ a[ }}', '{% set %}', '{% macro %}',
  '{{ caller() }}', '{{ super() }}', '{% extends "x" %}', '{% include "x" %}', '\ufeff', '\u00a0',
]

test('seeded wild fuzz: no crashes and sync matches async', async () => {
  for (const seed of [11, 12, 13]) {
    const g = makeGen(seed)
    const f = mulberry32(seed * 7)
    for (let k = 0; k < 300; k++) {
      let tpl = g.template(2)
      if (f() < 0.6) {
        const piece = wildPieces[Math.floor(f() * wildPieces.length)]
        const at = Math.floor(f() * (tpl.length + 1))
        tpl = tpl.slice(0, at) + piece + tpl.slice(at)
      }
      const opts = g.pick(optSets)
      const r = rjRender(tpl, opts)
      const a = await rjRenderAsync(tpl, opts)
      assert.ok(same(r, a), `async differs from sync for seed=${seed} case=${k} ${JSON.stringify(tpl)}: rj=${show(r)} async=${show(a)}`)
    }
  }
})

const deepGens = {
  parens: (n) => `{{ ${'('.repeat(n)}1${')'.repeat(n)} }}`,
  lists: (n) => `{{ ${'['.repeat(n)}1${']'.repeat(n)} }}`,
  dicts: (n) => '{{ ' + '{a: '.repeat(n) + '1' + '}'.repeat(n) + ' }}',
  not: (n) => `{{ ${'not '.repeat(n)}true }}`,
  neg: (n) => `{{ ${'-'.repeat(n)}1 }}`,
  ifs: (n) => `${'{% if true %}'.repeat(n)}x${'{% endif %}'.repeat(n)}`,
  fors: (n) => `${'{% for i in [1] %}'.repeat(n)}x${'{% endfor %}'.repeat(n)}`,
  filters: (n) => `{{ 1 ${'| int '.repeat(n)} }}`,
  postfix: (n) => `{{ foo${'[0]'.repeat(n)} }}`,
  adds: (n) => `{{ ${'1 + '.repeat(n)}1 }}`,
  concats: (n) => `{{ ${"'a' ~ ".repeat(n)}1 }}`,
  blocks: (n) => `${'{% block b %}'.repeat(n)}x${'{% endblock %}'.repeat(n)}`,
  unclosed: (n) => `{{ ${'('.repeat(n)}`,
  dump: (n) => `{{ ${'['.repeat(n)}1${']'.repeat(n)} | dump }}`,
}

const childScript = `
import rj from ${JSON.stringify(apiPath)}
const gens = ${JSON.stringify(Object.fromEntries(Object.entries(deepGens).map(([k, fn]) => [k, fn.toString()])))}
const kind = process.argv[1], n = Number(process.argv[2]), mode = process.argv[3]
const tpl = eval('(' + gens[kind] + ')')(n)
const env = new rj.Environment(null, { autoescape: false })
try {
  const out = mode === 'async' ? await env.renderStringAsync(tpl, { foo: [1] }) : env.renderString(tpl, { foo: [1] })
  console.log('ok', JSON.stringify(out).slice(0, 30))
} catch (e) {
  console.log('err', String(e && e.message).slice(0, 60))
}
`

test('deeply nested templates do not overflow the stack', () => {
  for (const kind of Object.keys(deepGens)) {
    const n = kind === 'blocks' ? 600 : 5000
    for (const mode of ['sync', 'async']) {
      const p = spawnSync(process.execPath, ['--input-type=module', '-e', childScript, kind, String(n), mode], {
        encoding: 'utf8',
        timeout: 120000,
      })
      assert.equal(p.signal, null, `${kind} ${mode}: child killed by ${p.signal}: ${p.stderr}`)
      assert.equal(p.status, 0, `${kind} ${mode}: child exited ${p.status}: ${p.stderr}`)
      assert.match(p.stdout, /^(ok|err) /, `${kind} ${mode}: unexpected output ${p.stdout}`)
    }
  }
})

test('nested list and dictionary literals respect the depth limit', async () => {
  const env = new rj.Environment(null, { autoescape: false })
  for (const kind of ['lists', 'dicts']) {
    for (const n of [128, 129, 3000]) {
      // Separate closing braces so Nunjucks does not treat them as the end of the tag.
      const literal = kind === 'dicts' ? '{a: '.repeat(n) + '1' + ' }'.repeat(n) : deepGens[kind](n).slice(3, -3)
      const tpl = '{% set v = ' + literal + ' %}{{ v | length }}'
      for (const mode of ['sync', 'async']) {
        const render = async () => mode === 'async' ? env.renderStringAsync(tpl, {}) : env.renderString(tpl, {})
        if (n <= 128) assert.equal(await render(), '1', kind + ' ' + n + ' ' + mode)
        else await assert.rejects(render, /nesting exceeds the maximum depth/, kind + ' ' + n + ' ' + mode)
      }
    }
  }
})
