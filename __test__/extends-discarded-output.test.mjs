import assert from 'node:assert/strict'
import test from 'node:test'

import { Environment } from '../index.js'
import { makeNunjucksEnv, makeRunjucksEnv } from '../perf/harness-env.mjs'

async function check(leaf, middle, expectedCalls) {
  const fixture = {
    env: {
      templateMap: {
        middle,
        root: "root:{{ track('root') }}:{% block b %}root block {{ track('root-block') }}{% endblock %}",
      },
    },
  }
  const results = {}
  for (const mode of ['nunjucks', 'sync', 'async']) {
    const env = mode === 'nunjucks' ? makeNunjucksEnv(fixture) : makeRunjucksEnv(fixture)
    const calls = []
    env.addGlobal('track', (name) => {
      calls.push(name ?? 'track')
      return name === 'root' || name === 'root-block' ? name : 'discarded-' + (name ?? 'track')
    })
    const output = mode === 'async'
      ? await env.renderStringAsync(leaf, {})
      : env.renderString(leaf, {})
    results[mode] = { output, calls }
  }
  assert.deepEqual(results.nunjucks.calls, expectedCalls)
  assert.deepEqual(results.sync, results.nunjucks)
  assert.deepEqual(results.async, results.nunjucks)
  assert.equal(results.sync.output.includes('discarded-'), false)
  return results.sync
}

test('3-level extends evaluates intermediate output once and discards its text', async () => {
  const result = await check(
    "{% extends 'middle' %}{% block b %}leaf{% endblock %}",
    "{% extends 'root' %}{{ track() }}{% block b %}{{ track('middle-block') }}{% endblock %}",
    ['track', 'root'],
  )
  assert.equal(result.output, 'root:root:leaf')
})

test('3-level extends evaluates leaf and intermediate output in inheritance order', async () => {
  const result = await check(
    "{{ track('leaf-before') }}{% extends 'middle' %}{{ track('leaf-after') }}{% if true %}{{ track('leaf-conditional') }}{% endif %}",
    "{{ track('middle-before') }}{% extends 'root' %}{{ track('middle-after') }}{% for i in [1] %}{{ track('middle-loop') }}{% endfor %}",
    ['leaf-before', 'leaf-after', 'leaf-conditional', 'middle-before', 'middle-after', 'middle-loop', 'root', 'root-block'],
  )
  assert.equal(result.output, 'root:root:root block root-block')
})

test('relative includes in overridden blocks resolve from the defining template', async () => {
  const env = new Environment()
  env.setTemplateMap({
    'sub/page.njk': "{% extends 'layouts/base.njk' %}{% block b %}{% include './part.njk' %}{% endblock %}",
    'sub/multi.njk': "{% extends 'middle/m.njk' %}{% block b %}{% include './part.njk' %}{% endblock %}",
    'middle/m.njk': "{% extends 'layouts/base.njk' %}{% block c %}{% include './part.njk' %}{% endblock %}",
    'layouts/base.njk': '{% block b %}{% endblock %}{% block c %}{% endblock %}',
    'outer.njk': "{% include 'sub/page.njk' %}",
    'sub/part.njk': 'sub',
    'middle/part.njk': 'middle',
    'part.njk': 'root',
  })
  for (const [name, expected] of [
    ['sub/page.njk', 'sub'],
    ['sub/multi.njk', 'submiddle'],
    ['outer.njk', 'sub'],
  ]) {
    assert.equal(env.renderTemplate(name, {}), expected, name + ' sync')
    assert.equal(await env.renderTemplateAsync(name, {}), expected, name + ' async')
  }
})
