
import assert from 'node:assert/strict'
import test from 'node:test'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')
const rj = require('../api.js')

const NjSafe = nunjucks.runtime.SafeString
const RjSafe = rj.runtime.SafeString

function njEnv(autoescape = true) {
  return new nunjucks.Environment(null, { autoescape })
}
function rjEnv(autoescape = true) {
  const e = new rj.Environment()
  e.setAutoescape(autoescape)
  return e
}

function capture(fn) {
  try {
    return { ok: true, value: fn() }
  } catch (e) {
    return { ok: false, error: String(e && e.message) }
  }
}

for (const autoescape of [true, false]) {
  for (const [label, Safe] of [
    ['nunjucks.runtime.SafeString', NjSafe],
    ['runjucks.runtime.SafeString', RjSafe],
    ['runjucks.runtime.markSafe', function (v) { return rj.runtime.markSafe(v) }],
  ]) {
    test(`context SafeString (${label}) matches nunjucks, autoescape=${autoescape}`, async () => {
      const ctx = () => ({
        x: new Safe('<b>hi</b>'),
        nested: { y: new Safe(' <i>n</i> ') },
        arr: [new Safe('<u>a</u>'), '<u>b</u>'],
        plain: { val: '<b>plain</b>' },
      })
      const njCtx = () => ({
        x: new NjSafe('<b>hi</b>'),
        nested: { y: new NjSafe(' <i>n</i> ') },
        arr: [new NjSafe('<u>a</u>'), '<u>b</u>'],
        plain: { val: '<b>plain</b>' },
      })
      const templates = [
        '{{ x }}',
        '{{ nested.y }}',
        '{{ nested.y | trim }}|{{ (nested.y | trim) is escaped }}',
        '{{ x | capitalize }}|{{ x | upper }}',
        '{{ arr[0] }}|{{ arr[1] }}|{{ arr }}',
        '{% for i in arr %}{{ i }};{% endfor %}',
        '{{ x is escaped }}|{{ x is string }}|{{ x is iterable }}|{{ x is mapping }}',
        '{{ x == "<b>hi</b>" }}|{{ x === "<b>hi</b>" }}',
        '{{ x | length }}|{{ x.length }}|{{ x.val }}|{{ x["val"] }}',
        '{% set y = x %}{{ y }}|{{ y.val }}',
        '{{ x ~ "z" }}|{{ "z" ~ x }}',
        '{{ x | dump }}',
        '{{ plain }}|{{ plain.val }}',
        '{{ x | escape }}|{{ x | safe }}',
      ]
      const e = rjEnv(autoescape)
      const n = njEnv(autoescape)
      e.setTemplateMap({ 'safe.njk': '{{ x }}|{{ nested.y }}|{{ arr[0] }}' })
      n.addGlobal('noop', () => '')
      for (const tpl of templates) {
        assert.equal(e.renderString(tpl, ctx()), n.renderString(tpl, njCtx()), `sync ${tpl}`)
        assert.equal(
          await e.renderStringAsync(tpl, ctx()),
          n.renderString(tpl, njCtx()),
          `async ${tpl}`,
        )
      }
      assert.equal(e.renderTemplate('safe.njk', ctx()), n.renderString('{{ x }}|{{ nested.y }}|{{ arr[0] }}', njCtx()))
      assert.equal(
        await e.renderTemplateAsync('safe.njk', ctx()),
        n.renderString('{{ x }}|{{ nested.y }}|{{ arr[0] }}', njCtx()),
      )
      assert.equal(rj.compile('{{ x }}', e).render(ctx()), n.renderString('{{ x }}', njCtx()))
    })
  }
}

test('runtime export mirrors nunjucks.runtime SafeString / markSafe basics', () => {
  assert.equal(typeof rj.runtime.SafeString, 'function')
  assert.equal(typeof rj.runtime.markSafe, 'function')
  const s = new RjSafe('<b>')
  assert.equal(s.val, '<b>')
  assert.equal(s.length, 3)
  assert.equal(String(s), '<b>')
  assert.equal(s.valueOf(), '<b>')
  assert.equal(rj.runtime.markSafe(5), 5)
  assert.ok(rj.runtime.markSafe('x') instanceof RjSafe)
  const wrapped = rj.runtime.markSafe(() => '<i>')
  assert.ok(wrapped() instanceof RjSafe)
})

const edgeCases = [
  ['undefined top-level', '{{ a is defined }}|{{ a is undefined }}|{{ a | default("D") }}|{{ a | default("D", true) }}|[{{ a }}]', { a: undefined }],
  ['undefined nested', '{{ n.b is defined }}|{{ n.b is undefined }}|{{ n.b | default("D") }}|[{{ n.b }}]', { n: { b: undefined } }],
  ['undefined in array', '{{ x[0] is defined }}|{{ x[0] | default("D") }}|[{{ x[0] }}]|{{ x | length }}|{{ x | dump }}', { x: [undefined, 1] }],
  ['NaN', '{{ x }}|{{ x | float(7) }}|{{ x | int }}|{{ x == x }}|{{ x is number }}|{{ x + 1 }}|{{ x | abs }}|{{ x | round }}|{{ x < 1 }}|{{ x | dump }}', { x: NaN }],
  ['Infinity', '{{ x }}|{{ x | float(7) }}|{{ x > 1 }}|{{ x | abs }}|{{ -x }}|{{ x | dump }}', { x: Infinity }],
  ['-Infinity', '{{ x }}|{{ x | float(7) }}|{{ x < 1 }}|{{ x | abs }}', { x: -Infinity }],
  ['nested NaN', '{{ o.n }}|{{ a[1] }}|{{ o | dump }}', { o: { n: NaN }, a: [1, Infinity] }],
  ['Date', '{{ x }}|{{ x | dump }}|{% for k in x %}{{ k }},{% endfor %}|{{ x is mapping }}|{{ x | string }}|{{ [x] | dump }}', { x: new Date(0) }],
  ['Invalid Date', '{{ x }}|{{ x | dump }}', { x: new Date(NaN) }],
  ['RegExp', '{{ x }}|{{ x | dump }}|{{ x is mapping }}|{{ x.test("abbc") }}', { x: /ab+c/i }],
  ['toJSON method', '{{ x }}|{{ x.a }}', { x: { a: 1, toJSON() { return { a: 2 } } } }],
  ['Number object', '{{ x }}|{{ x + 1 }}', { x: new Number(5) }],
  ['Boolean object', '{{ x }}|{{ x is defined }}', { x: new Boolean(false) }],
  ['BigInt', '{{ x }}', { x: 10n }],
  ['null prototype', '{{ x.a }}', { x: Object.assign(Object.create(null), { a: 1 }) }],
  ['getter', '{{ x.a }}', { x: { get a() { return '<i>' } } }],
  ['undefined context', '[{{ x }}]', undefined],
  ['null context', '[{{ x }}]', null],
]

for (const autoescape of [true, false]) {
  test(`JS context edge cases match nunjucks 3.2.4, autoescape=${autoescape}`, async () => {
    const e = rjEnv(autoescape)
    const n = njEnv(autoescape)
    for (const [name, tpl, ctx] of edgeCases) {
      const expected = capture(() => n.renderString(tpl, ctx))
      const actual = capture(() => e.renderString(tpl, ctx))
      assert.deepEqual(actual, expected, `${name}: ${tpl}`)
      const actualAsync = await e.renderStringAsync(tpl, ctx).then(
        (value) => ({ ok: true, value }),
        (err) => ({ ok: false, error: String(err && err.message) }),
      )
      assert.deepEqual(actualAsync, expected, `async ${name}: ${tpl}`)
    }
  })
}

test('top-level render(name, ctx) accepts SafeString and NaN contexts', () => {
  rj.reset()
  const env = rj.configure(null, { autoescape: true })
  env.setTemplateMap({ 'top.njk': '{{ x }}|{{ y }}' })
  const n = njEnv(true)
  const ctx = { x: new RjSafe('<b>'), y: NaN }
  assert.equal(rj.render('top.njk', ctx), n.renderString('{{ x }}|{{ y }}', { x: new NjSafe('<b>'), y: NaN }))
  rj.reset()
})

test('circular and very deep contexts fail with an error instead of crashing', () => {
  const e = rjEnv()
  const c = {}
  c.self = c
  // Static templates return their text without inspecting the context, as in Nunjucks.
  assert.equal(e.renderString('x', { c }), 'x')
  assert.throws(() => e.renderString('{{ c }}', { c }), /circular/)
  let deep = {}
  let cur = deep
  for (let i = 0; i < 2000; i++) {
    cur.n = {}
    cur = cur.n
  }
  assert.throws(() => e.renderString('{{ deep }}', { deep }), /nested too deeply/)
  const shared = { a: 1 }
  assert.equal(e.renderString('{{ x.a }}{{ y.a }}', { x: shared, y: shared }), '11')
})

test('Map / Set in context keep the documented JSON-shaped behavior', () => {
  const e = rjEnv()
  assert.equal(e.renderString('[{{ x }}]|{{ x | dump }}', { x: new Map([['a', 1]]) }), '[[object Object]]|{}')
  assert.equal(e.renderString('[{{ x }}]|{{ x | dump }}', { x: new Set([1, 2]) }), '[[object Object]]|{}')
})

test('symbols in context render as String(sym) instead of failing conversion', async () => {
  // Nunjucks prints `Symbol(s)` with autoescape on, but throws
  // "Cannot convert a Symbol value to a string" with autoescape off; runjucks prints it in both modes.
  for (const autoescape of [true, false]) {
    const e = rjEnv(autoescape)
    assert.equal(e.renderString('[{{ x }}]|{{ x is defined }}|{{ x.s }}', { x: Symbol('s') }), '[Symbol(s)]|true|')
    assert.equal(await e.renderStringAsync('[{{ x.s }}]|[{{ y }}]', { x: { s: Symbol('nested') }, y: Symbol() }), '[Symbol(nested)]|[Symbol()]')
  }
  assert.equal(njEnv(true).renderString('[{{ x }}]', { x: Symbol('s') }), '[Symbol(s)]')
})

test('boxed primitives in context stay truthy objects but coerce to their primitive', async () => {
  const cases = [
    ['{% if x %}Y{% else %}N{% endif %}', () => new Boolean(false)],
    ['{% if x %}Y{% else %}N{% endif %}', () => new Number(0)],
    ['{% if x %}Y{% else %}N{% endif %}', () => new String('')],
    ['{{ not x }}|{{ x and "a" }}|{{ x | default("d", true) }}', () => new Boolean(false)],
    ['{{ not x }}|{{ x or "o" }}|{{ x | default("d", true) }}', () => new Number(0)],
    ['{{ x }}|{{ x + 1 }}|{{ x - 0 }}|{{ x > -1 }}|{{ x == false }}|{{ x === false }}|{{ x | dump }}', () => new Boolean(false)],
    ['{{ x }}|{{ x + 1 }}|{{ x - 0 }}|{{ x | dump }}|{{ x is number }}|{{ x is mapping }}', () => new Number(0)],
    ['{{ x }}|{{ x | upper }}|{{ x | length }}|{{ x | reverse }}|{{ x | list }}|{{ x | dump }}|{{ x is string }}', () => new String('ab')],
    ['{{ x | length }}', () => new Boolean(false)],
    ['[{{ y.b }}]', () => null],
  ]
  for (const autoescape of [true, false]) {
    const e = rjEnv(autoescape)
    const n = njEnv(autoescape)
    for (const [tpl, mk] of cases) {
      const ctx = mk() === null ? { y: { b: new Boolean(false) } } : { x: mk() }
      const expected = capture(() => n.renderString(tpl, ctx))
      assert.deepEqual(capture(() => e.renderString(tpl, ctx)), expected, `${tpl} autoescape=${autoescape}`)
      const actualAsync = await e.renderStringAsync(tpl, ctx).then(
        (value) => ({ ok: true, value }),
        (err) => ({ ok: false, error: String(err && err.message) }),
      )
      assert.deepEqual(actualAsync, expected, `async ${tpl} autoescape=${autoescape}`)
    }
    const nested = { y: { b: new Boolean(false) } }
    assert.equal(e.renderString('{% if y.b %}Y{% else %}N{% endif %}', nested), 'Y')
  }
})

test('SafeString is exported through runtime only, matching the type declarations', () => {
  assert.equal(rj.SafeString, undefined)
  assert.equal(typeof rj.runtime.SafeString, 'function')
})

