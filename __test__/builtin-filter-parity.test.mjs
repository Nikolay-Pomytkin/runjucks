import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';

const nunjucks = require('nunjucks');
const runjucks = require('../api.js');

function runNj(tpl, ctx = {}, opts = {}) {
  const env = new nunjucks.Environment(null, opts);
  try {
    return { ok: true, out: env.renderString(tpl, ctx) };
  } catch (e) {
    return { ok: false, err: String(e.message || e) };
  }
}

function runRjSync(tpl, ctx = {}, opts = {}) {
  const env = new runjucks.Environment(null, opts);
  try {
    return { ok: true, out: env.renderString(tpl, ctx) };
  } catch (e) {
    return { ok: false, err: String(e.message || e) };
  }
}

async function runRjAsync(tpl, ctx = {}, opts = {}) {
  const env = new runjucks.Environment(null, opts);
  env.addFilter('__noop_async', (v, cb) => cb(null, v), true);
  try {
    return { ok: true, out: await env.renderStringAsync(tpl, ctx) };
  } catch (e) {
    return { ok: false, err: String(e.message || e) };
  }
}

async function assertParity(tpl, ctx = {}, opts = {}) {
  const nj = runNj(tpl, ctx, opts);
  const rjSync = runRjSync(tpl, ctx, opts);
  const rjAsync = await runRjAsync(tpl, ctx, opts);

  assert.equal(
    rjSync.ok,
    nj.ok,
    `sync ok mismatch for ${tpl}: nj=${JSON.stringify(nj)} rj=${JSON.stringify(rjSync)}`,
  );
  if (nj.ok) {
    assert.equal(rjSync.out, nj.out, `sync output mismatch for ${tpl}`);
  }

  assert.equal(
    rjAsync.ok,
    rjSync.ok,
    `async ok mismatch for ${tpl}: sync=${JSON.stringify(rjSync)} async=${JSON.stringify(rjAsync)}`,
  );
  if (rjSync.ok) {
    assert.equal(rjAsync.out, rjSync.out, `async output mismatch for ${tpl}`);
  }
}

