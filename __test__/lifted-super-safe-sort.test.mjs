import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { Environment } from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

function environments(templates, autoescape) {
  const rj = new Environment()
  rj.setAutoescape(autoescape)
  rj.setTemplateMap(templates)
  const L = nunjucks.Loader.extend({
    getSource(name) {
      const src = templates[name]
      return src === undefined ? null : { src, path: name, noCache: true }
    },
  })
  const nj = new nunjucks.Environment(new L(), { autoescape })
  return { rj, nj }
}

async function compare({ rj, nj }, template, context, details) {
  const run = async (env, mode) => {
    try {
      const value = mode === 'async'
        ? await env.renderStringAsync(template, context)
        : env.renderString(template, context)
      return { value }
    } catch (error) {
      return { error: String(error.message || error) }
    }
  }
  const expected = await run(nj, 'sync')
  assert.equal(expected.error, undefined, 'Nunjucks: ' + template)
  for (const mode of ['sync', 'async']) {
    assert.deepEqual(
      await run(rj, mode),
      expected,
      JSON.stringify({ mode, template, context, ...details }),
    )
  }
}

const icons = [
  'plain',
  String.fromCharCode(0xE000),
  String.fromCharCode(1, 2),
  String.fromCharCode(1, 3, 0xE000),
  '😀',
  '',
]

test('lifted and direct super calls preserve encoded output', async () => {
  const parents = [
    '{{ icon }}',
    '<{{ icon }}>',
    '{{ icon }}😀',
    '{% for c in icon %}{{ c }}{% endfor %}',
  ]
  const children = [
    '{{ super() }}',
    '{{ super()|length }}',
    '{{ super()|safe }}',
    '{{ super()|upper }}',
    '{{ super()|dump }}',
    '{{ super()|list|length }}',
    '{% set x = super() %}{{ x }}|{{ x|length }}',
    '{% if icon %}{{ super()|safe }}{% endif %}',
    '{% for i in [1, 2] %}{{ super()|length }}:{{ super() }}{% endfor %}',
  ]
  for (const autoescape of [false, true]) {
    for (const parent of parents) {
      const envs = environments({
        base: '{% block b %}' + parent + '{% endblock %}',
        middle: "{% extends 'base' %}{% block b %}{{ super()|length }}-{{ super() }}{% endblock %}",
      }, autoescape)
      for (const icon of icons) {
        for (const body of children) {
          if (autoescape && body === '{{ super()|dump }}' && icon.includes(String.fromCharCode(1))) continue
          await compare(
            envs,
            "{% extends 'base' %}{% block b %}" + body + '{% endblock %}',
            { icon },
            { autoescape, parent },
          )
        }
        await compare(
          envs,
          "{% extends 'middle' %}{% block b %}{{ super()|safe }}{% endblock %}",
          { icon },
          { autoescape, parent },
        )
      }
    }
  }
})

test('sorting does not case-fold SafeString keys', async () => {
  const templates = []
  for (const [reverse, sensitive] of [[false, false], [true, false], [false, true], [true, true]]) {
    const args = reverse + ', ' + sensitive
    const macros = '{% macro a() %}Z{{ icon }}{% endmacro %}{% macro b() %}a{{ icon }}{% endmacro %}'
    templates.push(macros + "{{ [a(), b()]|sort(" + args + ")|join(',') }}")
    templates.push(macros + "{% for item in [{k:a()}, {k:b()}]|sort(" + args + ", 'k') %}{{ item.k }};{% endfor %}")
    for (const f of ['safe', 'escape']) {
      templates.push("{{ [('Z' + icon)|" + f + ", ('a' + icon)|" + f + "]|sort(" + args + ")|join(',') }}")
    }
    templates.push("{{ ['Z' + icon, 'a' + icon]|sort(" + args + ")|join(',') }}")
    templates.push("{% set a %}Z{{ icon }}{% endset %}{% set b %}a{{ icon }}{% endset %}{{ [a, b]|sort(" + args + ")|join(',') }}")
    templates.push("{{ [('Z' + icon)|safe, 'B' + icon, ('a' + icon)|safe, 'c']|sort(" + args + ")|join(',') }}")
  }
templates.push("{% for pair in {x: ('Z' + icon)|safe, y: ('a' + icon)|safe}|dictsort(false, 'value') %}{{ pair[0] }};{% endfor %}")

  for (const autoescape of [false, true]) {
    const envs = environments({}, autoescape)
    for (const icon of icons) {
      for (const template of templates) {
        await compare(envs, template, { icon }, { autoescape })
      }
    }
  }
})
