import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { Environment } from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

function snapshot(v) {
  if (typeof v === 'string') {
    return { string: Array.from({ length: v.length }, (_, i) => v.charCodeAt(i)) }
  }
  if (Array.isArray(v)) return v.map(snapshot)
  if (v && typeof v === 'object') {
    return Object.fromEntries(Object.entries(v).map(([k, item]) => [k, snapshot(item)]))
  }
  return v
}

test('custom callbacks preserve surrogate units in arguments and return values', async () => {
  for (const autoescape of [false, true]) {
    const rj = new Environment()
    rj.setAutoescape(autoescape)
    const nj = new nunjucks.Environment(null, { autoescape })
    let seen = []
    const record = (v) => seen.push(snapshot(v))
    const callbacks = {
      identity: (v) => { record(v); return v },
      second: (v, arg) => { record([v, arg]); return arg },
      nested: (v) => { record(v); return [[v], { item: v }] },
      nestedList: (v) => { record(v); return [v] },
      splitFirst: (v) => v[0],
      splitSecond: (v) => v[1],
    }
    for (const [name, cb] of Object.entries(callbacks)) {
      rj.addFilter(name, cb)
      nj.addFilter(name, cb)
    }
    const observe = (v) => { record(v); return '' }
    rj.addFilter('observe', observe)
    nj.addFilter('observe', observe)
    rj.addAsyncFilter('asyncIdentity', callbacks.identity)
    nj.addFilter('asyncIdentity', callbacks.identity)
    const global = (...args) => { record(args); return Array.isArray(args[0]) ? args[0][0] : args[0] }
    rj.addGlobal('echoGlobal', global)
    nj.addGlobal('echoGlobal', global)
    rj.addAsyncGlobal('echoAsyncGlobal', global)
    nj.addGlobal('echoAsyncGlobal', global)
    const check = (...args) => {
      record(args.filter((arg) => arg !== undefined))
      return typeof args[0] === 'string' && args[0].charCodeAt(0) >= 0xD800
    }
    rj.addTest('surrogateUnit', check)
    nj.addTest('surrogateUnit', check)

    const expressions = [
      '[c]|identity|join',
      'c|identity',
      "''|second(c)",
      '[[c, {a: c}]]|identity',
      '{a: c}|identity',
      'c|nestedList|identity|join',
      'c|nested',
      'c|nested|join',
      "echoGlobal(c)",
      'echoAsyncGlobal([c])',
      'c is surrogateUnit(c)',
      '[c]|select("surrogateUnit")|join',
      'c|asyncIdentity',
    ]
    const bodies = expressions.map((e) => '{{ (' + e + ')|observe }}')
    bodies.push(
      '{{ [c]|identity|join }}',
      '{% set x %}{{ c }}a{% endset %}{{ x|identity|observe }}',
      '{% filter identity %}{{ c }}{% endfilter %}',
      '{% filter asyncIdentity %}{{ c }}{% endfilter %}',
    )
    const templates = bodies.map((b) => "{% for c in 'a😀' %}" + b + "{% endfor %}")
    templates.push('{% filter asyncIdentity %}{% for c in "😀" %}{{ c }}{% endfor %}{% endfilter %}')
    templates.push("{% for c in '😀x' %}{{ ''|second(x=c)|observe }}{% endfor %}")
    templates.push('{% filter identity %}x{% for c in "😀x" %}{{ c }}{% if loop.last %}{% endif %}{% endfor %}{% endfilter %}')
    templates.push('{{ "😀"|splitFirst }}{{ "😀"|splitSecond }}')

    for (const t of templates) {
      seen = []
      const expected = nj.renderString(t, {})
      const expectedSeen = seen
      for (const mode of ['sync', 'async']) {
        if (mode === 'sync' && (t.includes('asyncIdentity') || t.includes('echoAsyncGlobal'))) continue
        seen = []
        const actual = mode === 'sync' ? rj.renderString(t, {}) : await rj.renderStringAsync(t, {})
        assert.equal(actual, expected, mode + ': ' + t)
        assert.deepEqual(seen, expectedSeen, mode + ' callback values: ' + t)
      }
    }
  }
})