describe('Built-in filter parity with Nunjucks 3.2.4 (sync + async)', () => {
  it('matches Nunjucks keyword argument behavior across | and {% filter %}', async () => {
    const cases = [
      '{{ [1,2,3,4,5] | batch(linecount=2) | dump }}',
      '{{ "hi" | center(width=6) }}',
      '{{ "" | default("fallback", bool=true) }}',
      '{{ "" | d("fallback", bool=true) }}',
      '{{ {b: 1, a: 2} | dictsort(false, by="value") | dump }}',
      '{{ [{k: "a", v: 1}, {k: "b", v: 2}] | groupby(attr="k") | dump }}',
      '{{ "a\nb" | indent(width=2) }}',
      '{% filter indent(width=2) %}a\nb{% endfilter %}',
      '{{ "ff" | int(base=16) }}',
      '{{ "abc" | int(default=7, base=16) }}',
      '{% filter int(base=16) %}ff{% endfilter %}',
      '{{ "aaa" | replace("a", "b", count=1) }}',
      '{{ "aaa" | replace("a", "b", maxCount=1) }}',
      '{% filter replace("a", "b", count=1) %}aaa{% endfilter %}',
      '{{ 1.25 | round(precision=1) }}',
      '{{ [1,2,3,4,5] | slice(slices=2) | dump }}',
      '{{ [3,1,2] | sort(reverse=true) | dump }}',
      '{{ [{a:2},{a:1}] | sort(attribute="a") | dump }}',
      '{{ "<p>a</p>\n\n<p>b</p>" | striptags(preserveLinebreaks=true) }}',
      '{{ [1,2,3] | sum(start=10) }}',
      '{{ [{v:1},{v:2}] | sum(attr="v") }}',
      '{{ "hello world" | truncate(length=5) }}',
      '{% filter truncate(length=5) %}hello world{% endfilter %}',
      '{{ "http://example.com/abcdef" | urlize(length=10) }}',
    ];
    for (const tpl of cases) {
      await assertParity(tpl);
    }
  });

  it('matches Nunjucks omitted and edge-case arguments', async () => {
    const cases = [
      '{{ [1,2,3] | batch | dump }}',
      '{{ [1,2,3] | batch(0) | dump }}',
      '{{ [1,2,3] | batch(-1) | dump }}',
      '{{ [1,2,3,4,5] | batch(2.5) | dump }}',
      '{{ [1,2,3] | batch(2, 0) | dump }}',
      '{{ "hi" | center(0) }}',
      '{{ "hi" | center(-5) }}',
      '{{ "hi" | center(7.9) }}',
      '{{ {b: 2, a: 1} | dictsort(false, "invalid") | dump }}',
      '{{ {a: 1} | dump("  ") }}',
      '{{ {a: 1} | dump(12) }}',
      '{{ {a: 1} | dump("0123456789abcdef") }}',
      '{{ [{a:1},{a:2}] | groupby | dump }}',
      '{{ [{a:1},{b:2}] | groupby("a") | dump }}',
      '{{ "a\nb" | indent(0) }}',
      '{{ "a\nb" | indent(-2) }}',
      '{{ "a\nb" | indent(2.9) }}',
      '{{ [1,2,3] | join(0) }}',
      '{{ "hello" | replace }}',
      '{{ "hello" | replace("l") }}',
      '{% filter replace %}hello{% endfilter %}',
      '{% filter replace("l") %}hello{% endfilter %}',
      '{{ [0, 1, "", "a", false, true, null] | select | dump }}',
      '{{ [0, 1, "", "a", false, true, null] | reject | dump }}',
      '{{ [{a:1},{a:0},{b:1}] | selectattr | dump }}',
      '{{ [{a:1},{a:0},{b:1}] | rejectattr | dump }}',
      '{{ [1,2,3,4,5] | slice | dump }}',
      '{{ [1,2,3,4,5] | slice(-1) | dump }}',
      '{{ [1,2,3,4,5] | slice(2.5) | dump }}',
      '{{ [1,2,3] | slice(0.00000000000000000001) | dump }}',
      '{{ [{a:1},{a:missing}] | sort(false, false, "a") | dump }}',
      '{{ ["a","b"] | sum }}',
      '{{ [1,2] | sum(null, "x") }}',
      '{{ [{a:1},{b:2}] | sum("a") }}',
      '{{ "hello world" | truncate(0) }}',
      '{{ "hello world" | truncate(-5) }}',
      '{{ "hello world" | truncate(5, true, null) }}',
      '{{ "visit http://example.com" | urlize(null, true) }}',
      '{{ "http://example.com" | urlize(-5) }}',
    ];
    for (const tpl of cases) {
      await assertParity(tpl);
    }
  });

  it('matches Nunjucks throwOnUndefined on groupby and sort', async () => {
    await assertParity('{{ [{a:1},{b:2}] | groupby("a") | dump }}', {}, { throwOnUndefined: true });
    await assertParity(
      '{{ [{a:1},{b:2}] | sort(false, false, "a") | dump }}',
      {},
      { throwOnUndefined: true },
    );
  });

  it('matches Nunjucks UTF-16 length, ASCII wordcount, uppercase urlencode, and SafeString list/reverse', async () => {
    const ctx = { s: '😀', padded: '  😀  ', uni: '😀 café ñ' };
    const cases = [
      '{{ "😀" | length }}',
      '{{ s | length }}',
      '{{ padded | trim | length }}',
      '{{ s | upper | length }}',
      '{{ 0 | wordcount }}',
      '{{ uni | wordcount }}',
      '{{ "a b/c?d=e&f#g!\'()*" | urlencode }}',
      '{{ uni | urlencode }}',
      '{{ "<b>" | safe | reverse }}',
      '{{ "<b>" | safe | list | dump }}',
    ];
    for (const tpl of cases) {
      await assertParity(tpl, ctx, { autoescape: true });
    }
  });
});
