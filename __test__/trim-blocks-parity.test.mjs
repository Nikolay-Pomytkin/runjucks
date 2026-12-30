/**
 * `trimBlocks` parity with Nunjucks 3.2.4, in sync and async modes.
 *
 * Nunjucks skips one newline (`\n` or `\r\n`) right at the end of a `{% … %}` tag. A comment or
 * `{{ … }}` directly after the tag ends that skip, so a newline after the comment/variable stays.
 */
import assert from 'node:assert/strict'
import test from 'node:test'

import nj from 'nunjucks'
import rj from '../api.js'

const CTX = { x: 3, items: ['a', 'b'] }

const cases = [
  '{% if true %}{# c #}\nX{% endif %}',
  '{%- if true %}{# c #}\n  X{% endif %}',
  '{% if true -%}{# c #}\n  X{% endif %}',
  '{% if true %}{# c #}{# d #}\nX{% endif %}',
  '{% if true %}{{ x }}\nY{% endif %}',
  '{% if true %}{{- x }}\nY{% endif %}',
  '{% for i in [1] %}{{ i }}{# c #}\n{% endfor %}\nY',
  '{% block b %}{# c #}\nX{% endblock %}',
  '{% if true %}\n{# c #}\nX{% endif %}',
  '{% if true %}{# c #}\r\nX{% endif %}',
  '{% if true %}\r\nX{% endif %}',
  '{% if true %}\rX{% endif %}',
  '{# c #}{% if true %}\nX{% endif %}',
  '{% for i in items %}\n  {{ i }}\n{% endfor %}\nY',
  '{% if true %}\n{% endif %}\nY',
  '{% set s %}a{% endset %}\nY',
  '{% set s -%}a{% endset %}\nY',
  '{% macro m() %}a{% endmacro %}\nY',
  '{% block b %}a{% endblock %}\nY',
  '{% filter upper %}a{% endfilter %}\nY',
  '{% macro m() %}m{% endmacro %}{% call m() %}a{% endcall %}\nY',
  '{% raw %}a{% endraw %}\nY',
  '{% raw -%}a{% endraw %}\nY',
  '{% switch x %}{% case 3 %}a\n{% endswitch %}\nY',
  'a\r\n{% if true %}\r\nb\r\n{% endif %}\r\nc',
  '  {% if true %}\n  x\n  {% endif %}\n',
]

const optSets = [{ trimBlocks: true }, { trimBlocks: true, lstripBlocks: true }]

// Error message wording differs for malformed templates, so compare success and output.
const same = (p, q) => p.ok === q.ok && (!p.ok || p.v === q.v)
const show = (o) => (o.ok ? JSON.stringify(o.v) : `ERR ${o.e}`)

function outcome(fn) {
  try {
    return { ok: true, v: fn() }
  } catch (e) {
    return { ok: false, e: String(e && e.message ? e.message : e) }
  }
}

test('trimBlocks matches Nunjucks 3.2.4 around comments, variables, and block tags', async () => {
  for (const opts of optSets) {
    for (const tpl of cases) {
      const label = `${JSON.stringify(tpl)} ${JSON.stringify(opts)}`
      const n = outcome(() => new nj.Environment(null, opts).renderString(tpl, { ...CTX }))
      const r = outcome(() => new rj.Environment(null, opts).renderString(tpl, { ...CTX }))
      let a
      try {
        a = { ok: true, v: await new rj.Environment(null, opts).renderStringAsync(tpl, { ...CTX }) }
      } catch (e) {
        a = { ok: false, e: String(e && e.message ? e.message : e) }
      }
      assert.ok(same(r, n), `sync differs from Nunjucks for ${label}: nj=${show(n)} rj=${show(r)}`)
      assert.ok(same(a, r), `async differs from sync for ${label}: rj=${show(r)} async=${show(a)}`)
    }
  }
})

// Randomized templates built from block tags, comments, variables, and line endings.
const pieces = [
  '{% if true %}', '{% endif %}', '{%- if true %}', '{% endif -%}', '{% else %}',
  '{% for i in items %}', '{% endfor %}', '{% for i in items -%}',
  '{% block b %}', '{% endblock %}', '{% macro m() %}', '{% endmacro %}',
  '{% set s %}', '{% endset %}', '{% set s -%}', '{% set q = 1 %}',
  '{% filter upper %}', '{% endfilter %}', '{% raw %}', '{% endraw %}', '{% raw -%}',
  '{# c #}', '{#- c #}', '{# c -#}', '{{ x }}', '{{- x }}', '{{ x -}}',
  '\n', '\r\n', '\r', ' ', '  ', 'X', '\n  ',
]

function mulberry32(a) {
  return function () {
    a |= 0
    a = (a + 0x6d2b79f5) | 0
    let t = Math.imul(a ^ (a >>> 15), 1 | a)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

test('trimBlocks randomized differential check against Nunjucks 3.2.4', async () => {
  let compared = 0
  for (const seed of [1, 2, 3]) {
    const rnd = mulberry32(seed)
    for (let k = 0; k < 1500; k++) {
      const len = 2 + Math.floor(rnd() * 8)
      let tpl = ''
      for (let j = 0; j < len; j++) tpl += pieces[Math.floor(rnd() * pieces.length)]
      const opts = optSets[Math.floor(rnd() * optSets.length)]
      const label = `seed=${seed} case=${k} ${JSON.stringify(tpl)} ${JSON.stringify(opts)}`
      const n = outcome(() => new nj.Environment(null, opts).renderString(tpl, { ...CTX }))
      const r = outcome(() => new rj.Environment(null, opts).renderString(tpl, { ...CTX }))
      let a
      try {
        a = { ok: true, v: await new rj.Environment(null, opts).renderStringAsync(tpl, { ...CTX }) }
      } catch (e) {
        a = { ok: false, e: String(e && e.message ? e.message : e) }
      }
      assert.ok(same(r, n), `sync differs from Nunjucks for ${label}: nj=${show(n)} rj=${show(r)}`)
      assert.ok(same(a, r), `async differs from sync for ${label}: rj=${show(r)} async=${show(a)}`)
      compared++
    }
  }
  assert.equal(compared, 4500)
})
