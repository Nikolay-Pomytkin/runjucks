/**
 * Ported from vendored `nunjucks/tests/tests.js` (Mocha → `node:test`).
 * Skipped cases: `sameas` object identity across distinct bindings (JSON boundary).
 * Callable case uses `addGlobal` because NAPI context is JSON-shaped (functions use P1 globals).
 */
import test from 'node:test'

import {
  assert,
  assertRendered,
  createUpstreamEnvironment,
  renderUpstream,
} from './upstream-harness.mjs'

test.describe('upstream nunjucks/tests/tests.js (ported)', () => {
  test('callable should detect callability (via addGlobal; context is JSON-only in NAPI)', () => {
    const env = createUpstreamEnvironment()
    env.addGlobal('foo', () => '!!!')
    env.addGlobal('bar', '!!!')
    assertRendered(assert, renderUpstream(env, '{{ foo is callable }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ bar is not callable }}', {}), 'true')
  })

  test('filter names are not callable or defined values in Nunjucks 3.x', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ upper is callable }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ upper is defined }}', {}), 'false')
  })

  test('defined should detect definedness', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ foo is defined }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ foo is not defined }}', {}), 'true')
    assertRendered(
      assert,
      renderUpstream(env, '{{ foo is defined }}', { foo: null }),
      'true',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ foo is not defined }}', { foo: null }),
      'false',
    )
  })

  test('should support "is defined" in {% if %} expressions', () => {
    const env = createUpstreamEnvironment()
    assertRendered(
      assert,
      renderUpstream(
        env,
        '{% if foo is defined %}defined{% else %}undefined{% endif %}',
        {},
      ),
      'undefined',
    )
    assertRendered(
      assert,
      renderUpstream(
        env,
        '{% if foo is defined %}defined{% else %}undefined{% endif %}',
        { foo: null },
      ),
      'defined',
    )
  })

  test('should support "is not defined" in {% if %} expressions', () => {
    const env = createUpstreamEnvironment()
    assertRendered(
      assert,
      renderUpstream(
        env,
        '{% if foo is not defined %}undefined{% else %}defined{% endif %}',
        {},
      ),
      'undefined',
    )
    assertRendered(
      assert,
      renderUpstream(
        env,
        '{% if foo is not defined %}undefined{% else %}defined{% endif %}',
        { foo: null },
      ),
      'defined',
    )
  })

  test('undefined should detect undefinedness', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ foo is undefined }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ foo is not undefined }}', {}), 'false')
    assertRendered(
      assert,
      renderUpstream(env, '{{ foo is undefined }}', { foo: null }),
      'false',
    )
  })

  test('none/null should detect strictly null values', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ null is null }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ none is none }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ none is null }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ foo is null }}', {}), 'false')
    assertRendered(
      assert,
      renderUpstream(env, '{{ foo is not null }}', { foo: null }),
      'false',
    )
  })

  test('divisibleby should detect divisibility', () => {
    const env = createUpstreamEnvironment()
    // Nunjucks coerces string operands with JS ToNumber (Runjucks matches).
    assertRendered(assert, renderUpstream(env, '{{ 6 is divisibleby(3) }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ 3 is not divisibleby(2) }}', {}), 'true')
  })

  test('escaped should test whether or not something is escaped', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "foo" is escaped }}', {}), 'false')
    assertRendered(
      assert,
      renderUpstream(env, '{{ "foo" | escape is escaped }}', {}),
      'true',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ "foo" | safe is escaped }}', {}),
      'true',
    )
  })

  test('even should detect whether or not a number is even', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ 5 is even }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ 4 is not even }}', {}), 'false')
  })

  test('odd should detect whether or not a number is odd', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ 5 is odd }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ 4 is not odd }}', {}), 'true')
  })

  test('mapping should detect Maps or hashes (JSON objects; Map is not JSON-shaped)', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ {} is mapping }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ [] is mapping }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ "str" is mapping }}', {}), 'false')
  })

  test('falsy should detect whether or not a value is falsy', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ 0 is falsy }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ "pancakes" is not falsy }}', {}), 'true')
  })

  test('truthy should detect whether or not a value is truthy', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ null is truthy }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ "pancakes" is not truthy }}', {}), 'false')
  })

  test('greaterthan / ge / lessthan / le / ne', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ 2 is greaterthan(1) }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ 1 is gt(2) }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ 2 is ge(2) }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ 1 is lessthan(2) }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ 2 is lt(1) }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ 2 is le(2) }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ 2 is ne(2) }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ 2 is ne(3) }}', {}), 'true')
  })

  test('iterable', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ [] is iterable }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ "str" is iterable }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ {} is iterable }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ 1 is iterable }}', {}), 'false')
  })

  test('number should detect whether a value is numeric', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ 5 is number }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ "42" is number }}', {}), 'false')
  })

  test('string should detect whether a value is a string', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ 5 is string }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ "42" is string }}', {}), 'true')
  })

  test('equalto should detect value equality', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ 1 is equalto(2) }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ 2 is not equalto(2) }}', {}), 'false')
  })

  test.skip(
    'sameas should alias to equalto for same object reference (Runjucks: distinct objects compare false — NUNJUCKS_PARITY)',
    () => {},
  )

  test('lower should detect whether or not a string is lowercased', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "foobar" is lower }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ "Foobar" is lower }}', {}), 'false')
  })

  test('upper should detect whether or not a string is uppercased', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "FOOBAR" is upper }}', {}), 'true')
    assertRendered(assert, renderUpstream(env, '{{ "Foobar" is upper }}', {}), 'false')
  })
})