test('SafeString val getter is read once, so a throwing second read cannot abort the process', async () => {
  const mk = () => {
    let reads = 0
    const s = new NjSafe('x')
    Object.defineProperty(s, 'val', {
      get() {
        reads += 1
        if (reads > 1) throw new Error('second read')
        return '<b>'
      },
    })
    return s
  }
  const e = rjEnv(true)
  assert.equal(e.renderString('{{ x }}', { x: mk() }), '<b>')
  assert.equal(await e.renderStringAsync('{{ x }}', { x: mk() }), '<b>')
  assert.equal(e.renderString('{{ x }}', { x: new NjSafe('<i>') }), '<i>')
})

test('for k, v over Date / boxed / RegExp context values does not expose internal markers', async () => {
  const tpls = [
    '{% for k, v in x %}[{{ k }}:{{ v }}]{% else %}empty{% endfor %}',
    '{% set y = x %}{% for k, v in y %}[{{ k }}:{{ v }}]{% else %}empty{% endfor %}',
  ]
  for (const autoescape of [true, false]) {
    const e = rjEnv(autoescape)
    const n = njEnv(autoescape)
    for (const mk of [() => new Date(0), () => new Number(5), () => new Boolean(true), () => /a/]) {
      for (const tpl of tpls) {
        const expected = n.renderString(tpl, { x: mk() })
        assert.equal(expected, 'empty')
        assert.equal(e.renderString(tpl, { x: mk() }), expected, tpl)
        assert.equal(await e.renderStringAsync(tpl, { x: mk() }), expected, `async ${tpl}`)
      }
    }
    assert.equal(
      e.renderString('{% for k, v in x %}[{{ k }}:{{ v }}]{% endfor %}', { x: { a: 1, b: 2 } }),
      '[a:1][b:2]',
    )
  }
})

test('boxed String keeps its character index properties and length', async () => {
  const e = rjEnv(true)
  const n = njEnv(true)
  for (const tpl of ['{{ x["0"] }}|{{ x["1"] }}|{{ x["9"] }}|{{ x["00"] }}', '{{ x.length }}|{{ x["length"] }}', '{{ y.s["2"] }}']) {
    const ctx = { x: new String('abc'), y: { s: new String('abc') } }
    assert.equal(e.renderString(tpl, ctx), n.renderString(tpl, ctx), tpl)
    assert.equal(await e.renderStringAsync(tpl, ctx), n.renderString(tpl, ctx), `async ${tpl}`)
  }
})

test('boxed String iterates its characters like Nunjucks', async () => {
  for (const autoescape of [true, false]) {
    const e = rjEnv(autoescape)
    const n = njEnv(autoescape)
    for (const tpl of [
      '{% for a in x %}[{{ a }}]{% else %}empty{% endfor %}',
      '{% for a, b in x %}[{{ a }}:{{ b }}]{% else %}empty{% endfor %}',
      '{% set y = x %}{% for a, b in y %}[{{ a }}:{{ b }}]{% else %}empty{% endfor %}',
    ]) {
      const ctx = { x: new String('abc') }
      assert.equal(e.renderString(tpl, ctx), n.renderString(tpl, ctx), tpl)
      assert.equal(await e.renderStringAsync(tpl, ctx), n.renderString(tpl, ctx), `async ${tpl}`)
    }
  }
})

test('user-defined properties on Date / RegExp / boxed primitives / SafeString stay readable', async () => {
  const e = rjEnv(true)
  const n = njEnv(true)
  const makers = [
    () => Object.assign(new Date(0), { label: 'when' }),
    () => Object.assign(/a/, { label: 'rx' }),
    () => Object.assign(new Number(5), { label: 'price' }),
    () => Object.assign(new Boolean(false), { label: 'b' }),
    () => Object.assign(new String('abc'), { label: 's' }),
    () => Object.assign(new NjSafe('<b>'), { label: 'sf' }),
  ]
  for (const mk of makers) {
    for (const tpl of ['{{ x.label }}|{{ x }}', '{% if x %}Y{% end %}{% for k, v in x %}[{{ k }}]{% endfor %}']) {
      if (tpl.includes('{% end %}')) continue
      assert.equal(e.renderString(tpl, { x: mk() }), n.renderString(tpl, { x: mk() }), tpl)
      assert.equal(await e.renderStringAsync(tpl, { x: mk() }), n.renderString(tpl, { x: mk() }), `async ${tpl}`)
    }
  }
  const d = Object.assign(new Date(0), { label: 'when' })
  d.self = d
  assert.throws(() => e.renderString('{{ d }}', { d }), /circular/)
})

test('SafeString iterates its characters like Nunjucks', async () => {
  for (const autoescape of [true, false]) {
    const e = rjEnv(autoescape)
    const n = njEnv(autoescape)
    for (const tpl of [
      '{% for a in x %}[{{ a }}]{% else %}empty{% endfor %}',
      '{% for a, b in x %}[{{ a }}:{{ b }}]{% else %}empty{% endfor %}',
      '{% set y = x %}{% for a, b in y %}[{{ a }}:{{ b }}]{% else %}empty{% endfor %}',
      '{% for a, b in x %}[{{ a }}:{{ b }}]{% else %}empty{% endfor %}',
    ]) {
      for (const mk of [
        () => new NjSafe('ab'),
        () => Object.assign(new NjSafe('ab'), { extra: 1 }),
        () => new NjSafe(''),
      ]) {
        const ctx = { x: mk() }
        assert.equal(e.renderString(tpl, ctx), n.renderString(tpl, ctx), tpl)
        assert.equal(await e.renderStringAsync(tpl, ctx), n.renderString(tpl, ctx), `async ${tpl}`)
      }
    }
  }
})

test('loops keep user properties named iso, pattern, or flags on other exotic objects', async () => {
  const e = rjEnv(true)
  const n = njEnv(true)
  const cases = [
    () => Object.assign(new Number(5), { iso: 'price' }),
    () => Object.assign(new Date(0), { pattern: 'p', flags: 'f' }),
    () => Object.assign(/a/g, { iso: 'when' }),
    () => Object.assign(new Boolean(true), { iso: 'b', pattern: 'p' }),
  ]
  const tpls = [
    '{% for k, v in x %}[{{ k }}:{{ v }}]{% else %}empty{% endfor %}',
    '{% set y = x %}{% for k, v in y %}[{{ k }}:{{ v }}]{% else %}empty{% endfor %}',
  ]
  for (const mk of cases) {
    for (const tpl of tpls) {
      // Object key order is sorted in runjucks (pre-existing); compare the yielded pairs.
      const norm = (s) => s.match(/\[[^\]]*\]/g)?.sort().join('') ?? s
      assert.equal(norm(e.renderString(tpl, { x: mk() })), norm(n.renderString(tpl, { x: mk() })), tpl)
      assert.equal(norm(await e.renderStringAsync(tpl, { x: mk() })), norm(n.renderString(tpl, { x: mk() })), `async ${tpl}`)
    }
  }
})

test('boxed primitives compare as objects against other objects', async () => {
  const e = rjEnv(true)
  const n = njEnv(true)
  const cases = [
    ['{{ a == b }}', () => ({ a: new String('1'), b: new Number(1) })],
    ['{{ a != b }}', () => ({ a: new String('1'), b: new Number(1) })],
    ['{{ a == b }}', () => ({ a: new String('1'), b: '1' })],
    ['{{ a == b }}', () => ({ a: 1, b: new Number(1) })],
    ['{{ a == b }}', () => ({ a: new Boolean(false), b: false })],
    ['{{ a == b }}', () => ({ a: new String('a'), b: ['a'] })],
  ]
  for (const [tpl, mk] of cases) {
    assert.equal(e.renderString(tpl, mk()), n.renderString(tpl, mk()), tpl)
    assert.equal(await e.renderStringAsync(tpl, mk()), n.renderString(tpl, mk()), `async ${tpl}`)
  }
})

for (const asyncMode of [false, true]) {
  const mode = asyncMode ? 'async' : 'sync'
  for (const [label, Safe] of [
    ['nunjucks', NjSafe],
    ['runjucks', RjSafe],
  ]) {
    test(label + ' context SafeString is restored for ' + mode + ' JS callbacks', async () => {
      const e = rjEnv(true)
      let received
      const inspect = (x) => {
        received = x
        assert.equal(x.val, '<b>😀</b>')
        assert.equal(x.length, '<b>😀</b>'.length)
        assert.ok(x instanceof RjSafe)
        assert.equal(String(x), '<b>😀</b>')
        assert.equal(x.toString(), '<b>😀</b>')
        return x.val
      }
      const payload = (x) => x.val
      if (asyncMode) {
        e.addAsyncFilter('inspect', inspect)
        e.addAsyncFilter('payload', payload)
        e.addAsyncGlobal('globalInspect', (x, options) =>
          [x, ...Object.values(options || {})].every((v) => v instanceof RjSafe) ? 'global-ok' : 'bad',
        )
      } else {
        e.addFilter('inspect', inspect)
        e.addFilter('payload', payload)
        e.addGlobal('globalInspect', (x, options) =>
          [x, ...Object.values(options || {})].every((v) => v instanceof RjSafe) ? 'global-ok' : 'bad',
        )
      }
      const add = asyncMode ? 'addAsyncFilter' : 'addFilter'
      e[add]('nested', (x) => {
        assert.ok(x.list[0] instanceof RjSafe)
        assert.equal(x.list[0].val, '<b>😀</b>')
        return x.list[0].val
      })
      e[add]('identity', (x) => x)
      e.addTest('safeValue', (x, other) => x instanceof RjSafe && (!other || other instanceof RjSafe))
      const x = new Safe('<b>😀</b>')
      x.custom = new Safe('extra')
      const render = async (tpl) =>
        asyncMode ? await e.renderStringAsync(tpl, { x, nested: { list: [x] } }) : e.renderString(tpl, { x, nested: { list: [x] } })

      assert.equal(await render('{{ x | payload }}'), '&lt;b&gt;😀&lt;/b&gt;')
      assert.equal(await render('{{ x | inspect }}'), '&lt;b&gt;😀&lt;/b&gt;')
      assert.ok(received.custom instanceof RjSafe)
      assert.equal(received.custom.val, 'extra')
      assert.equal(await render('{{ nested | nested }}'), '&lt;b&gt;😀&lt;/b&gt;')
      assert.equal(await render('{{ globalInspect(x, other=x) }}'), 'global-ok')
      assert.equal(await render('{{ x is safeValue(x) }}'), 'true')
      assert.equal(await render('{{ x | identity }}'), '<b>😀</b>')
    })
  }

  test(mode + ' JS callbacks receive restored special context values', async () => {
    const e = rjEnv(false)
    const add = asyncMode ? 'addAsyncFilter' : 'addFilter'
    let received
    e[add]('inspect', (x) => {
      received = x
      return ''
    })
    e[add]('identity', (x) => x)
    const render = async (tpl, ctx) => (asyncMode ? await e.renderStringAsync(tpl, ctx) : e.renderString(tpl, ctx))

    const date = Object.assign(new Date(0), { label: 'when' })
    const ctx = {
      values: [
        undefined,
        NaN,
        Infinity,
        -Infinity,
        date,
        new Date(NaN),
        Object.assign(/ab+c/gi, { label: 'rx' }),
        new String('abc'),
        new Number(NaN),
        new Boolean(false),
        { val: 'plain' },
      ],
    }
    await render('{{ values | inspect }}', ctx)
    const v = received
    assert.equal(v[0], undefined)
    assert.ok(Number.isNaN(v[1]))
    assert.equal(v[2], Infinity)
    assert.equal(v[3], -Infinity)
    assert.ok(v[4] instanceof Date)
    assert.equal(v[4].toISOString(), date.toISOString())
    assert.equal(v[4].label, 'when')
    assert.ok(v[5] instanceof Date && Number.isNaN(v[5].getTime()))
    assert.ok(v[6] instanceof RegExp)
    assert.equal(String(v[6]), '/ab+c/gi')
    assert.equal(v[6].label, 'rx')
    assert.ok(v[7] instanceof String)
    assert.equal(String(v[7]), 'abc')
    assert.ok(v[8] instanceof Number && Number.isNaN(v[8].valueOf()))
    assert.ok(v[9] instanceof Boolean)
    assert.equal(v[9].valueOf(), false)
    assert.deepEqual(v[10], { val: 'plain' })

    await render('{{ missing | inspect }}', {})
    assert.equal(received, undefined)

    for (const value of [new Date(0), /a/g, new String('abc'), NaN]) {
      assert.equal(await render('{{ x | identity }}', { x: value }), String(value))
    }
    e[add]('first', (x) => x[0])
    assert.equal(await render('{{ [missing] | first | default("D") }}', {}), 'D')
  })

  test(mode + ' BigInt context values retain numeric semantics', async () => {
    const e = rjEnv(false)
    const n = njEnv(false)
    const render = async (tpl, ctx) => (asyncMode ? await e.renderStringAsync(tpl, ctx) : e.renderString(tpl, ctx))
    const ctx = { x: 10n, y: 2n }
    for (const [tpl, expected] of [
      ['{{ x + y }}', '12'],
      ['{{ x - y }}', '8'],
      ['{{ x * y }}', '20'],
      ['{{ x / y }}', '5'],
      ['{{ x > y }}', 'true'],
      ['{{ x < y }}', 'false'],
    ]) {
      assert.equal(await render(tpl, ctx), expected, tpl)
      assert.equal(await render(tpl, ctx), n.renderString(tpl, ctx), 'nunjucks ' + tpl)
    }
    assert.equal(await render('{{ x + y }}|{{ x < y }}|{{ z }}', { x: -10n, y: -2n, z: 0n }), '-12|true|0')
    assert.equal(await render('{% if z %}yes{% else %}no{% endif %}', { z: 0n }), 'no')

    for (const value of [
      -(2n ** 63n),
      2n ** 63n - 1n,
      2n ** 63n,
      2n ** 64n - 1n,
      -(2n ** 63n) - 1n,
      2n ** 64n,
    ]) {
      assert.equal(await render('{{ x }}', { x: value }), String(value))
    }
    assert.equal(
      await render('{{ x > y }}|{{ x is number }}|{{ y is number }}', {
        x: 2n ** 64n - 1n,
        y: -(2n ** 63n),
      }),
      'true|true|true',
    )
    assert.equal(await render('{{ items[0] + obj.n }}', { items: [10n], obj: { n: 2n } }), '12')
  })
}

