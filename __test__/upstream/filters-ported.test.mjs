/**
 * Cherry-picked from vendored `nunjucks/tests/filters.js` (sync `equal()` only).
 * Skips: async filters, `r.markSafe` / complex runtime objects, `lib.repeat`-sized `center`,
 * cases requiring `toString` on plain objects for escape.
 */
import test from 'node:test'

import {
  assert,
  assertRendered,
  createUpstreamEnvironment,
  renderUpstream,
} from './upstream-harness.mjs'

test.describe('upstream nunjucks/tests/filters.js (cherry-picked)', () => {
  test('abs', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ -3|abs }}', {}), '3')
    assertRendered(assert, renderUpstream(env, '{{ -3.456|abs }}', {}), '3.456')
  })

  test('batch', () => {
    const env = createUpstreamEnvironment()
    const tpl = [
      '{% for a in [1,2,3,4,5,6]|batch(2) %}',
      '-{% for b in a %}',
      '{{ b }}',
      '{% endfor %}-',
      '{% endfor %}',
    ].join('')
    assertRendered(assert, renderUpstream(env, tpl, {}), '-12--34--56-')
  })

  test('capitalize (string / null / missing)', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "foo" | capitalize }}', {}), 'Foo')
    assertRendered(assert, renderUpstream(env, '{{ undefined | capitalize }}', {}), '')
    assertRendered(assert, renderUpstream(env, '{{ null | capitalize }}', {}), '')
    assertRendered(assert, renderUpstream(env, '{{ nothing | capitalize }}', {}), '')
  })

  test('default', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ undefined | default("foo") }}', {}), 'foo')
    assertRendered(
      assert,
      renderUpstream(env, '{{ bar | default("foo") }}', { bar: null }),
      '',
    )
    assertRendered(assert, renderUpstream(env, '{{ false | default("foo") }}', {}), 'false')
    assertRendered(assert, renderUpstream(env, '{{ false | default("foo", true) }}', {}), 'foo')
    assertRendered(assert, renderUpstream(env, '{{ bar | default("foo") }}', {}), 'foo')
    assertRendered(assert, renderUpstream(env, '{{ "bar" | default("foo") }}', {}), 'bar')
  })

  test('dictsort (by key, default)', () => {
    const env = createUpstreamEnvironment()
    const tpl =
      '{% for item in items | dictsort %}' + '{{ item[0] }}' + '{% endfor %}'
    const ctx = {
      items: { e: 1, d: 2, c: 3, a: 4, f: 5, b: 6 },
    }
    assertRendered(assert, renderUpstream(env, tpl, ctx), 'abcdef')
  })

  test('replace with regex literals and flags', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "aabbbb" | replace(r/ab{2}/, "z") }}', {}), 'azbb')
    assertRendered(assert, renderUpstream(env, '{{ "aaaAAA" | replace(r/a/i, "z") }}', {}), 'zaaAAA')
    assertRendered(assert, renderUpstream(env, '{{ "aaaAAA" | replace(r/a/g, "z") }}', {}), 'zzzAAA')
    assertRendered(assert, renderUpstream(env, '{{ "aaaAAA" | replace(r/a/gi, "z") }}', {}), 'zzzzzz')
  })

  test('escape (autoescape off)', () => {
    const env = createUpstreamEnvironment({ autoescape: false })
    assertRendered(
      assert,
      renderUpstream(env, '{{ "<html>\\\\" | escape }}', {}),
      '&lt;html&gt;&#92;',
    )
  })

  test('escape skip safe / double escape', () => {
    const env = createUpstreamEnvironment({ autoescape: false })
    assertRendered(
      assert,
      renderUpstream(env, '{{ "<html>" | safe | escape }}', {}),
      '<html>',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ "<html>" | escape | escape }}', {}),
      '&lt;html&gt;',
    )
  })

  test('escape with autoescape on (set + output)', () => {
    const env = createUpstreamEnvironment({ autoescape: true })
    assertRendered(
      assert,
      renderUpstream(env, '{% set val = "<html>" | escape %}{{ val }}', {}),
      '&lt;html&gt;',
    )
  })

  test('safe and escape aliases preserve safeness across set/output', () => {
    const autoEnv = createUpstreamEnvironment({ autoescape: true })
    assertRendered(
      assert,
      renderUpstream(autoEnv, '{% set val = "<html>" | safe | e %}{{ val }}', {}),
      '<html>',
    )

    const rawEnv = createUpstreamEnvironment({ autoescape: false })
    assertRendered(
      assert,
      renderUpstream(rawEnv, '{% set val = "<html>" | e | safe %}{{ val }}', {}),
      '&lt;html&gt;',
    )
  })

  test('copySafeness through macro, caller, and replace chains', () => {
    const env = createUpstreamEnvironment({ autoescape: true })
    assertRendered(
      assert,
      renderUpstream(env, '{{ "<i>x</i>" | safe | replace("x", "y") }}', {}),
      '<i>y</i>',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ "<i>x</i>" | replace("x", "y") }}', {}),
      '&lt;i&gt;y&lt;/i&gt;',
    )
    assertRendered(
      assert,
      renderUpstream(
        env,
        '{% macro m() %}{{ "<b>x</b>" | safe }}{% endmacro %}{{ m() | escape }}',
        {},
      ),
      '<b>x</b>',
    )
    assertRendered(
      assert,
      renderUpstream(
        env,
        '{% macro wrap() %}{{ caller() | safe | forceescape }}{% endmacro %}{% call wrap() %}<u>A</u>{% endcall %}',
        {},
      ),
      '&lt;u&gt;A&lt;/u&gt;',
    )
  })

  test('first', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ [1,2,3] | first }}', {}), '1')
  })

  test('float', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "3.5" | float }}', {}), '3.5')
    assertRendered(assert, renderUpstream(env, '{{ "0" | float }}', {}), '0')
  })

  test('float (default value)', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "bob" | float("cat") }}', {}), 'cat')
  })

  test('forceescape', () => {
    const env = createUpstreamEnvironment()
    assertRendered(
      assert,
      renderUpstream(env, '{{ "<html>" | safe | forceescape }}', {}),
      '&lt;html&gt;',
    )
    assertRendered(
      assert,
      renderUpstream(
        createUpstreamEnvironment({ autoescape: true }),
        '{% set val = "<html>" | safe | forceescape %}{{ val }}',
        {},
      ),
      '&lt;html&gt;',
    )
  })

  test('int', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "3" | int }}', {}), '3')
    // `int` uses JS parseInt, so `"3.5"` truncates to 3.
    assertRendered(assert, renderUpstream(env, '{{ "3.5" | int }}', {}), '3')
    assertRendered(assert, renderUpstream(env, '{{ "0" | int }}', {}), '0')
    assertRendered(assert, renderUpstream(env, '{{ "foobar" | int("42") }}', {}), '42')
    assertRendered(assert, renderUpstream(env, '{{ "4d32" | int(0, 16) }}', {}), '19762')
    assertRendered(assert, renderUpstream(env, '{{ "011" | int(0, 8) }}', {}), '9')
    assertRendered(assert, renderUpstream(env, '{{ "4d32" | int(base=16) }}', {}), '19762')
    assertRendered(assert, renderUpstream(env, '{{ "011" | int(base=8) }}', {}), '9')
    assertRendered(assert, renderUpstream(env, '{{ "foobar" | int(default="42") }}', {}), '42')
  })

  test('int (default value)', () => {
    const env = createUpstreamEnvironment()
    assertRendered(assert, renderUpstream(env, '{{ "bob" | int("cat") }}', {}), 'cat')
  })

  test('indent (plain strings)', () => {
    const env = createUpstreamEnvironment()
    assertRendered(
      assert,
      renderUpstream(env, '{{ "one\ntwo\nthree" | indent }}', {}),
      'one\n    two\n    three',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ "one\ntwo\nthree" | indent(2) }}', {}),
      'one\n  two\n  three',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ "one\ntwo\nthree" | indent(2, true) }}', {}),
      '  one\n  two\n  three',
    )
    assertRendered(assert, renderUpstream(env, '{{ "" | indent }}', {}), '')
    assertRendered(assert, renderUpstream(env, '{{ undefined | indent }}', {}), '')
    assertRendered(assert, renderUpstream(env, '{{ null | indent }}', {}), '')
    assertRendered(assert, renderUpstream(env, '{{ nothing | indent }}', {}), '')
  })

  test('join', () => {
    const env = createUpstreamEnvironment()
    assertRendered(
      assert,
      renderUpstream(env, '{{ items | join }}', { items: [1, 2, 3] }),
      '123',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ items | join(",") }}', {
        items: ['foo', 'bar', 'bear'],
      }),
      'foo,bar,bear',
    )
  })

  test('copySafeness across string filters and variable chains', () => {
    const env = createUpstreamEnvironment({ autoescape: true })
    assertRendered(assert, renderUpstream(env, '{{ "<b>hi</b>" | safe | capitalize }}', {}), '<b>hi</b>')
    assertRendered(assert, renderUpstream(env, '{{ "<b>hi</b>" | safe | center(15) }}', {}), '   <b>hi</b>   ')
    assertRendered(assert, renderUpstream(env, '{{ "<b>a</b>\n<b>b</b>" | safe | indent(2) }}', {}), '<b>a</b>\n  <b>b</b>')
    assertRendered(assert, renderUpstream(env, '{{ "<b>a</b>\n<b>b</b>" | safe | nl2br }}', {}), '<b>a</b><br />\n<b>b</b>')
    assertRendered(assert, renderUpstream(env, '{{ "  <b>hi</b> &amp; <i>yo</i>  " | safe | striptags }}', {}), 'hi &amp; yo')
    assertRendered(assert, renderUpstream(env, '{{ "<b>hello world</b>" | safe | title }}', {}), '<b>hello World</b>')
    assertRendered(assert, renderUpstream(env, '{{ "  <b>hi</b>  " | safe | trim }}', {}), '<b>hi</b>')
    assertRendered(assert, renderUpstream(env, '{{ "<b>hello world</b>" | safe | truncate(10) }}', {}), '<b>hello...')
    assertRendered(
      assert,
      renderUpstream(env, '{{ "<b>a</b>" | safe | replace(r/a/, "<i>b</i>") }}', {}),
      '&lt;b&gt;&lt;i&gt;b&lt;/i&gt;&lt;/b&gt;',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{% set x = "  <b>hi</b>  " | safe %}{{ x | trim | upper }}', {}),
      '&lt;B&gt;HI&lt;/B&gt;',
    )
    assertRendered(
      assert,
      renderUpstream(env, '{{ ("<b>hi</b>" | safe) | length }}|{{ missing | length }}', {}),
      '9|0',
    )
  })

  test.skip('length of Map and Set in Node context (Runjucks stays JSON-only today)', () => {
    // Nunjucks upstream expects Map -> 3 and Set -> 2 here, but Runjucks only receives JSON-shaped
    // values across NAPI. Keep this skipped until product scope changes.
  })
})
