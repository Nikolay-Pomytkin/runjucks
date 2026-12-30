import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

function describe(env, x) {
  const escaped = env.getTest('escaped')(x)
  let value = null
  if (escaped) value = { val: x.val }
  else if (x !== undefined) value = JSON.parse(JSON.stringify(x))
  return {
    escaped,
    value,
    rendered: env.renderString('{{ x }}', x === undefined ? {} : { x }),
    undefined: x === undefined,
  }
}

test('retrieved builtin filters distinguish SafeStrings from ordinary objects', () => {
  const plain = { val: '<script>alert(1)</script>', length: 25 }
  const cases = [
    ['first', [[plain]]],
    ['last', [[plain]]],
    ['default', [plain, 'fallback']],
    ['default', [undefined, plain]],
    ['d', [plain, {}]],
    ['safe', ['<b>']],
    ['escape', ['<script>']],
    ['e', ['<script>']],
    ['forceescape', ['<script>']],
    ['default', [undefined]],
    ['first', [[null]]],
    ['abs', [-2]],
    ['list', ['ab']],
  ]
  const n = new nunjucks.Environment(null)
  const r = new runjucks.Environment(null)
  for (const [name, args] of cases) {
    assert.deepEqual(
      describe(r, r.getFilter(name)(...args)),
      describe(n, n.getFilter(name)(...args)),
      name,
    )
  }
  for (const env of [n, r]) {
    const x = env.getFilter('first')([plain])
    assert.equal(env.renderString('{{ x.val }}', { x }), '&lt;script&gt;alert(1)&lt;/script&gt;')
  }
})

test('imported macros retain their defining paths when relative lookup names repeat', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rj-macro-paths-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  const write = (name, content) => {
    const file = path.join(dir, name)
    fs.mkdirSync(path.dirname(file), { recursive: true })
    fs.writeFileSync(file, content)
  }
  const macros = [
    '{% macro f() %}{% include "./child" %}{% endmacro %}',
    '{% macro nested() %}{% macro inner() %}{% include "./child" %}{% endmacro %}{{ inner() }}{% endmacro %}',
    '{% macro wrap() %}{{ caller() }}{% endmacro %}',
    '{% macro c() %}{% call wrap() %}{% include "./child" %}{% endcall %}{% endmacro %}',
    '{% macro block() %}{% block b %}{% include "./child" %}{% endblock %}{% endmacro %}',
    '{% macro other() %}{% include "sub/direct" %}/{% include "./child" %}{% endmacro %}',
  ].join('')
  write('m', macros)
  write('sub/m', macros)
  write('sub/direct', '{% include "./child" %}')
  write('child', 'ROOT')
  write('sub/child', 'SUB')
  write('sub/main', '{% import "./m" as b %}{{ b.f() }}')
  write('sub/caller', '{% macro go(a) %}{% import "./m" as b %}[{{ b.f() }},{{ a.f() }},{{ b.f() }}]{% endmacro %}')
  const cases = [
    ['{% import "./m" as a %}{% include "sub/main" %}|{{ a.f() }}', 'SUB|ROOT'],
    ['{% from "./m" import f %}{% include "sub/main" %}|{{ f() }}', 'SUB|ROOT'],
    ['{% import dyn as a %}{% include "sub/main" %}|{{ a.f() }}', 'SUB|ROOT'],
    ['{% import "./m" as a %}{% include "sub/main" %}|{{ a.nested() }}|{{ a.c() }}|{{ a.block() }}', 'SUB|ROOT|ROOT|ROOT'],
    ['{% import "./m" as a %}{% include "sub/main" %}|{{ a.other() }}', 'SUB|SUB/ROOT'],
    ['{% import "./m" as a %}{% import "sub/caller" as c %}{{ c.go(a) }}', '[SUB,ROOT,SUB]'],
  ]
  const callback = (env) => new Promise((resolve, reject) => {
    env.render('main', { dyn: './m' }, (err, result) => err ? reject(err) : resolve(result))
  })
  for (const noCache of [false, true]) {
    for (const [src, expected] of cases) {
      write('main', src)
      const make = (lib) => new lib.Environment(new lib.FileSystemLoader(dir, { noCache }))
      const n = make(nunjucks)
      const r = make(runjucks)
      assert.equal(n.render('main', { dyn: './m' }), expected, 'Nunjucks: ' + src)
      assert.equal(r.render('main', { dyn: './m' }), expected, src)
      assert.equal(await r.getTemplate('main').renderAsync({ dyn: './m' }), expected, 'async: ' + src)
      assert.equal(await callback(n), expected, 'Nunjucks callback: ' + src)
      assert.equal(await callback(r), expected, 'callback: ' + src)
    }
  }
})