test('object-enumerating filters do not expose exotic context markers', async () => {
  const e = rjEnv(false)
  const n = njEnv(false)
  const makers = [
    () => new Date(0),
    () => /a/g,
    () => new Number(5),
    () => new Number(NaN),
    () => new Boolean(false),
    () => new String('ab'),
    () => Object.assign(new Date(0), { label: 'when', pattern: 'p' }),
    () => Object.assign(/a/, { label: 'rx', iso: 'i' }),
    () => Object.assign(new Number(5), { label: 'n' }),
    () => NaN,
  ]
  for (const mk of makers) {
    for (const tpl of ['{{ x | list | dump }}', '{{ x | dictsort | dump }}', '{{ x | urlencode }}']) {
      const expected = capture(() => n.renderString(tpl, { x: mk() }))
      const actual = capture(() => e.renderString(tpl, { x: mk() }))
      const actualAsync = await e.renderStringAsync(tpl, { x: mk() }).then(
        (value) => ({ ok: true, value }),
        (error) => ({ ok: false, error: String(error && error.message) }),
      )
      for (const result of [actual, actualAsync]) {
        assert.equal(result.ok, expected.ok, tpl)
        if (expected.ok) {
          // Runjucks sorts object keys; Nunjucks preserves insertion order.
          const normalize = (s) =>
            tpl.includes('urlencode') ? s.split('&').sort().join('&') : s
          assert.equal(normalize(result.value), normalize(expected.value), tpl)
          assert.ok(!result.value.includes('__runjucks_'), tpl)
        }
      }
    }
  }
})

test('ordinary class instances read their val getter only once', async () => {
  const e = rjEnv(false)
  class C {
    constructor() {
      this.label = 'ok'
    }
  }
  const make = () => {
    const o = new C()
    let reads = 0
    Object.defineProperty(o, 'val', {
      enumerable: true,
      get() {
        if (++reads > 1) throw new Error('second read')
        return 'x'
      },
    })
    return { o, reads: () => reads }
  }
  for (const asyncMode of [false, true]) {
    const a = make()
    const tpl = '{{ x.label }}|{{ x.val }}'
    const out = asyncMode ? await e.renderStringAsync(tpl, { x: a.o }) : e.renderString(tpl, { x: a.o })
    assert.equal(out, 'ok|x')
    assert.equal(a.reads(), 1)

    const b = make()
    e.addFilter('getterReturn', () => b.o)
    e.addAsyncFilter('getterReturnAsync', () => b.o)
    const rt = asyncMode ? '{{ 1 | getterReturnAsync | dump }}' : '{{ 1 | getterReturn | dump }}'
    const ro = asyncMode ? await e.renderStringAsync(rt, {}) : e.renderString(rt, {})
    assert.deepEqual(JSON.parse(ro), { label: 'ok', val: 'x' })
    assert.equal(b.reads(), 1)
  }
})

test('non-finite and undefined values have no loop entries or length', async () => {
  const e = rjEnv(false)
  const n = njEnv(false)
  const templates = [
    '{% for a in x %}[{{ a }}]{% else %}empty{% endfor %}',
    '{% for k, v in x %}[{{ k }}:{{ v }}]{% else %}empty{% endfor %}',
    '{% set y = x %}{% for k, v in y %}[{{ k }}:{{ v }}]{% else %}empty{% endfor %}',
    '{% for a in arr %}{% for k, v in a %}[{{ k }}:{{ v }}]{% else %}empty{% endfor %}{% endfor %}',
    '{{ x | length }}|{{ x.length }}',
  ]
  for (const x of [NaN, Infinity, -Infinity, undefined]) {
    for (const tpl of templates) {
      const ctx = { x, arr: [x] }
      const expected = n.renderString(tpl, ctx)
      assert.equal(e.renderString(tpl, ctx), expected, tpl)
      assert.equal(await e.renderStringAsync(tpl, ctx), expected, 'async ' + tpl)
    }
  }
})

test('boxed strings with a val property are not treated as SafeString', async () => {
  class SubString extends String {}
  const e = rjEnv(true)
  const n = njEnv(true)
  const make = (Type) => Object.assign(new Type('<b>text</b>'), { val: '<i>different</i>' })
  const tpl = '{{ x }}|{{ x is escaped }}|{{ x.val }}'
  const expected = n.renderString(tpl, { x: make(String) })
  assert.equal(e.renderString(tpl, { x: make(String) }), expected)
  assert.equal(await e.renderStringAsync(tpl, { x: make(String) }), expected)
  e.addFilter('boxedReturn', () => make(String))
  assert.equal(e.renderString('{{ 1 | boxedReturn }}', {}), '&lt;b&gt;text&lt;/b&gt;')

  assert.equal(e.renderString('{{ x is escaped }}', { x: make(SubString) }), 'false')
  class SafeSubclass extends NjSafe {}
  assert.equal(e.renderString('{{ x }}', { x: new SafeSubclass('<b>') }), '<b>')
})

test('custom JS tests treat NaN results as falsy', async () => {
  const e = rjEnv(false)
  for (const [name, value, expected] of [
    ['returnsNan', NaN, 'no'],
    ['returnsInf', Infinity, 'yes'],
    ['returnsNegInf', -Infinity, 'yes'],
    ['returnsBoxedNan', new Number(NaN), 'yes'],
  ]) {
    e.addTest(name, () => value)
    const tpl = '{% if 1 is ' + name + ' %}yes{% else %}no{% endif %}'
    assert.equal(e.renderString(tpl, {}), expected, name)
    assert.equal(await e.renderStringAsync(tpl, {}), expected, 'async ' + name)
  }
})

test('Date comparisons use chronological timestamps', async () => {
  const e = rjEnv(false)
  const n = njEnv(false)
  const pairs = [
    [new Date('2025-01-01'), new Date('2025-02-01')],
    [new Date('2025-02-01'), new Date('2025-01-01')],
    [new Date(0), new Date(0)],
    [new Date('1969-12-31T23:59:59.999Z'), new Date(0)],
    [new Date('-000001-01-01T00:00:00.000Z'), new Date('0000-01-01')],
    [new Date('+010000-01-01T00:00:00.000Z'), new Date(0)],
    [new Date('2024-02-29'), Date.UTC(2024, 2, 1)],
    [new Date(NaN), new Date(0)],
    [new Date(1000), 1000],
  ]
  for (const [a, b] of pairs) {
    for (const op of ['<', '<=', '>', '>=']) {
      const tpl = '{{ a ' + op + ' b }}'
      const expected = n.renderString(tpl, { a, b })
      assert.equal(e.renderString(tpl, { a, b }), expected, tpl + ' ' + String(a) + ', ' + String(b))
      assert.equal(await e.renderStringAsync(tpl, { a, b }), expected, 'async ' + tpl)
    }
  }
  assert.equal(e.renderString('{{ a + "" }}', { a: new Date(0) }), String(new Date(0)))
})

test('subclasses of boxed primitives retain their primitive values', async () => {
  class S extends String {}
  class N extends Number {}
  class B extends Boolean {}
  const e = rjEnv(true)
  const n = njEnv(true)
  const makers = [
    () => Object.assign(new S('<b>'), { val: '<i>' }),
    () => new N(5),
    () => new N(NaN),
    () => new B(false),
  ]
  for (const make of makers) {
    for (const tpl of [
      '{{ x }}',
      '{{ x + 1 }}',
      '{% if x %}yes{% else %}no{% endif %}',
      '{{ x is escaped }}',
      '{{ x.val | default("none") }}',
    ]) {
      const expected = n.renderString(tpl, { x: make() })
      assert.equal(e.renderString(tpl, { x: make() }), expected, tpl)
      assert.equal(await e.renderStringAsync(tpl, { x: make() }), expected, 'async ' + tpl)
    }
  }
  e.addFilter('subReturn', () => new N(7))
  assert.equal(e.renderString('{{ 1 | subReturn }}', {}), '7')
})

test('boolean default filter replaces NaN but preserves infinities and boxed NaN', async () => {
  class N extends Number {}
  const e = rjEnv(false)
  const n = njEnv(false)
  for (const name of ['default', 'd']) {
    for (const suffix of ['', ', false', ', true']) {
      const tpl = '{{ (x | ' + name + '("D"' + suffix + ')) }}'
      for (const make of [() => NaN, () => Infinity, () => -Infinity, () => new Number(NaN), () => new N(NaN)]) {
        const expected = n.renderString(tpl, { x: make() })
        assert.equal(e.renderString(tpl, { x: make() }), expected, tpl)
        assert.equal(await e.renderStringAsync(tpl, { x: make() }), expected, 'async ' + tpl)
      }
    }
  }
  assert.equal(e.renderString('{{ x | default("D", true) }}', { x: NaN }), 'D')
})

test('builtin filters handle boxed strings and related primitive values like Nunjucks', async () => {
  class S extends String {}
  const e = rjEnv(false)
  const n = njEnv(false)
  const templates = [
    '{{ x | batch(2) | dump }}',
    '{{ x | batch(2, "z") | dump }}',
    '{{ x | center(12) }}',
    '{{ x | center(2) }}',
    '{{ x | nl2br }}',
    '{{ x | urlize }}',
    '{{ x | select("string") | dump }}',
    '{{ x | reject("string") | dump }}',
    '{{ x | replace("a", "z") }}',
    '{{ x | wordcount }}',
    '{{ x | abs }}',
    '{{ x | round(1) }}',
    '{{ x - 1 }}',
  ]
  const makers = [
    () => new String('ab\nc http://example.com'),
    () => new String(''),
    () => new S('abc'),
    () => NaN,
    () => Infinity,
    () => new Date(1000),
    () => new Date(NaN),
  ]
  for (const make of makers) {
    for (const tpl of templates) {
      const expected = capture(() => n.renderString(tpl, { x: make() }))
      const actual = capture(() => e.renderString(tpl, { x: make() }))
      const label = tpl + ' with ' + String(make())
      assert.equal(actual.ok, expected.ok, label)
      if (expected.ok) assert.equal(actual.value, expected.value, label)
      let asyncResult
      try {
        asyncResult = { ok: true, value: await e.renderStringAsync(tpl, { x: make() }) }
      } catch (err) {
        asyncResult = { ok: false }
      }
      assert.equal(asyncResult.ok, expected.ok, 'async ' + label)
      if (expected.ok) assert.equal(asyncResult.value, expected.value, 'async ' + label)
    }
  }
})

