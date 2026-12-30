import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import runjucks from '../index.js'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')

function render(engine, template, context = {}, autoescape = true) {
  const env = new engine.Environment(null, { autoescape })
  if (engine === runjucks) env.setAutoescape(autoescape)
  try {
    return { output: env.renderString(template, { ...context }) }
  } catch {
    return { error: true }
  }
}

function check(template, context = {}, autoescape = true) {
  const expected = render(nunjucks, template, context, autoescape)
  const actual = render(runjucks, template, context, autoescape)
  assert.deepEqual(actual, expected, template)
  return expected
}

const bt = String.fromCharCode(96)
const dollar = '$'

test('nunjucks 3.2.4 is the reference implementation', () => {
  assert.equal(require('nunjucks/package.json').version, '3.2.4')
})

test('range parity: numeric arguments, directions, fractions, and boundaries', () => {
  const cases = [
    'range()', 'range(0)', 'range(1)', 'range(5)', 'range(-3)',
    'range(2, 6)', 'range(-4, -1)', 'range(-2, 3)', 'range(3, 3)',
    'range(5, 2)', 'range(5, 0, -1)', 'range(5, -3, -2)',
    'range(1, 5, -1)', 'range(1, 1, -1)',
    'range(0, 4, 0)', 'range(4, 0, 0)', 'range(0, 4, -0)',
    'range(0.5, 3, 0.75)', 'range(2, -1, -0.5)', 'range(2.5)',
    'range(1, 10, 20)', 'range(1, 4, 1, 99)', 'range(3, missing, 5)',
    'range(0, 3, none)', 'range(0, 3, missing)', 'range(3, none)',
  ]
  for (const c of cases) check('{{ ' + c + ' | dump }}')
})

test('range parity: JavaScript coercion of nonnumeric arguments', () => {
  const values = [
    null, '', '0', '3', '2.5', '-2', ' 2 ', '0x2', 'abc',
    true, false, [], [2], [1, 2], {}, [null],
  ]
  for (const a of values) check('{{ range(a) | dump }}', { a })
  for (const b of [null, '3', 'abc', true, false, [], [3], {}]) {
    check('{{ range(-1, b) | dump }}', { b })
  }
  for (const c of [null, '', '0', '1', '-1', '3x', true, false, [2]]) {
    check('{{ range(0, 4, c) | dump }}', { c })
  }
  check('{{ range(start, 10, 3) | dump }}', { start: '8' })
  check('{{ range(false, 3) | dump }}')
  check('{{ range(none, 3) | dump }}')
  // Compute non-finite values in the template, independently of context conversion.
  for (const a of ['(0 / 0)', '(1 / 0)', '((0 - 1) / 0)']) {
    if (a !== '((0 - 1) / 0)') check('{{ range(0, ' + a + ', -1) | dump }}')
    check('{{ range(0, 3, ' + a + ') | dump }}')
  }
  check('{{ range(undefinedValue, 2) | dump }}', { undefinedValue: undefined })
})

test('range parity: large ranges and infinite range errors', () => {
  check('{{ range(1000) | length }}')
  check('{{ range(10000, 0, -3) | join(",") }}')
  check('{% set xs = range(2000) %}{{ xs[0] }},{{ xs[1999] }}')
  // Terminate infinite or non-progressing ranges with an error instead of exhausting memory.
  for (const c of [
    'range(1 / 0)', 'range(0, 1 / 0)', 'range(0, (0 - 1) / 0, -1)',
    'range(9007199254740992, 9007199254740996)',
  ]) {
    assert.deepEqual(render(runjucks, '{{ ' + c + ' }}'), { error: true }, c)
  }
})

