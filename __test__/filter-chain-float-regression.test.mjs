import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'

const require = createRequire(import.meta.url)
const nunjucks = require('nunjucks')
const runjucks = require('../index.js')

const context = {
  z: null,
  f: false,
  n: 3,
  o: { a: 1, missingChild: undefined },
  arr: [1, 2],
  s: ' Ab <b> ',
}

async function capture(fn) {
  try {
    return { output: String(await fn()) }
  } catch {
    return { error: true }
  }
}

async function assertMatches(template) {
  const expected = await capture(() => nunjucks.renderString(template, context))
  
  const actual = await capture(() => new runjucks.Environment().renderString(template, context))
  const actualAsync = await capture(() =>
    new runjucks.Environment().renderStringAsync(template, context),
  )
  assert.deepEqual(actual, expected, 'sync: ' + template)
  assert.deepEqual(actualAsync, expected, 'async: ' + template)
  return expected
}

test('fused filter chains validate each filter against its intermediate input', async () => {
  const filters = ['upper', 'lower', 'capitalize', 'title', 'trim', 'length']
  for (const input of ['missing', 'z', 'f', 'n', 'o.a', 'o.missingChild', 'arr', 's']) {
    for (const first of filters) {
      await assertMatches('{{ ' + input + ' | ' + first + ' }}')
      for (const second of filters) {
        const chain = input + ' | ' + first + ' | ' + second
        await assertMatches('{{ ' + chain + ' }}')
        await assertMatches('{% set q = ' + chain + ' %}{{ q }}')
      }
    }
  }

  for (const first of ['upper', 'lower', 'capitalize', 'title']) {
    assert.deepEqual(
      await assertMatches('{{ missing | ' + first + ' | trim }}'),
      { output: '' },
    )
  }
  assert.deepEqual(await assertMatches('{{ missing | trim }}'), { error: true })
  assert.deepEqual(await assertMatches('{{ missing | trim | upper }}'), { error: true })
  assert.deepEqual(await assertMatches('{{ n | upper | trim }}'), { error: true })
  await assertMatches('{{ "<b> x </b>" | safe | trim | upper }}')
  await assertMatches('{% set safe = "<b> x </b>" | safe %}{{ safe | trim | title }}')
})

test('float falls back to its default for NaN and preserves infinities', async () => {
  for (const expr of ['0 / 0', 'missing + 1', '1 / 0', '-1 / 0', '"NaN"', '"Infinity"']) {
    for (const filter of ['float', 'float(7)', 'float(null)', 'float(0)']) {
      await assertMatches('{{ (' + expr + ') | ' + filter + ' }}')
    }
  }
  assert.deepEqual(await assertMatches('{{ (0 / 0) | float(7) }}'), { output: '7' })
  assert.deepEqual(await assertMatches('{{ (1 / 0) | float(7) }}'), { output: 'Infinity' })
  assert.deepEqual(await assertMatches('{{ (-1 / 0) | float(7) }}'), { output: '-Infinity' })
})