test('attribute-based filters read SafeString and boxed string attributes', async () => {
  const e = rjEnv(false)
  const n = njEnv(false)
  for (const Safe of [NjSafe, RjSafe]) {
    const xs = [{ safe: new Safe('abc') }, { safe: new Safe('a') }, { safe: new Safe('') }]
    const values = xs.map(x => x.safe)
    const templates = [
      '{{ xs | selectattr("length") | length }}',
      '{{ xs | rejectattr("length") | length }}',
      '{{ xs | join(",", "val") }}',
      '{{ xs | sort(false, false, "val") }}',
      '{{ xs | groupby("length") | dump }}',
    ]
    for (const arr of [values, [new String('abc'), new String('a'), new String('')]]) {
      for (const tpl of templates) {
        const expected = n.renderString(tpl, { xs: arr })
        assert.equal(e.renderString(tpl, { xs: arr }), expected, tpl)
        assert.equal(await e.renderStringAsync(tpl, { xs: arr }), expected, 'async ' + tpl)
      }
    }
    const tpl = '{{ xs | join(",", "safe.val") }}'
    assert.equal(e.renderString(tpl, { xs }), 'abc,a,')
    assert.equal(await e.renderStringAsync(tpl, { xs }), 'abc,a,')
  }
})

test('attribute-selection filters treat NaN as falsy', async () => {
  const e = rjEnv(false)
  const n = njEnv(false)
  const ctx = { xs: [{ v: NaN }, { v: 1 }, { v: Infinity }, { v: -Infinity }, { v: new Number(NaN) }] }
  for (const name of ['selectattr', 'rejectattr']) {
    const tpl = '{{ xs | ' + name + '("v") | dump }}'
    assert.equal(e.renderString(tpl, ctx), n.renderString(tpl, ctx), tpl)
    assert.equal(await e.renderStringAsync(tpl, ctx), n.renderString(tpl, ctx), 'async ' + tpl)
  }
})

test('exotic context values from another JavaScript realm retain their semantics', async () => {
  const vm = require('node:vm')
  const e = rjEnv(true)
  const n = njEnv(true)
  const expressions = [
    'new Date(0)',
    'new Date(NaN)',
    'new Number(5)',
    'new Number(NaN)',
    "new String('<b>')",
    'new Boolean(false)',
    "(() => { class N extends Number {}; return new N(8); })()",
    "(() => { class D extends Date {}; return new D(1000); })()",
  ]
  for (const expr of expressions) {
    for (const tpl of ['{{ x }}', '{{ x | dump }}', '{{ x + 1 }}', '{% if x %}yes{% else %}no{% endif %}']) {
      const make = () => ({ x: vm.runInNewContext(expr) })
      const expected = n.renderString(tpl, make())
      assert.equal(e.renderString(tpl, make()), expected, expr + ': ' + tpl)
      assert.equal(await e.renderStringAsync(tpl, make()), expected, 'async ' + expr + ': ' + tpl)
    }
  }

  const foreignSafe = () => {
    const prototype = vm.runInNewContext(
      'Object.create(String.prototype)'
    )
    const x = Object.create(prototype)
    x.val = '<b>'
    return x
  }
  const plain = rjEnv(false)
  plain.addFilter('foreignState', x => JSON.stringify(
    x instanceof RjSafe ? { safe: x.val } :
    x instanceof Date ? { date: x.toISOString() } :
    x instanceof RegExp ? { regex: x.source, flags: x.flags } :
    { type: Object.prototype.toString.call(x), value: x.valueOf() }
  ))
  for (const [value, expected] of [
    [foreignSafe(), { safe: '<b>' }],
    [vm.runInNewContext('new Date(0)'), { date: '1970-01-01T00:00:00.000Z' }],
    [vm.runInNewContext('/ab/g'), { regex: 'ab', flags: 'g' }],
    [vm.runInNewContext('new Number(3)'), { type: '[object Number]', value: 3 }],
  ]) {
    assert.deepEqual(JSON.parse(plain.renderString('{{ x | foreignState }}', { x: value })), expected)
    assert.deepEqual(JSON.parse(await plain.renderStringAsync('{{ x | foreignState }}', { x: value })), expected)
  }
  assert.equal(e.renderString('{{ x }}', { x: foreignSafe() }), '<b>')

  // A user-defined tag alone does not turn an ordinary object into a built-in.
  class Custom {}
  for (const tag of ['Date', 'RegExp', 'String', 'Number', 'Boolean']) {
    const x = Object.assign(new Custom(), { label: 'custom', [Symbol.toStringTag]: tag })
    assert.equal(plain.renderString('{{ x.label }}|{{ x | dump }}', { x }), 'custom|{"label":"custom"}')
    assert.equal(await e.renderStringAsync('{{ x.label }}', { x }), 'custom')
  }
})


test('lower and upper tests return false for boxed strings (sync and async)', async () => {
  const vm = require('vm')
  const actual = rjEnv(false)
  const expected = njEnv(false)
  actual.setTemplateMap({ case: '{{ x is lower }} / {{ x is upper }}' })
  const templates = [
    '{{ x is lower }} / {{ x is upper }}',
    '{{ x is not lower }} / {{ x is not upper }}',
    '{% if x is lower %}lower{% else %}not lower{% endif %}|{% if x is upper %}upper{% else %}not upper{% endif %}',
    '{{ arr | select("lower") | length }} / {{ arr | reject("lower") | length }}',
    '{{ arr | select("upper") | length }} / {{ arr | reject("upper") | length }}',
  ]
  const values = [
    new String('abc'),
    new String('ABC'),
    new String(''),
    Object.assign(new String('abc'), { extra: true }),
    vm.runInNewContext('new String("abc")'),
    'abc',
    'ABC',
    '',
  ]
  for (const x of values) {
    const ctx = { x, arr: [x] }
    for (const t of templates) {
      const want = expected.renderString(t, ctx)
      assert.equal(actual.renderString(t, ctx), want, t)
      assert.equal(await actual.renderStringAsync(t, ctx), want, t + ' (async)')
    }
    const t = '{{ x is lower }} / {{ x is upper }}'
    assert.equal(actual.renderTemplate('case', ctx), expected.renderString(t, ctx))
    assert.equal(await actual.renderTemplateAsync('case', ctx), expected.renderString(t, ctx))
  }
  for (const x of [new String('abc'), new String('ABC'), new String('')]) {
    const t = '{{ x is lower }} / {{ x is upper }}'
    assert.equal(actual.renderString(t, { x }), 'false / false')
    assert.equal(await actual.renderStringAsync(t, { x }), 'false / false')
  }
  for (const name of ['lower', 'upper']) {
    const t = '{{ x is ' + name + ' }}'
    for (const x of [1, null, new Number(1), new Boolean(false), {}]) {
      assert.throws(() => actual.renderString(t, { x }))
      await assert.rejects(async () => actual.renderStringAsync(t, { x }))
    }
  }
})

test('list filter enumerates SafeString properties (sync and async)', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  actual.setTemplateMap({ list: '{{ x | list | dump }}' })
  const templates = [
    '{{ x | list | dump }}',
    "{{ 'ab' | safe | list | dump }}",
    '{% for entry in x | list %}{{ entry.key }}={{ entry.value }};{% endfor %}',
    '{{ arr | list | dump }}',
    '{{ chars | list | dump }} / {{ boxed | list | dump }}',
  ]
  for (const content of ['ab', '<b>😀</b>', '']) {
    for (const make of [
      () => new NjSafe(content),
      () => new RjSafe(content),
      () => rj.runtime.markSafe(content),
    ]) {
      const x = make()
      const ctx = { x, arr: ['a', 'b'], chars: 'ab', boxed: new String('ab') }
      const ref = { ...ctx, x: new NjSafe(content) }
      for (const t of templates) {
        const want = expected.renderString(t, ref)
        assert.equal(actual.renderString(t, ctx), want, t)
        assert.equal(await actual.renderStringAsync(t, ctx), want, t + ' (async)')
      }
      const want = JSON.stringify([
        { key: 'val', value: content },
        { key: 'length', value: content.length },
      ])
      assert.equal(actual.renderTemplate('list', ctx), want)
      assert.equal(await actual.renderTemplateAsync('list', ctx), want)
      for (const output of [rjEnv(true).renderString('{{ x | list | dump }}', ctx),
        await rjEnv(true).renderStringAsync('{{ x | list | dump }}', ctx)]) {
        assert.equal(output, njEnv(true).renderString('{{ x | list | dump }}', ref))
      }
    }
  }

  const x = new NjSafe('ab')
  x.extra = 'custom'
  x[2] = 'two'
  const t = '{{ x | list | dump }}'
  const want = expected.renderString(t, { x })
  assert.equal(actual.renderString(t, { x }), want)
  assert.equal(await actual.renderStringAsync(t, { x }), want)

  actual.addAsyncFilter('asSafe', () => new NjSafe('ab'))
  assert.equal(
    await actual.renderStringAsync("{{ 'ab' | asSafe | list | dump }}", {}),
    JSON.stringify([{ key: 'val', value: 'ab' }, { key: 'length', value: 2 }]),
  )
})

test('boxed strings support substring membership and numeric indexing (sync and async)', async () => {
  const actual = rjEnv(true)
  const expected = njEnv(true)
  const vm = require('vm')
  const boxed = [
    new String('<abc>'),
    new String(''),
    Object.assign(new String('abc'), { extra: 'value', 5: 'five' }),
    vm.runInNewContext('new String("abc")'),
  ]
  for (const x of [...boxed, 'abc', { a: 1, length: 3 }, ['a', 'abc']]) {
    for (const k of ['a', 'abc', 'length', 'extra', 0, null]) {
      for (const t of [
        '{{ "a" in x }}',
        '{{ "z" in x }}',
        '{{ not ("a" in x) }}',
        '{{ "" in x }}',
        '{{ k in x }}',
      ]) {
        const want = expected.renderString(t, { x, k })
        assert.equal(actual.renderString(t, { x, k }), want, t)
        assert.equal(await actual.renderStringAsync(t, { x, k }), want, t + ' (async)')
      }
    }
  }
  for (const x of boxed) {
    for (const i of [0, 1, 2, 5, 20, -1, 1.5]) {
      for (const t of [
        '{{ x[0] }}|{{ x[1] }}|{{ x[5] }}',
        '{{ [x[0], x[1], x[5]] | dump }}',
        '{{ x[i] | default("missing") }}',
        '{% set y = x[i] %}{{ y | default("missing") }}',
      ]) {
        const want = expected.renderString(t, { x, i })
        assert.equal(actual.renderString(t, { x, i }), want, t)
        assert.equal(await actual.renderStringAsync(t, { x, i }), want, t + ' (async)')
      }
    }
  }
})

test('regular-expression replacement accepts boxed strings (sync and async)', async () => {
  const actual = rjEnv(true)
  const expected = njEnv(true)
  const vm = require('vm')
  const templates = [
    '{{ x | replace(r/a/g, "X") }}',
    '{{ x | replace(r/(a)(b)/g, "$2$1") }}',
    '{{ x | replace(pattern, "<") | dump }}',
    '{{ x | replace(r/a/g, "$&") is string }}',
  ]
  for (const x of [
    new String('aba'),
    new String(''),
    Object.assign(new String('abab'), { extra: true }),
    vm.runInNewContext('new String("aba")'),
    'aba',
    new NjSafe('aba'),
  ]) {
    for (const t of templates) {
      const want = expected.renderString(t, { x, pattern: /a/g })
      assert.equal(actual.renderString(t, { x, pattern: /a/g }), want, t)
      assert.equal(await actual.renderStringAsync(t, { x, pattern: /a/g }), want, t + ' (async)')
    }
  }
})

test('dump preserves extra SafeString properties (sync and async)', async () => {
  for (const autoescape of [false, true]) {
    for (const Safe of [NjSafe, RjSafe]) {
      const make = (S) => Object.assign(new S('<ab>'), {
        label: '<hello>',
        nested: new S('x'),
        arr: [new S('y'), 2],
        date: new Date(0),
        skip: undefined,
        pattern: 'public',
      })
      const actual = rjEnv(autoescape)
      const expected = njEnv(autoescape)
      for (const t of [
        '{{ x | dump }}',
        '{{ x | dump(2) }}',
        '{{ [x] | dump }}',
        '{{ nested | dump }}',
        '{{ x }}',
      ]) {
        const x=make(Safe), y=make(NjSafe)
        const want=expected.renderString(t,{x:y,nested:{x:y}})
        // Existing dump output sorts object keys; compare the serialized data.
        const decode=(output) => {
          if (t === '{{ x }}') return output
          const json=autoescape ? output.replaceAll('&quot;','"').replaceAll('&lt;','<').replaceAll('&gt;','>').replaceAll('&amp;','&') : output
          return JSON.parse(json)
        }
        const sync=actual.renderString(t,{x,nested:{x}})
        const asyncResult=await actual.renderStringAsync(t,{x,nested:{x}})
        assert.deepEqual(decode(sync),decode(want),t)
        assert.deepEqual(decode(asyncResult),decode(want),t+' (async)')
        if (autoescape && t !== '{{ x }}') {
          assert.ok(!sync.includes('<'),sync)
          assert.ok(!asyncResult.includes('<'),asyncResult)
        }
      }
    }
  }
})