test('cycler parity: next, current, reset, and mixed values', () => {
  const constructors = [
    'cycler()', 'cycler("only")', 'cycler("a", "b")',
    'cycler(0, false, none, missing, "", [1, 2], {"x": "y"}, "<b>")',
    'cycler(1,2,3,4,5,6,7,8,9,10)',
  ]
  for (const ctor of constructors) {
    check(
      '{% set c = ' + ctor + ' %}' +
      '[{{ c.current | dump }}]' +
      '{% for i in range(12) %}({{ c.next() | dump }}={{ c.current | dump }}){% endfor %}' +
      '[{{ c.reset() | dump }}][{{ c.current | dump }}][{{ c.next() | dump }}]',
    )
  }
  const templates = [
    '{% set c=cycler("a","b") %}{% set d=c %}{{ c.next() }}{{ d.next() }}{{ d.reset() }}{{ c.next() }}',
    '{% set c=cycler("a","b") %}{{ c.next(1) }}{{ c.reset(2) }}{{ c.current }}{{ c.next() }}',
    '{% set a=cycler(1,2) %}{% set b=cycler("x","y") %}{% for i in range(4) %}{{ a.next() }}{{ b.next() }}{{ a.current }}{% endfor %}',
    '{% set c=cycler("Odd","Even") %}{{ c.next() }}{{ c.current | lower }}|{{ c.current | replace("O", "X") }}|{{ c["current"] }}|{{ c.current == "Odd" }}',
    '{% set box=[cycler({"name":"Ada"})] %}{{ box[0].next() }}{{ box[0].current.name }}',
    '{% set box={"c": cycler("x")} %}{{ box.c.next() }}{{ box.c.current }}{{ box["c"]["current"] }}',
    '{% set c=cycler() %}{{ c.current is none }}{{ c.current is defined }}{{ c.next() is undefined }}{{ c.current is undefined }}',
    '{% set c=cycler("<i>"|safe, "<b>") %}{{ c.next() }}{{ c.current }}{{ c.next() }}{{ c.current }}',
    '{% macro m(c) %}{{ c.next() }}:{{ c.current }}{% endmacro %}{% set c=cycler(1,2) %}{{ m(c) }}{{ m(c) }}',
    '{% set c=cycler(1,2) %}{{ c is callable }}',
  ]
  for (const t of templates) check(t)
})

test('joiner parity: defaults, custom separators, and autoescaping', () => {
  const separators = [
    undefined, null, '', ', ', ' | ', 0, false, 7, true, [], [1, 2], {}, '<&>',
  ]
  for (const autoescape of [true, false]) {
    for (const sep of separators) {
      const template = '{% set j=joiner(sep) %}{% for x in [1,2,3] %}{{ j() }}{{ x }}{% endfor %}'
      check(template, { sep }, autoescape)
    }
    check('{% set j=joiner() %}{{ j() }}|{{ j() }}|{{ j() }}', {}, autoescape)
    check('{% set j=joiner("<br>"|safe) %}{{ j() }}|{{ j() }}', {}, autoescape)
    check('{{ "<br>"|safe }}', {}, autoescape)
  }
  for (const t of [
    '{% set j=joiner(";") %}{{ j() }}{{ joiner("!")() }}{{ j() }}',
    '{% set j=joiner(";", "ignored") %}{% set k=j %}{{ j(1) }}{{ k(2) }}{{ j() }}',
    '{{ joiner("-")() }}',
    '{% set xs=[joiner(":")] %}{{ xs[0]() }}{{ xs[0]() }}',
    '{% set a=joiner() %}{% set b=joiner() %}{{ a() }}{{ b() }}{{ a() }}{{ b() }}',
    '{% set j=joiner() %}{{ j is callable }}',
  ]) check(t)
})

const regexCases = [
  ['fox', '', ['fox', 'the fox', 'FOX', '']],
  ['fox', 'i', ['FOX', 'Fox', 'f0x']],
  ['^b.$', 'm', ['a\nbc\nd', 'a\rbc\rd', 'a\u2028bc', 'abc']],
  ['b$', '', ['ab', 'ab\n', 'ab\r']],
  ['^$', '', ['', '\n']],
  ['a.b', '', ['a\nb', 'a\rb', 'a\u2028b', 'axb']],
  ['a\\/b', '', ['a/b', 'a\\/b', 'ab']],
  ['[\\/\\-]', '', ['/', '-', 'x']],
  ['\\\\', '', ['\\', '/']],
  ['\\d+', '', ['123', '٣', 'abc']],
  ['\\D', '', ['123', '٣']],
  ['\\w+', '', ['é', '_a', '日本']],
  ['\\W', '', ['é', 'a']],
  ['\\s', '', ['\uFEFF', '\u0085', '\n', '\u00a0', 'x']],
  ['\\S+', '', ['\uFEFF', 'abc']],
  ['\\bcat\\b', 'i', ['cat', 'CATS', 'a cat!', 'é cat']],
  ['(?<=\\$)\\d+', '', ['$42', '42', '$x']],
  ['(?<!\\$)\\b\\d+', '', ['$42', ' 42']],
  ['foo(?=bar)', '', ['foobar', 'foobaz']],
  ['foo(?!bar)', '', ['foobar', 'foobaz']],
  ['(["\'])(.*?)\\1', '', ['"hi"', "'hi'", '"hi\'' ]],
  ['(?<word>[a-z]+)-\\k<word>', '', ['go-go', 'go-to']],
  ['\\x41\\u0042\\n\\t', '', ['AB\n\t', 'AB']],
  ['\\cA', '', ['\u0001', 'A']],
  ['[\\b]', '', ['\b', 'b']],
  ['\\0', '', ['\u0000', '0']],
  ['[]', '', ['', 'a']],
  ['[^]', '', ['', '\n']],
  ['[[]', '', ['[', ']']],
  ['[a&&b]', '', ['&', 'a', 'c']],
  ['[a--b]', '', ['-', 'a']],
  ['a{', '', ['a{', 'aa']],
  ['a}', '', ['a}', 'a']],
  ['a{,2}', '', ['a{,2}', 'a']],
  ['\\-', '', ['-', 'x']],
  ['\\8', '', ['8', '']],
  ['k', 'i', ['K', 'K']],
  ['^.$', '', ['😀', 'a', 'ab']],
  ['😀', '', ['x😀', 'x']],
  ['', '', ['', 'anything']],
  ['a', 'y', ['a', 'ba']],
  ['a', 'gy', ['aa', 'ba']],
  ['(', '', ['(']],
  [')', '', [')']],
  ['[', '', ['[']],
  ['[z-a]', '', ['z']],
  ['a{3,2}', '', ['aaa']],
  ['a**', '', ['a']],
  ['*', '', ['*']],
  ['(?P<x>a)', '', ['a']],
]
for(const p of ['g','i','m','y','gi','ig','my','gimy']) {
  regexCases.push(['abc', p, ['abc','ABC','xabc']])
}