test('SafeString extra properties survive callback returns and enumerating filters', async () => {
  const make = (Safe) => Object.assign(new Safe('<ab>'), { label: 'hello', zeta: 1, 2: 'two' })
  for (const autoescape of [false, true]) {
    const actual = rjEnv(autoescape)
    const expected = njEnv(autoescape)
    actual.addFilter('id', (x) => x)
    expected.addFilter('id', (x) => x)
    actual.addAsyncFilter('aid', (x) => x)
    for (const Safe of [NjSafe, RjSafe]) {
      const templates = [
        '{{ (x | id).label }}|{{ (x | id).zeta }}|{{ (x | id)[2] }}',
        '{{ x | urlencode }}',
        '{{ x | dictsort | dump }}',
        '{{ x | list | dump }}',
        '{{ "label" in x }}|{{ "val" in x }}|{{ "a" in x }}|{{ "zeta" in x }}',
        '{{ x | reverse | dump }}',
        '{{ x | batch(2) | dump }}',
        '{{ x | first | default("missing") }}|{{ x | last | default("missing") }}',
        '{{ x.val }}|{{ x.length }}|{{ x.label }}|{{ x[2] }}|{{ x[0] }}',
      ]
      for (const t of templates) {
        const x = make(Safe)
        const y = make(NjSafe)
        const want = expected.renderString(t, { x: y })
        const sync = actual.renderString(t, { x })
        const asyncResult = await actual.renderStringAsync(t, { x })
        const normalize = (s) => t.includes('urlencode') ? s.split('&').sort().join('&').toLowerCase() : s
        if (t.includes('dictsort')) {
          const entries = (s) => JSON.parse(s.replaceAll('&quot;', '"').replaceAll('&lt;', '<').replaceAll('&gt;', '>').replaceAll('&amp;', '&'))
            .filter(([k]) => k !== 'toString' && k !== 'valueOf')
          assert.deepEqual(entries(sync), entries(want), t)
          assert.deepEqual(entries(asyncResult), entries(want), t + ' (async)')
        } else {
          assert.equal(normalize(sync), normalize(want), t)
          assert.equal(normalize(asyncResult), normalize(want), t + ' (async)')
        }
      }
      const x = make(Safe)
      assert.equal(await actual.renderStringAsync('{{ (x | aid).label }}', { x }), 'hello')
    }
  }
})

test('random reads SafeString index properties rather than characters', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  for (const Safe of [NjSafe, RjSafe]) {
    for (const make of [
      () => new Safe('a'),
      () => new Safe(''),
      () => Object.assign(new Safe('ab'), { 0: 'ZERO', 1: 'ONE' }),
      () => Object.assign(new Safe('ab'), { 1: 'ONE' }),
    ]) {
      const seen = new Set()
      const want = new Set()
      for (let i = 0; i < 40; i++) {
        const x = make()
        const y = make()
        seen.add(actual.renderString('[{{ x | random }}]', { x }))
        seen.add(await actual.renderStringAsync('[{{ x | random }}]', { x }))
        want.add(expected.renderString('[{{ x | random }}]', { x: y }))
      }
      assert.deepEqual([...seen].sort(), [...want].sort())
    }
  }
})

test('dump preserves custom JSON serialization', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    () => ({ a: 1, toJSON() { return { b: 2 } } }),
    () => ({ z: { a: 1, toJSON() { return { b: 2 } } } }),
    () => [{ a: 1, toJSON() { return 7 } }],
    () => Buffer.from('hi'),
    () => ({ toJSON() { return undefined } }),
    () => ({ nested: { toJSON() { return undefined } }, b: 2 }),
    () => Object.assign([1, 2], { toJSON() { return 'arr' } }),
    () => Object.assign(new Date('2020-01-01T00:00:00Z'), { toJSON() { return 'custom' } }),
  ]
  for (const make of cases) {
    for (const t of ['[{{ x | dump }}]', '[{{ x | dump(2) }}]']) {
      const want = expected.renderString(t, { x: make() })
      const sync = actual.renderString(t, { x: make() })
      const asyncResult = await actual.renderStringAsync(t, { x: make() })
      const sortKeys = (v) => Array.isArray(v) ? v.map(sortKeys) : (v && typeof v === 'object' ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, sortKeys(v[k])])) : v)
      const norm = (s) => {
        try { return JSON.stringify(sortKeys(JSON.parse(s.slice(1, -1)))) } catch { return s }
      }
      assert.equal(norm(sync), norm(want), t)
      assert.equal(norm(asyncResult), norm(want), t + ' (async)')
    }
  }
  const x = Object.assign([1, 2], { toJSON() { return 'arr' } })
  assert.equal(actual.renderString('{% for i in x %}{{ i }},{% endfor %}', { x }), '1,2,')
  assert.equal(await actual.renderStringAsync('{% for i in x %}{{ i }},{% endfor %}', { x }), '1,2,')
})

test('array toJSON wrappers stay arrays outside dump, including callbacks and nested renders', async () => {
  const actual = rjEnv(false)
  actual.addGlobal('isArray', (v) => Array.isArray(v))
  const x = Object.assign([1, 2, 3], { toJSON() { return 'arr' } })
  assert.equal(actual.renderString('{{ x | length }}', { x }), '3')
  assert.equal(await actual.renderStringAsync('{{ x | length }}', { x }), '3')
  const y = Object.assign([1, 2], { toJSON() { return [1, 2] } })
  assert.equal(actual.renderString('{{ isArray(x) }}', { x: y }), 'true')
  assert.equal(await actual.renderStringAsync('{{ isArray(x) }}', { x: y }), 'true')

  const inner = rjEnv(false)
  actual.addFilter('nest', () => inner.renderString('nested', {}))
  const obj = { a: 1, toJSON() { return { b: 2 } } }
  assert.equal(actual.renderString('{{ x | nest }}|{{ x | dump }}', { x: obj }), 'nested|{"b":2}')
  assert.equal(await actual.renderStringAsync('{{ x | nest }}|{{ x | dump }}', { x: obj }), 'nested|{"b":2}')
})

test('dump passes the containing key to nested toJSON and array wrappers support in', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    ['{{ x | dump }}', () => ({ a: { toJSON(key) { return key } } })],
    ['{{ x | dump }}', () => [{ toJSON(key) { return key } }]],
    ['{{ x | dump }}', () => ({ a: [{ toJSON(key) { return key } }] })],
    ['{{ 1 in x }}', () => Object.assign([1, 2], { toJSON() { return this.slice() } })],
  ]
  for (const [t, make] of cases) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('toJSON metadata stays hidden and replacement serialization is not repeated', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  class C { constructor() { this.a = 1 } toJSON() { return { a: this.a } } }
  for (const t of [
    '{% for k,v in x %}[{{ k }}:{{ v }}]{% endfor %}',
    '{{ x | length }}',
    '{{ x | list | dump }}',
    '{{ x | dictsort | dump }}',
    '{{ x | dump }}',
  ]) {
    const want = expected.renderString(t, { x: new C() })
    assert.equal(actual.renderString(t, { x: new C() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: new C() }), want, t + ' (async)')
  }
  const self = () => ({ a: 1, toJSON() { this.a++; return this } })
  assert.equal(actual.renderString('{{ x | dump }}', { x: self() }), expected.renderString('{{ x | dump }}', { x: self() }))
  assert.equal(await actual.renderStringAsync('{{ x | dump }}', { x: self() }), expected.renderString('{{ x | dump }}', { x: self() }))
  const arr = () => Object.assign([1, 2], { toJSON() { return this.slice() } })
  const types = '{{ x is iterable }}|{{ x is mapping }}'
  assert.equal(actual.renderString(types, { x: arr() }), 'true|false')
  assert.equal(await actual.renderStringAsync(types, { x: arr() }), 'true|false')
})

test('dump serializes frozen toJSON replacements', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    () => ({ toJSON() { return Object.freeze({ a: 1 }) } }),
    () => { const o = Object.freeze({ a: 1, toJSON() { return o } }); return { toJSON() { return o } } },
  ]
  for (const make of cases) {
    const want = expected.renderString('{{ x | dump }}', { x: make() })
    assert.equal(actual.renderString('{{ x | dump }}', { x: make() }), want)
    assert.equal(await actual.renderStringAsync('{{ x | dump }}', { x: make() }), want)
  }
})

test('dump keeps nested toJSON hooks inside a toJSON replacement', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    ['{{ x | dump }}', () => ({ toJSON() { return { child: { a: 1, toJSON() { return 7 } } } } })],
    ['{{ x | dump }}', () => ({ toJSON() { return [{ a: 1, toJSON() { return 7 } }] } })],
    ['{{ x | dump }}', () => ({ toJSON() { return { a: { b: { toJSON(k) { return 'k=' + k } } } } } })],
    ['{{ x | dump(2) }}', () => ({ toJSON() { return { child: { a: 1, toJSON() { return 7 } } } } })],
    ['{{ x | dump }}', () => ({ a: 1, toJSON() { this.a++; return this } })],
    ['{{ x | dump }}', () => ({ toJSON() { return { toJSON() { return 'inner' }, b: 1 } } })],
    ['{{ x | dump }}', () => ({ wrap: { toJSON() { return [{ toJSON() { return 'deep' } }] } } })],
  ]
  for (const [t, make] of cases) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('user properties named like exotic marker fields are preserved', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    ['{{ x.pattern }}|{{ x | dump }}', () => Object.assign(/a/, { pattern: 'user' })],
    ['{% for k,v in x %}[{{ k }}:{{ v }}]{% endfor %}', () => Object.assign(/a/, { pattern: 'user' })],
    [
      '{{ x.pattern }}|{{ x.flags }}|{{ x.source }}|{{ x | dump }}',
      () => Object.defineProperty(Object.assign(/a/g, { pattern: 'user' }), 'flags', { value: 'zz', enumerable: true }),
    ],
    ['{{ x.flags }}|{{ x.source }}', () => /a/g],
    ['{{ r/b/i.flags }}|{{ r/b/i.pattern }}', () => ({})],
    ['{{ x.iso }}|{{ x | dump }}|{% for k,v in x %}[{{ k }}:{{ v }}]{% endfor %}', () => Object.assign(new Date(0), { iso: 'user' })],
    ['{{ x | dump }}', () => new Date(0)],
    ['{{ isRe(x) }}|{{ x.pattern }}', () => Object.assign(/a/g, { pattern: 'user' })],
  ]
  for (const e of [actual, expected]) e.addGlobal('isRe', (x) => x instanceof RegExp)
  for (const [t, make] of cases) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('slices unwrap arrays that define toJSON', async () => {
  const actual = rjEnv(false)
  const plain = () => [1, 2, 3]
  const wrapped = () => Object.assign([1, 2, 3], { toJSON() { return this.slice() } })
  for (const t of [
    '{{ x[1:] | dump }}',
    '{{ x[:2] | dump }}',
    '{{ x[::-1] | dump }}',
    '{{ x[1:2] | dump }}',
    '{% set y = x[1:] %}{{ y | dump }}',
    '{{ x.y[:2] | dump }}',
  ]) {
    const p = t.includes('.y') ? { x: { y: plain() } } : { x: plain() }
    const w = t.includes('.y') ? { x: { y: wrapped() } } : { x: wrapped() }
    const w2 = t.includes('.y') ? { x: { y: wrapped() } } : { x: wrapped() }
    const want = actual.renderString(t, p)
    assert.notEqual(want, 'null', t)
    assert.equal(actual.renderString(t, w), want, t)
    assert.equal(await actual.renderStringAsync(t, w2), want, t + ' (async)')
  }
})

test('dump applies JSON symbol semantics and skips boxed-primitive extras', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    ['{{ x | dump }}', () => ({ a: Symbol('s') })],
    ['{{ x | dump }}', () => [Symbol('s'), 1]],
    ['{{ x | dump }}', () => Symbol('s')],
    ['[{{ x | dump }}]', () => Symbol('s')],
    ['{{ x | dump }}', () => ({ a: Symbol('s'), b: 1, c: [Symbol('t')] })],
    ['{{ x | dump(2) }}', () => ({ a: [Symbol('s')], b: { c: Symbol('u') } })],
    ['{{ x | string }}|{{ x | id }}', () => ({ s: Symbol('s') })],
    ['{{ x | dump }}', () => Object.assign(new Number(5), { a: { toJSON() { throw Error('must not run') } } })],
    ['{{ x | dump }}', () => Object.assign(new String('s'), { a: { toJSON() { throw Error('must not run') } } })],
    ['{{ x | dump }}', () => Object.assign(new Boolean(true), { a: { toJSON() { throw Error('no') } } })],
  ]
  for (const e of [actual, expected]) e.addFilter('id', (x) => (x && typeof x === 'object' && 's' in x ? typeof x.s : typeof x))
  for (const [t, make] of cases) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('inherited enumerable properties are not own properties for dump, length, list and callbacks', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  for (const e of [actual, expected]) e.addFilter('id', (x) => JSON.stringify(Object.keys(x)) + ':' + JSON.stringify(x))
  const mk = () => Object.assign(Object.create({ inherited: 'prototype' }), { own: 'instance' })
  class C { constructor() { this.own = 1 } }
  C.prototype.inh = 2
  for (const [t, make] of [
    ['{{ x | dump }}', mk],
    ['{{ x | length }}', mk],
    ['{{ x | list | dump }}', mk],
    ['{{ x.inherited }}', mk],
    ['{% for k,v in x %}[{{ k }}:{{ v }}]{% endfor %}', mk],
    ['{{ x | dictsort | dump }}', mk],
    ['{{ "inherited" in x }}', mk],
    ['{{ x | id }}', mk],
    ['{{ x.nested | id }}', () => ({ nested: mk() })],
    ['{{ x | urlencode }}', mk],
    ['{{ x | dump }}|{{ x | length }}', () => new C()],
    ['{% for k,v in x %}[{{ k }}:{{ v }}]{% endfor %}', () => new C()],
    ['{{ x | dump }}', () => ({ nested: mk() })],
  ]) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('dump skips toJSON hooks on inherited properties', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    ['{{ x | dump }}', () => Object.assign(Object.create({ ignored: { toJSON() { throw Error('must not run') } } }), { a: 1 })],
    ['{{ x | dump(2) }}', () => Object.assign(Object.create({ ignored: { toJSON() { return 'nope' } } }), { a: 1 })],
    ['{{ x | dump }}', () => ({ nested: Object.assign(Object.create({ ignored: { toJSON() { throw Error('must not run') } } }), { a: 1 }) })],
    ['{{ x | dump }}', () => [Object.assign(Object.create({ ignored: { toJSON() { throw Error('must not run') } } }), { a: 1 })]],
    ['{{ x | dump }}', () => Object.assign(Object.create({ ignored: { toJSON() { throw Error('must not run') } } }), { a: { toJSON() { return 'own' } } })],
  ]
  for (const [t, make] of cases) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('loop metadata ignores internal toJSON reference keys', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  class C { constructor() { this.a = 1 } toJSON() { return { a: this.a } } }
  class E { toJSON() { return {} } }
  const cases = [
    ['{% for k,v in x %}{{ k }}:{{ loop.length }}:{{ loop.last }}:{{ loop.first }}:{{ loop.index }}{% else %}empty{% endfor %}', () => new C()],
    ['{% for k,v in x %}{{ k }}:{{ loop.revindex }}:{{ loop.revindex0 }};{% endfor %}', () => new C()],
    ['{% for k,v in x %}{{ k }}{% else %}empty{% endfor %}', () => new E()],
    ['{% for k,v in x %}{{ k }}:{{ loop.length }}:{{ loop.revindex }};{% endfor %}', () => { const o = new C(); o[2] = 'b'; o[1] = 'c'; return o }],
    ['{% for k,v in x %}{{ k }}:{{ loop.length }}:{{ loop.last }};{% endfor %}', () => ({ a: new C(), b: 2 })],
    ['{% for y in x %}{% for k,v in y %}{{ k }}:{{ loop.length }}:{{ loop.last }};{% endfor %}{% endfor %}', () => [new C()]],
  ]
  for (const [t, make] of cases) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('dump serializes a Date returned by toJSON as a plain object', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    () => ({ toJSON() { return new Date(0) } }),
    () => ({ a: { toJSON() { return new Date(0) } } }),
    () => [{ toJSON() { return new Date(0) } }],
    () => ({ toJSON() { return Object.assign(new Date(0), { z: 1 }) } }),
    () => ({ toJSON() { return new Date('bad') } }),
    () => ({ toJSON() { return [new Date(0)] } }),
    () => ({ toJSON() { return { d: new Date(0) } } }),
    () => new Date(0),
  ]
  for (const make of cases) {
    const t = '{{ x | dump }}'
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, make.toString())
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, make.toString() + ' (async)')
  }
})

test('dump omits symbol-valued properties on SafeStrings and RegExps', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    () => Object.assign(/a/, { s: Symbol('s') }),
    () => Object.assign(/a/, { s: Symbol('s'), t: 1 }),
    () => Object.assign(new NjSafe('ab'), { s: Symbol('s') }),
    () => Object.assign(new NjSafe('ab'), { s: Symbol('s'), t: 1 }),
    () => Object.assign(new RjSafe('ab'), { s: Symbol('s'), u: undefined }),
  ]
  for (const make of cases) {
    for (const t of ['{{ x | dump }}', '{{ x | dump(2) }}']) {
      const want = expected.renderString(t, { x: make() })
      assert.equal(actual.renderString(t, { x: make() }), want, t + ' ' + make.toString())
      assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
    }
  }
})

test('JSON-context renders release toJSON references held for callback results', { skip: typeof global.gc !== 'function' && 'requires --expose-gc' }, async () => {
  let finalized = 0
  const registry = new FinalizationRegistry(() => { finalized++ })
  const e = rjEnv(false)
  e.addGlobal('mk', () => {
    const d = new Date(0)
    registry.register(d)
    return d
  })
  const n = 50
  for (let i = 0; i < n; i++) {
    e.renderStringFromJson('{{ mk() }}', '{}')
    e.renderStringFromJsonBuffer('{{ mk() }}', Buffer.from('{}'))
  }
  for (let i = 0; i < 10 && finalized < 2 * n; i++) {
    await new Promise((r) => setTimeout(r, 20))
    global.gc()
  }
  assert.equal(finalized, 2 * n)
})

test('JSON-context renders resolve callback-result toJSON without a prior object-context render', async () => {
  const { execFileSync } = await import('node:child_process')
  const { fileURLToPath } = await import('node:url')
  const apiPath = fileURLToPath(new URL('../api.js', import.meta.url))
  const script = `
    const rj = require(${JSON.stringify(apiPath)})
    const e = new rj.Environment(); e.setAutoescape(false)
    class C { constructor() { this.a = 1 } toJSON() { return { b: 2 } } }
    e.addGlobal('mk', () => new C())
    process.stdout.write(e.renderStringFromJson('{{ mk() | dump }}', '{}') + '|' + e.renderStringFromJsonBuffer('{{ mk() | dump }}', Buffer.from('{}')))
  `
  const out = execFileSync(process.execPath, ['-e', script], { encoding: 'utf8' })
  const nj = njEnv(false)
  class C { constructor() { this.a = 1 } toJSON() { return { b: 2 } } }
  nj.addGlobal('mk', () => new C())
  const want = nj.renderString('{{ mk() | dump }}', {})
  assert.equal(out, want + '|' + want)
})

test('callback arguments do not expose toJSON reference metadata on exotic values', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  for (const e of [actual, expected]) {
    e.addFilter('keys', (x) => Object.keys(x).join(','))
    e.addGlobal('gkeys', (x) => Object.keys(x).join(','))
  }
  const cases = [
    () => new Date(0),
    () => Object.assign(new Date(0), { z: 1 }),
    () => /a/,
    () => new Number(5),
    () => new String('s'),
    () => new Boolean(true),
    () => new NjSafe('ab'),
  ]
  for (const make of cases) {
    for (const t of ['[{{ x | keys }}]', '[{{ gkeys(x) }}]']) {
      const want = expected.renderString(t, { x: make() })
      assert.equal(actual.renderString(t, { x: make() }), want, t + ' ' + make.toString())
      assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
    }
  }
})

test('default keeps toJSON wrappers, SafeString keeps its stored length, boxed Boolean dumps its internal slot', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    ['{{ x | default | dump }}', () => Object.assign([1, 2], { toJSON() { return 'serialized' } })],
    ['{{ x | default("d") | dump }}', () => Object.assign([1, 2], { toJSON() { return 'serialized' } })],
    ['{{ x | default | dump }}', () => ({ toJSON() { return 'obj' }, a: 1 })],
    ['{{ x.length }}|{{ x | length }}|{{ x | dump }}', () => Object.assign(new NjSafe('ab'), { length: 0 })],
    ['{{ x.length }}|{{ x["length"] }}|{{ x | length }}|{{ x | dump }}', () => { const s = new NjSafe('ab'); s.val = 'abcd'; return s }],
    ['{{ x | list | dump }}', () => Object.assign(new NjSafe('ab'), { length: 5 })],
    ['{{ x | dump }}', () => Object.assign(new Boolean(false), { valueOf() { return true } })],
    ['{{ x | dump }}', () => Object.assign(new Boolean(true), { valueOf() { return false } })],
    ['{{ x }}', () => Object.assign(new Boolean(false), { valueOf() { return true } })],
  ]
  for (const [t, make] of cases) {
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want, t + ' ' + make.toString())
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
  }
})

test('selectattr/rejectattr look up literal attribute names and dump honors disabled Date toJSON', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const xs = () => [{ 'a.b': true, a: { b: false } }, { 'a.b': false, a: { b: true } }]
  const cases = [
    ['{{ xs | selectattr("a.b") | dump }}', () => ({ xs: xs() })],
    ['{{ xs | rejectattr("a.b") | dump }}', () => ({ xs: xs() })],
    ['{{ xs | selectattr("a.b", "equalto", true) | dump }}', () => ({ xs: xs() })],
    ['{{ xs | selectattr("length") | length }}', () => ({ xs: [new NjSafe('abc'), new NjSafe('')] })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Date(0), { toJSON: null }) })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Date(0), { toJSON: undefined }) })],
    ['{{ x | dump }}', () => ({ x: Object.assign(new Date(0), { toJSON: 5, z: 1 }) })],
    ['{{ x | dump }}', () => ({ x: { d: Object.assign(new Date(0), { toJSON: null }) } })],
    ['{{ x | dump }}', () => ({ x: new Date(0) })],
  ]
  for (const [t, ctx] of cases) {
    const want = expected.renderString(t, ctx())
    assert.equal(actual.renderString(t, ctx()), want, t)
    assert.equal(await actual.renderStringAsync(t, ctx()), want, t + ' (async)')
  }
})