test('regex parity: literal matching, flags, escapes, and syntax', () => {
  for (const [pattern, flags, inputs] of regexCases) {
    for (const input of inputs) {
      check('{% if r/' + pattern + '/' + flags + '.test(input) %}yes{% else %}no{% endif %}', { input })
    }
  }
})

test('regex parity: invalid and unsupported literal flags fail at parse time', () => {
  for (const flags of ['gg', 'ii', 'mm', 'yy', 'gigi', 'x', 'I', 's', 'u', 'd', 'v', 'gs', 'iu']) {
    for (const template of [
      '{{ r/a/' + flags + ' }}',
      '{{ r/a/' + flags + '.test("a") }}',
      '{% if false %}{{ r/a/' + flags + ' }}{% endif %}',
    ]) {
      assert.deepEqual(check(template), { error: true }, template)
    }
  }
  for (const pattern of ['(', '[', '\\', '*']) {
    assert.deepEqual(check('{% if false %}{{ r/' + pattern + '/ }}{% endif %}'), { error: true })
  }
})

test('regex parity: rendering and properties', () => {
  for (const literal of ['r/a/', 'r//', 'r//gi', 'r/a/ymig', 'r/a\\/b/i', 'r/[a-z]/']) {
    // Nunjucks also escapes backslashes; that is independent of regex rendering.
    check('{{ ' + literal + ' }}', {}, !literal.includes('\\'))
    check(
      '{% set x=' + literal + ' %}' +
      '{{ x.source }}|{{ x["source"] }}|{{ x.flags }}|{{ x.global }}|{{ x.ignoreCase }}|' +
      '{{ x.multiline }}|{{ x.sticky }}|{{ x.lastIndex }}|{{ x.dotAll }}|{{ x.unicode }}',
      {}, !literal.includes('\\'),
    )
  }
})

test('regex parity: global and sticky .test() share lastIndex across aliases', () => {
  for (const flags of ['', 'i', 'g', 'y', 'gy', 'ig']) {
    for (const pattern of ['a', '', 'a*', '^a', 'aa|b', 'z']) {
      for (const input of ['', 'aab', 'baa', '😀a', 'AAa']) {
        check(
          '{% set x=r/' + pattern + '/' + flags + ' %}{% set alias=x %}' +
          '{% for i in range(6) %}{{ alias.test(input) }}:{{ x.lastIndex }};{% endfor %}',
          { input },
        )
      }
    }
  }
  check('{% for i in range(4) %}{{ r/a/g.test("aa") }},{{ r/a/y.test("aa") }};{% endfor %}')
  check('{% set xs=[r/a/g] %}{{ xs[0].test("aa") }}{{ xs[0]["lastIndex"] }}{{ xs[0].test("aa") }}{{ xs[0].lastIndex | default(9) }}')
  check('{% set x=r/a/g %}{{ x.test("aa") }}{{ x.test(other) }}{{ x.lastIndex }}', { other: 'zza' })
})

test('regex parity: .test() converts arguments to JavaScript strings', () => {
  const patterns = ['^undefined$', '^null$', '^123$', '^true$', '^1,2$', '^\\[object Object\\]$']
  const values = [undefined, null, 123, true, [1, 2], {}, '123']
  for (const pattern of patterns) {
    check('{{ r/' + pattern + '/.test() }}')
    for (const value of values) check('{{ r/' + pattern + '/.test(value) }}', { value })
  }
  check('{{ r/a/.test("a", "b") }}')
});

test('regex parity: replacement substitutions and global versus first match', () => {
  const replacements = [
    '', 'X', dollar + '1', dollar + '2' + dollar + '1', dollar + '&',
    dollar + dollar, dollar + dollar + '1', dollar + bt, dollar + "'",
    dollar + '0', dollar + '00', dollar + '01', dollar + '02', dollar + '10',
    dollar + '12', dollar + '99', dollar + '3', dollar + '<word>',
    dollar + '<missing>', dollar + '<word', dollar + '<>', dollar,
    dollar + 'x', '<b>' + dollar + '&</b>',
  ]
  for (const flags of ['', 'g', 'i', 'gi', 'y', 'gy']) {
    for (const replacement of replacements) {
      for (const input of ['a1 a2', 'za1-a A3', '']) {
        check('{{ input | replace(r/(?<word>a)([0-9])?/FLAGS, replacement) }}'.replace('FLAGS', flags), { input, replacement })
      }
    }
  }
  check('{{ "ab" | replace(r/a/, replacement) }}', { replacement: dollar + '<x>' })
  const groups = '(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)'
  check('{{ "abcdefghijk" | replace(r/' + groups + '/, replacement) }}', {
    replacement: [10, 11, 12, 1].map(n => dollar + n).join('-'),
  })
  // Duplicate named capture groups are an ES2025 feature; older Node versions reject them.
  const duplicate = '{{ "b" | replace(r/(?<x>a)|(?<x>b)/g, replacement) }}'
  let supportsDuplicateNames = true
  try {
    new RegExp('(?<x>a)|(?<x>b)')
  } catch {
    supportsDuplicateNames = false
  }
  if (supportsDuplicateNames) {
    check(duplicate, { replacement: dollar + '<x>' })
  } else {
    assert.deepEqual(render(runjucks, duplicate, { replacement: dollar + '<x>' }), { output: 'b' })
  }
})

test('regex parity: empty matches, sticky replacement, and ignored count', () => {
  for (const [pattern, flags] of [
    ['', ''], ['', 'g'], ['', 'y'], ['', 'gy'],
    ['a*', 'g'], ['a*', 'gy'], ['^', 'gm'], ['$', 'm'],
    ['a', 'y'], ['a', 'gy'], ['a', 'g'], ['.', 'g'],
  ]) {
    for (const input of ['', 'aa', 'baa', '😀a']) {
      const template = '{{ input | replace(r/' + pattern + '/' + flags + ', "_") }}'
      const expected = render(nunjucks, template, { input })
      if ('output' in expected && expected.output && /[\uD800-\uDFFF]/.test(
        expected.output.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, '')
      )) {
        // Rust strings cannot contain the unpaired UTF-16 surrogates JavaScript returns.
        // Keep UTF-16 match positions and represent those halves with U+FFFD.
        const normalized = expected.output.replace(
          /[\uD800-\uDBFF][\uDC00-\uDFFF]|[\uD800-\uDFFF]/g,
          unit => unit.length === 2 ? unit : '\uFFFD',
        )
        assert.deepEqual(render(runjucks, template, { input }), { output: normalized }, template)
      } else {
        check(template, { input })
      }
    }
  }
  for (const count of [0, 1, 2, -1]) {
    check('{{ "aaa" | replace(r/a/g, "b", count) }}', { count })
    check('{{ "aaa" | replace(r/a/, "b", count) }}', { count })
  }
})

test('regex parity: replacement updates lastIndex', () => {
  for (const flags of ['', 'g', 'y', 'gy']) {
    check(
      '{% set x=r/a/' + flags + ' %}{% set alias=x %}' +
      '{{ x.test("aaa") }}|{{ x.lastIndex }}|' +
      '{{ input | replace(alias, "_") }}|{{ x.lastIndex }}|' +
      '{{ input | replace(x, input and "-") }}|{{ x.lastIndex }}',
      { input: 'aaa' },
    )
    check(
      '{% set x=r/a/' + flags + ' %}' +
      '{{ x.test("aaa") }}|' +
      '{{ ("aaa") | replace(x, "_") }}|' +
      '{{ x.lastIndex }}|' +
      '{{ other | replace(x, "_") }}|' +
      '{{ x.lastIndex }}',
      { other: 'zzz' },
    )
  }
})