test('dump resolves child serialization hooks on Dates with disabled toJSON', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const run = async (e, t, make, asyncMode) => {
    const calls = []
    const x = make(calls)
    let value
    try {
      value = asyncMode ? await e.renderStringAsync(t, { x }) : e.renderString(t, { x })
    } catch (err) {
      value = 'ERR ' + String(err && err.message)
    }
    return { value, calls }
  }
  const disabled = (extra = {}, toJSON = null) => (calls) => Object.assign(new Date(0), {
    toJSON,
    child: { toJSON(k) { calls.push(k); return 7 } },
    ...extra,
  })
  const cases = [
    ['{{ x | dump }}', disabled()],
    ['{{ [x] | dump }}', disabled()],
    ['{{ x | dump(2) }}', (calls) => ({ outer: disabled()(calls) })],
    ['{{ x | default("d") | dump }}', disabled()],
    ['{{ x | dump }}', (calls) => disabled({}, undefined)(calls)],
    ['{{ x | dump }}', (calls) => disabled({
      list: [{ toJSON(k) { calls.push('list' + k); return 'item' } }],
      omitted: { toJSON() { return undefined } },
    })(calls)],
    ['{{ x | dump }}', (calls) => Object.assign(new Date(0), {
      child: { toJSON() { calls.push('normal'); throw new Error('must not run') } },
    })],
    ['{{ x | dump }}', (calls) => {
      const child = Object.create({ inherited: { toJSON() { calls.push('inherited'); return 1 } } })
      child.own = { toJSON() { calls.push('own'); return 2 } }
      const d = new Date(0)
      Object.setPrototypeOf(d, Object.assign(Object.create(Date.prototype), {
        toJSON: null,
        inherited: { toJSON() { calls.push('date inherited'); return 3 } },
      }))
      d.child = child
      return d
    }],
  ]
  for (const [t, make] of cases) {
    const want = await run(expected, t, make, false)
    assert.deepEqual(await run(actual, t, make, false), want, t)
    assert.deepEqual(await run(actual, t, make, true), want, t + ' (async)')
  }
  for (const e of [actual, expected]) {
    e.addFilter('callbackKeys', (d) => Object.keys(d).sort().join(','))
  }
  const makeInherited = () => {
    const d = new Date(0)
    Object.setPrototypeOf(d, Object.assign(Object.create(Date.prototype), { toJSON: null, inherited: 3 }))
    d.own = 2
    return d
  }
  for (const t of ['{{ x | callbackKeys }}', '{{ x.inherited }}', '{{ x.own }}']) {
    const want = expected.renderString(t, { x: makeInherited() })
    assert.equal(actual.renderString(t, { x: makeInherited() }), want, t)
    assert.equal(await actual.renderStringAsync(t, { x: makeInherited() }), want, t + ' (async)')
  }
})

test('dump applies JSON coercion to Number and String subclasses', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  class Num extends Number { valueOf() { return 7 } }
  class Str extends String { toString() { return 'override' } }
  class NumString extends Number { valueOf() { return '9' } }
  class NumPrimitive extends Number { [Symbol.toPrimitive](hint) { return hint === 'number' ? 11 : -1 } }
  class StrPrimitive extends String { [Symbol.toPrimitive](hint) { return hint } }
  class NumNaN extends Number { valueOf() { return NaN } }
  class Bool extends Boolean { valueOf() { return false } }
  class PlainNum extends Number {}
  class PlainStr extends String {}
  class JsonNum extends Num { toJSON(k) { return 'json:' + k } }
  const foreign = require('node:vm')
  const cases = [
    () => new Num(5),
    () => new Str('ab'),
    () => new NumString(5),
    () => new NumPrimitive(5),
    () => new StrPrimitive('ab'),
    () => new NumNaN(5),
    () => new Bool(true),
    () => new PlainNum(5),
    () => new PlainStr('ab'),
    () => new JsonNum(5),
    () => ({ toJSON() { return new Num(5) } }),
    () => ({ toJSON() { return Object.assign(new Date(0), { toJSON: null, n: new Num(5) }) } }),
    () => [new Num(5), new Str('abc')],
    () => foreign.runInNewContext('class N extends Number { valueOf() { return 12 } }; new N(5)'),
    () => Object.assign(Object.create(Number.prototype), { foo: 1 }),
  ]
  for (const make of cases) {
    for (const t of ['{{ x | dump }}', '{{ x | default("d") | dump }}']) {
      const want = expected.renderString(t, { x: make() })
      assert.equal(actual.renderString(t, { x: make() }), want, t + ' ' + make.toString())
      assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
    }
  }

  const result = async (e, t, make, asyncMode) => {
    let calls = 0
    class Lazy extends Number { valueOf() { calls++; return 40 + calls } }
    class ThrowStr extends String { toString() { calls++; throw new Error('coercion failed') } }
    const x = make(Lazy, ThrowStr)
    let value
    try {
      value = asyncMode ? await e.renderStringAsync(t, { x }) : e.renderString(t, { x })
      value = { ok: true, value }
    } catch (_) {
      value = { ok: false }
    }
    return { value, calls }
  }
  const lazyCases = [
    ['constant', (Lazy) => new Lazy(5)],
    ['{{ x | dump }}|{{ x | dump }}', (Lazy) => new Lazy(5)],
    ['{{ missing }}', (_, ThrowStr) => new ThrowStr('ab')],
    ['constant', (_, ThrowStr) => new ThrowStr('ab')],
    ['{{ x | dump }}', (_, ThrowStr) => new ThrowStr('ab')],
  ]
  for (const [t, make] of lazyCases) {
    const want = await result(expected, t, make, false)
    assert.deepEqual(await result(actual, t, make, false), want, t)
    assert.deepEqual(await result(actual, t, make, true), want, t + ' (async)')
  }
  // Preserve the underlying characters and length of subclassed strings.
  assert.equal(actual.renderString('{{ x.length }}:{{ x[0] }}', { x: new Str('ab') }),
    expected.renderString('{{ x.length }}:{{ x[0] }}', { x: new Str('ab') }))
})

test('nested renders during context conversion preserve outer serialization references', async () => {
  const expected = njEnv(false)
  const modes = [
    (e, t, c) => e.renderString(t, c),
    (e, t, c) => e.renderStringAsync(t, c),
  ]
  for (const outer of modes) {
    for (const nested of modes) {
      for (const failNested of [false, true]) {
        const make = (e) => ({
          x: { toJSON() { return { ok: 1 } } },
          get trigger() {
            const nestedCtx = { y: { toJSON() { return 2 } } }
            try {
              const p = nested(e, failNested ? '{{ y | failNested }}' : '{{ y | dump }}', nestedCtx)
              if (p && typeof p.catch === 'function') p.catch(() => {})
            } catch (_) {}
            return 1
          },
          get after() { return { toJSON() { return 3 } } },
        })
        const actual = rjEnv(false)
        for (const e of [actual, expected]) {
          e.addFilter('failNested', () => { throw new Error('nested failure') })
        }
        const t = '{{ x | dump }}|{{ after | dump }}'
        const want = expected.renderString(t, make(expected))
        assert.equal(await outer(actual, t, make(actual)), want)
      }
    }
  }
})

test('numeric coercion treats arrays with toJSON as ordinary arrays', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const wrapped = (items) => Object.assign(items, { toJSON() { return this.slice() } })
  const cases = [
    () => wrapped([2]),
    () => wrapped([]),
    () => wrapped([null]),
    () => wrapped(['3']),
    () => wrapped([[4]]),
    () => wrapped([1, 2]),
    () => wrapped([wrapped([5])]),
    () => [2],
  ]
  const templates = [
    '{{ x - 1 }}|{{ x * 2 }}|{{ -x }}|{{ +x }}',
    '{{ x / 2 }}|{{ x % 2 }}|{{ x ** 2 }}',
    '{{ x + 1 }}|{{ x + 1 | dump }}',
    '{{ x < 3 }}|{{ x >= 3 }}|{{ 3 > x }}',
    '{{ (x | default) - 1 }}|{{ obj.arr * 3 }}',
    '{{ x | dump }}',
  ]
  for (const make of cases) {
    for (const t of templates) {
      const x = make()
      const want = expected.renderString(t, { x, obj: { arr: x } })
      assert.equal(actual.renderString(t, { x, obj: { arr: x } }), want, t + ' ' + make.toString())
      assert.equal(await actual.renderStringAsync(t, { x, obj: { arr: x } }), want, t + ' (async)')
    }
  }
})

test('dump defers JSON coercion for direct Number and String instances', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const cases = [
    () => Object.assign(new Number(5), { [Symbol.toPrimitive]() { return 7 } }),
    () => Object.assign(new String('a'), { [Symbol.toPrimitive](h) { return h === 'string' ? 'serialized' : 'other' } }),
    () => Object.assign(new Number(5), { valueOf() { return '9' } }),
    () => new Number(0),
    () => new Number(NaN),
    () => new Number(Infinity),
    () => new String('abc'),
    () => new Boolean(false),
    () => ({ toJSON() { return Object.assign(new Number(5), { [Symbol.toPrimitive]() { return 8 } }) } }),
  ]
  for (const make of cases) {
    const t = '{{ x | dump }}|{{ x | default("d") | dump }}'
    const want = expected.renderString(t, { x: make() })
    assert.equal(actual.renderString(t, { x: make() }), want)
    assert.equal(await actual.renderStringAsync(t, { x: make() }), want)
  }
})

test('serialization-aware objects defer accessor properties until they are used', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const fill = (calls) => ({
    get a() { calls.push('a'); return calls.filter(c => c === 'a').length },
    toJSON() { calls.push('toJSON'); return this },
  })
  const stable = (calls) => Object.defineProperties({}, {
    a: { get() { calls.push('a'); return 3 }, enumerable: true },
    toJSON: { value() { return 0 }, enumerable: false },
  })
  const cases = [
    ['{{ x | dump }}', (calls) => ({ get ignored() { calls.push('ignored'); throw new Error('must not run') }, toJSON() { return 7 } })],
    ['{{ x | dump }}', fill],
    ['{{ x | default("d") | dump }}', fill],
    ['{{ outer.x | dump }}|{{ x | dump }}', fill],
    ['{{ x.a }}|{{ x["a"] }}', (calls) => ({ get a() { calls.push('a'); return 3 }, toJSON() { return 0 } })],
    ['{{ x.a.b }}', (calls) => ({ get a() { calls.push('a'); return { b: 3 } }, toJSON() { return 0 } })],
    ['{{ x.a | length }}', (calls) => ({ get a() { calls.push('a'); return 'abc' }, toJSON() { return 0 } })],
    ['{{ x | dictsort | dump }}', stable],
    ['{{ x | list | dump }}', stable],
    ['{% for k, v in x %}{{ k }}={{ v }};{% endfor %}', stable],
    ['{{ x | custom }}', stable],
    ['{{ x.child | dump }}|{{ x | dump }}', (calls) => ({ child: fill(calls), toJSON() { return 'outer' } })],
    ['{{ x | dump }}|{{ x[0] }}|{{ x }}', (calls) => {
      const a = [0, 2]
      Object.defineProperty(a, '0', { get() { calls.push('index'); return 1 }, enumerable: true })
      a.toJSON = () => 'array'
      return a
    }],
    ['{{ x | dump }}|{{ x.extra }}', (calls) => Object.defineProperty(new Date(0), 'extra', {
      get() { calls.push('date'); return 'd' }, enumerable: true,
    })],
    ['{{ x.inherited }}', (calls) => {
      const p = {}
      Object.defineProperty(p, 'inherited', { get() { calls.push('inherited'); return 4 }, enumerable: true })
      return Object.assign(Object.create(p), { toJSON() { return 0 } })
    }],
  ]
  for (const e of [actual, expected]) e.addFilter('custom', (v) => JSON.stringify(Object.keys(v).map(k => [k, v[k]])))

  const run = async (e, t, make, asyncMode) => {
    const calls = []
    try {
      const x = make(calls)
      const ctx = t.startsWith('{{ outer') ? { outer: { x }, x: { toJSON() { return 1 } } } : { x }
      const value = asyncMode ? await e.renderStringAsync(t, ctx) : e.renderString(t, ctx)
      return { value, calls: calls.length }
    } catch (_) {
      return { error: true, calls: calls.length }
    }
  }
  for (const [t, make] of cases) {
    const want = await run(expected, t, make, false)
    const sync = await run(actual, t, make, false)
    const asyncResult = await run(actual, t, make, true)
    assert.deepEqual(sync.value, want.value, t)
    assert.deepEqual(asyncResult.value, want.value, t + ' (async)')
  }

  // Replacement hooks must run before, and instead of, reading ignored accessors.
  for (const asyncMode of [false, true]) {
    for (const make of [
      (calls) => ({ get ignored() { calls.push('ignored'); throw new Error('must not run') }, toJSON() { calls.push('toJSON'); return 7 } }),
      fill,
    ]) {
      const want = await run(expected, '{{ x | dump }}', make, false)
      assert.deepEqual(await run(actual, '{{ x | dump }}', make, asyncMode), want)
    }
  }

  const throwing = () => ({ x: {
    get bad() { throw new Error('getter failed') },
    toJSON() { return 1 },
  } })
  assert.throws(() => expected.renderString('{{ x.bad }}', throwing()))
  assert.throws(() => actual.renderString('{{ x.bad }}', throwing()))
  await assert.rejects(async () => actual.renderStringAsync('{{ x.bad }}', throwing()))
})