test('regex parity: replacement input and replacement value conversion', () => {
  for (const input of ['aaa', 111, null, true, ['a'], {}, undefined]) {
    check('{{ input | replace(r/a/g, "x") }}', { input })
  }
  for (const replacement of [undefined, null, 0, false, 3, [1, 2], {}]) {
    check('{{ "aa" | replace(r/a/g, replacement) }}', { replacement })
  }
  check('{{ "aa" | replace(r/a/) }}')
  check('{{ "<a>" | safe | replace(r/a/, "<b>") }}')
  check('{{ "a" | replace(r/a/, "<b>" | safe) }}')
})

test('synchronous and asynchronous rendering agree for globals and regexes', async () => {
  const templates = [
    '{{ range("2") | dump }}',
    '{% set c=cycler("a","b",none) %}{{ c.next() }}{{ c.current }}{{ c.reset() }}{{ c.current | dump }}{{ c.next() }}{{ c["current"] }}',
    '{% set c=cycler() %}{{ c.next() | dump }}',
    '{% set j=joiner([]) %}{{ j() }}{{ j() }}{{ joiner()() }}',
    '{% set j=joiner("<b>"|safe) %}{{ j() }}{{ j() }}',
    '{% set x=r/(a)/g %}{% for i in range(3) %}{{ x.test("aa") }}:{{ x.lastIndex }};{% endfor %}',
    '{% set x=r/a/y %}{{ x.test("ba") }}{{ "aa" | replace(x, "$&") }}{{ x.lastIndex }}',
    '{{ "a1a2" | replace(r/a([0-9])/g, "$1$&") }}',
    '{{ r/(/ }}',
    '{{ r/a/gg }}',
  ]
  const env = new runjucks.Environment(null, { autoescape: true })
  for (const template of templates) {
    const expected = render(nunjucks, template)
    let actual
    try {
      actual = { output: await env.renderStringAsync(template, {}) }
    } catch {
      actual = { error: true }
    }
    assert.deepEqual(actual, expected, template)
  }
})

test('cycler parity: filters on nested current properties', () => {
  const init = '{% set box={"c": cycler(data)} %}{{ box.c.next() | length }}'
  for (const t of [
    '{{ box.c.current.n | replace("x", "z") }}',
    '{{ box.c.current.deep.m | replace(a, "z") }}',
    '{{ box.c.current.missing.m | dump }}',
    '{{ box.c.current.n | upper }}',
  ]) check(init + t, { a: 'y', data: { n: 'x', deep: { m: 'y' } } })
})

test('filter inputs are captured before arguments mutate cyclers or regexes', async () => {
  const env = new runjucks.Environment()
  for (const template of [
    "{% set c=cycler(\"a\",\"b\") %}{{ c.next() }}{{ c.current | replace(c.next(), \"X\") }}",
    "{% set c=cycler(\"a\",\"b\") %}{{ c.next() }}{{ c.current | replace(from=c.next(), to=\"X\") }}",
    "{% set box={\"r\":r/a/g} %}{{ box.r.test(\"aa\") }}{{ box.r.lastIndex | round(box.r.test(\"z\") and 1 or 0) }}|{{ box.r.lastIndex }}"
  ]) {
    const expected = check(template)
    assert.deepEqual({ output: await env.renderStringAsync(template, {}) }, expected, template)
  }
})

test('range limits cumulative memory used by growing string values', () => {
  for (const expression of ['range("1", "2")', 'range("1", "2", "11")']) {
    assert.deepEqual(render(runjucks, '{{ ' + expression + ' }}'), { error: true }, expression)
  }
  check('{{ range("0", 3) | dump }}')
})

test('joiners stored under method-like property names are callable', async () => {
  const env = new runjucks.Environment()
  for (const template of ["{% set box={\"next\":joiner(\";\")} %}{{ box.next() }}a{{ box.next() }}b","{% set box={\"reset\":joiner(\"|\")} %}{{ box.reset(ignored=1) }}a{{ box.reset() }}b","{% set box={\"test\":joiner(\":\")} %}{{ box.test() }}a{{ box.test() }}b","{% set c=cycler({\"next\":joiner(\"-\")}) %}{{ c.next() | length }}{{ c.current.next() }}a{{ c.current.next() }}b"]) {
    const expected = check(template)
    assert.deepEqual({ output: await env.renderStringAsync(template, {}) }, expected, template)
  }
})