test('length and selection filters preserve unread deferred properties', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const make = (calls) => Object.defineProperty(
    { get a() { calls.push('a'); throw new Error('unused') }, b: 2 },
    'toJSON',
    { value() { return 7 } },
  )
  const templates = [
    '{{ x | length }}',
    '{{ x | length | dump }}',
    '{{ [x] | length }}',
    '{{ [x] | first | dump }}',
    '{{ [x] | last | dump }}',
    '{{ [x] | reverse | dump }}',
    '{{ [x] | slice(1) | dump }}',
    '{{ arr | length }}',
  ]
  for (const t of templates) {
    const run = async (e, asyncMode) => {
      const calls = []
      const x = make(calls)
      const arr = [x]
      arr.toJSON = () => 1
      Object.defineProperty(arr, '1', { get() { calls.push('index'); return 3 }, enumerable: true })
      const ctx = { x, arr }
      const value = asyncMode ? await e.renderStringAsync(t, ctx) : e.renderString(t, ctx)
      return { value, calls }
    }
    const want = await run(expected, false)
    assert.deepEqual(await run(actual, false), want, t)
    assert.deepEqual(await run(actual, true), want, t + ' (async)')
  }
})

test('callback round-trips preserve custom serialization without exposing metadata', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  for (const e of [actual, expected]) {
    e.addFilter('identityRoundTrip', (v) => v)
    e.addFilter('secondRoundTrip', (v, w) => w)
    e.addFilter('jsonRoundTrip', (v) => JSON.stringify(v))
    e.addGlobal('identityGlobal', (v) => v)
    e.addFilter('wrapRoundTrip', (v) => [v])
  }
  const cases = [
    () => { class X { constructor() { this.a = 1 } toJSON() { return { b: 2 } } }; return new X() },
    () => Object.assign({ a: 1 }, { toJSON(k) { return 'key:' + k } }),
    () => Object.assign([1, 2], { toJSON() { return 'array' } }),
    () => ({ nested: [Object.assign({ a: 1 }, { toJSON() { return 3 } })] }),
    () => new Date(0),
    () => Object.assign(new Date(0), { toJSON: null, a: 1 }),
    () => Object.defineProperty(new Number(5), Symbol.toPrimitive, { value() { return 9 } }),
    () => { const o = { a: 1 }; Object.defineProperty(o, 'toJSON', { value() { return this } }); return o },
  ]
  for (const make of cases) {
    for (const t of [
      '{{ x | identityRoundTrip | dump }}',
      '{{ 0 | secondRoundTrip(x) | dump }}',
      '{{ identityGlobal(x) | dump }}',
      '{{ x | wrapRoundTrip | dump }}',
      '{{ x | identityRoundTrip | identityRoundTrip | dump }}',
    ]) {
      const want = expected.renderString(t, { x: make() })
      assert.equal(actual.renderString(t, { x: make() }), want, t)
      assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
    }
  }
  const x = cases[0]()
  assert.equal(actual.renderString('{{ x | jsonRoundTrip }}', { x }), expected.renderString('{{ x | jsonRoundTrip }}', { x }))
})

test('array slices resolve selected deferred elements', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const make = (calls) => {
    const arr = [false, true, 3]
    Object.defineProperty(arr, '0', { get() { calls.push(0); return false }, enumerable: true })
    Object.defineProperty(arr, '2', { get() { calls.push(2); return 3 }, enumerable: true })
    Object.defineProperty(arr, 'toJSON', { value() { return 7 } })
    return arr
  }
  const templates = [
    ['{% for v in arr[:] %}{% if v %}T{% else %}F{% endif %}{% endfor %}', [false, true, 3]],
    ['{% for v in holder.arr[:2] %}{% if v %}T{% else %}F{% endif %}{% endfor %}', [false, true]],
    ['{{ arr[1:] | dump }}', [true, 3]],
    ['{{ holder.arr[::-1] | dump }}', [3, true, false]],
    ['{% set y = arr[:1] %}{{ y | dump }}', [false]],
  ]
  for (const [t, sliced] of templates) {
    const reference = t
      .replaceAll('holder.arr[:2]', 'ref')
      .replaceAll('holder.arr[::-1]', 'ref')
      .replaceAll('arr[:]', 'ref')
      .replaceAll('arr[1:]', 'ref')
      .replaceAll('arr[:1]', 'ref')
    const want = expected.renderString(reference, { ref: sliced })
    assert.equal(actual.renderString(t, { arr: make([]), holder: { arr: make([]) } }), want, t)
    assert.equal(await actual.renderStringAsync(t, { arr: make([]), holder: { arr: make([]) } }), want, t + ' (async)')
  }
  const calls = []
  const want = expected.renderString('{{ arr | dump }}', { arr: [false] })
  assert.equal(actual.renderString('{{ arr[:1] | dump }}', { arr: make(calls) }), want)
  assert.deepEqual(calls, [0])
  calls.length = 0
  assert.equal(await actual.renderStringAsync('{{ arr[:1] | dump }}', { arr: make(calls) }), want)
  assert.deepEqual(calls, [0])

  for (const isAsync of [false, true]) {
    const arr = make([])
    Object.defineProperty(arr, '0', { get() { throw new Error('slice getter failed') }, enumerable: true })
    if (isAsync) await assert.rejects(actual.renderStringAsync('{{ arr[:] | dump }}', { arr }), /slice getter failed/)
    else assert.throws(() => actual.renderString('{{ arr[:] | dump }}', { arr }), /slice getter failed/)
  }
})

test('restored serialization hooks observe callback mutations', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  for (const e of [actual, expected]) {
    e.addFilter('mutateSerialized', (v) => { v.a = 2; return v })
    e.addFilter('deleteSerialized', (v) => { delete v.a; v.c = 3; return v })
    e.addFilter('nestedMutateSerialized', (v) => { v.nested.b = 4; v.list.push(3); return v })
    e.addFilter('jsonMutateSerialized', (v) => { v.a = 2; return JSON.stringify(v) })
  }
  const cases = [
    () => {
      class X {
        constructor() { this.a = 1; this.nested = { b: 1 }; this.list = [1, 2] }
        toJSON() { return { a: this.a, c: this.c, nested: this.nested, list: this.list } }
      }
      return new X()
    },
    () => {
      class X {
        #secret = 5
        constructor() { this.a = 1; this.nested = { b: 1 }; this.list = [1, 2] }
        toJSON() { return { secret: this.#secret, a: this.a, c: this.c, b: this.nested.b, list: this.list.join(',') } }
      }
      return new X()
    },
    () => {
      const arr = [1, 2]
      Object.defineProperty(arr, 'toJSON', { value() { return JSON.stringify(Array.from(this)) + ':' + this.a + ':' + this.c } })
      arr.a = 1
      arr.nested = { b: 1 }
      arr.list = [1, 2]
      return arr
    },
    () => Object.assign(new Date(0), {
      a: 1, nested: { b: 1 }, list: [1, 2],
      toJSON() { return { a: this.a, c: this.c, b: this.nested.b, list: this.list } },
    }),
  ]
  for (const make of cases) {
    for (const f of ['mutateSerialized', 'deleteSerialized', 'nestedMutateSerialized', 'jsonMutateSerialized']) {
      const t = '{{ x | ' + f + ' | dump }}'
      const want = expected.renderString(t, { x: make() })
      assert.equal(actual.renderString(t, { x: make() }), want, t)
      assert.equal(await actual.renderStringAsync(t, { x: make() }), want, t + ' (async)')
    }
  }
  const dates = []
  for (const e of [actual, expected]) {
    e.addFilter('moveDate', (v) => { v.setTime(86400000); return v })
  }
  for (const e of [expected, actual]) {
    const x = new Date(0)
    Object.defineProperty(x, 'toJSON', { value() { return this.getTime() } })
    dates.push(e.renderString('{{ x | moveDate | dump }}', { x }))
  }
  assert.equal(dates[1], dates[0])
})

test('string conversion filters skip unused deferred object properties', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const make = (calls) => Object.defineProperties({}, {
    ignored: { enumerable: true, get() { calls.push('ignored'); throw new Error('unused') } },
    toJSON: { value() { return 7 } },
  })
  for (const autoescape of [false, true]) {
    const a = rjEnv(autoescape)
    const e = njEnv(autoescape)
    for (const filter of ['string', 'escape', 'e', 'safe', 'forceescape', 'join']) {
      for (const t of [
        '{{ x | ' + filter + ' }}',
        '{{ x.child | ' + filter + ' }}',
        '{{ [x, x] | ' + filter + ' }}',
        '{{ arr | ' + filter + ' }}',
      ]) {
        const run = async (env, asyncMode) => {
          const calls = []
          const x = make(calls)
          const arr = [1]
          Object.defineProperty(arr, '1', { enumerable: true, get() { calls.push('index'); return x } })
          Object.defineProperty(arr, '2', { enumerable: true, get() { calls.push('undefined'); return undefined } })
          Object.defineProperty(arr, 'toJSON', { value() { return 8 } })
          const ctx = { x: t.includes('x.child') ? { child: x } : x, arr }
          try {
            const value = asyncMode ? await env.renderStringAsync(t, ctx) : env.renderString(t, ctx)
            return { value, calls }
          } catch (_) {
            return { error: true, calls }
          }
        }
        const want = await run(e, false)
        assert.deepEqual(await run(a, false), want, t)
        assert.deepEqual(await run(a, true), want, t + ' (async)')
      }
    }
  }
  for (const asyncMode of [false, true]) {
    const calls = []
    const arr = []
    Object.defineProperty(arr, '0', { enumerable: true, get() { calls.push(0); throw new Error('array string failed') } })
    Object.defineProperty(arr, 'toJSON', { value() { return 1 } })
    if (asyncMode) await assert.rejects(actual.renderStringAsync('{{ arr | string }}', { arr }), /array string failed/)
    else assert.throws(() => actual.renderString('{{ arr | string }}', { arr }), /array string failed/)
  }
})

test('ordinary user keys with the internal marker prefix are preserved', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  for (const e of [actual, expected]) {
    e.addFilter('identPrefix', (v) => v)
    e.addFilter('mutatePrefix', (v) => { v.added = 9; return v })
  }
  const templates = [
    '{{ x | dump }}',
    '{{ x | dump(2) }}',
    '{{ x | length }}',
    '{% for k, v in x %}{{ k }}={{ v }},{% endfor %}',
    '{{ x | dictsort | dump }}',
    '{{ x | list | dump }}',
    '{{ x | urlencode }}',
    '{{ x.__runjucks_user }}',
    '{{ x["__runjucks_undefined"] }}',
    '{{ x | identPrefix | dump }}',
    '{{ x | mutatePrefix | dump }}',
    '{{ nested | dump }}',
    '{{ nested | identPrefix | dump }}',
    '{% set y = { __runjucks_user: 3, a: 4 } %}{{ y | dump }}|{{ y | dictsort | dump }}',
  ]
  const make = () => ({
    x: {
      __runjucks_user: 1,
      a: 2,
      __runjucks_undefined: true,
      __runjucks_safe: 's',
      '__runjucks_u:x': 4,
    },
    nested: { o: { __runjucks_undefined: true }, arr: [{ __runjucks_safe: 's', __runjucks_user: 1 }] },
  })
  for (const t of templates) {
    const want = expected.renderString(t, make())
    assert.equal(actual.renderString(t, make()), want, t)
    assert.equal(await actual.renderStringAsync(t, make()), want, t + ' (async)')
  }
  const json = JSON.stringify(make())
  for (const t of ['{{ x | dump }}', '{{ nested | dump }}', '{{ x | dictsort | dump }}']) {
    const want = expected.renderString(t, JSON.parse(json))
    assert.equal(actual.renderStringFromJson(t, json), want, t + ' (json)')
  }
})

test('throwing toJSON accessors fail dump', async () => {
  const actual = rjEnv(false)
  const expected = njEnv(false)
  const makers = [
    () => Object.defineProperty({ a: 1 }, 'toJSON', { get() { throw new Error('bad hook') } }),
    () => ({ n: Object.defineProperty({ a: 1 }, 'toJSON', { get() { throw new Error('bad hook') } }) }),
    () => [Object.defineProperty({ a: 1 }, 'toJSON', { get() { throw new Error('bad hook') } })],
    () => ({ a: 1, toJSON() { throw new Error('bad call') } }),
  ]
  for (const make of makers) {
    for (const t of ['{{ x | dump }}', '{{ x | dump(2) }}']) {
      assert.throws(() => expected.renderString(t, { x: make() }))
      assert.throws(() => actual.renderString(t, { x: make() }), /bad (hook|call)/)
      await assert.rejects(actual.renderStringAsync(t, { x: make() }), /bad (hook|call)/)
    }
  }
})
