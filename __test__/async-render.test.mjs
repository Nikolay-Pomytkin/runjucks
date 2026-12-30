import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { Environment } from '../index.js';

describe('renderStringAsync', () => {
  it('returns a Promise that resolves to the rendered string', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync('Hello, {{ name }}!', { name: 'World' });
    assert.equal(result, 'Hello, World!');
  });

  it('matches sync renderString output', async () => {
    const env = new Environment();
    const tpl = '{% for x in items %}{{ x }}{% endfor %}';
    const ctx = { items: [1, 2, 3] };
    const sync = env.renderString(tpl, ctx);
    const async_ = await env.renderStringAsync(tpl, ctx);
    assert.equal(async_, sync);
  });

  it('rejects on template errors', async () => {
    const env = new Environment();
    await assert.rejects(
      () => env.renderStringAsync('{{ foo | nonexistentFilter }}', {}),
      (err) => {
        assert.ok(err instanceof Error);
        return true;
      }
    );
  });
});

describe('renderTemplateAsync', () => {
  it('renders a named template from the map', async () => {
    const env = new Environment();
    env.setTemplateMap({ 'hello.html': 'Hi, {{ who }}!' });
    const result = await env.renderTemplateAsync('hello.html', { who: 'async' });
    assert.equal(result, 'Hi, async!');
  });

  it('rejects when template name is missing from map', async () => {
    const env = new Environment();
    env.setTemplateMap({ 'a.njk': 'x' });
    await assert.rejects(() => env.renderTemplateAsync('missing.njk', {}), (err) => {
      assert.ok(err instanceof Error);
      return true;
    });
  });

  it('include via template map works in async render', async () => {
    const env = new Environment();
    env.setTemplateMap({
      'part.njk': '{{ label }}',
      'main.njk': '{% include "part.njk" %}',
    });
    const result = await env.renderTemplateAsync('main.njk', { label: 'ok' });
    assert.equal(result, 'ok');
  });
});

describe('addAsyncFilter', () => {
  it('registers a filter usable in renderStringAsync', async () => {
    const env = new Environment();
    env.addAsyncFilter('shout', (val) => String(val).toUpperCase());
    const result = await env.renderStringAsync('{{ name | shout }}', { name: 'hello' });
    assert.equal(result, 'HELLO');
  });

  it('async filter overrides builtin fast-path (e.g. upper)', async () => {
    const env = new Environment();
    env.addAsyncFilter('upper', (val) => String(val).toUpperCase() + '!');
    const result = await env.renderStringAsync('{{ name | upper }}', { name: 'hello' });
    assert.equal(result, 'HELLO!');
  });

  it('async filter works in filter block tag', async () => {
    const env = new Environment();
    env.addAsyncFilter('shout', (val) => String(val).toUpperCase());
    const result = await env.renderStringAsync('{% filter shout %}hello world{% endfilter %}', {});
    assert.equal(result, 'HELLO WORLD');
  });

  it('async filter with extra argument', async () => {
    const env = new Environment();
    env.addAsyncFilter('rep', (val, n) => String(val).repeat(Number(n) || 1));
    const result = await env.renderStringAsync('{{ "x" | rep(3) }}', {});
    assert.equal(result, 'xxx');
  });
});

describe('addAsyncGlobal', () => {
  it('registers a global callable usable in renderStringAsync', async () => {
    const env = new Environment();
    env.addAsyncGlobal('getData', () => 'fetched');
    const result = await env.renderStringAsync('{{ getData() }}', {});
    assert.equal(result, 'fetched');
  });

  it('passes positional and keyword arguments (Nunjucks-style kwargs object)', async () => {
    const env = new Environment();
    env.addAsyncGlobal('fmt', (a, b, c) => {
      const kwargs = c && typeof c === 'object' && !Array.isArray(c) ? c : {};
      const sep = kwargs.sep ?? ',';
      return `${a}${sep}${b}`;
    });
    const result = await env.renderStringAsync(
      "{{ fmt('a', 'b', sep='|') }}",
      {}
    );
    assert.equal(result, 'a|b');
  });
});

describe('async callback Promise detection', () => {
  it('rejects when addAsyncFilter callback returns a Promise', async () => {
    const env = new Environment();
    env.addAsyncFilter('asyncUpper', async (val) => String(val).toUpperCase());
    await assert.rejects(
      () => env.renderStringAsync('{{ name | asyncUpper }}', { name: 'hello' }),
      (err) => {
        assert.ok(err.message.includes('Promise'));
        return true;
      }
    );
  });

  it('rejects when addAsyncGlobal callback returns a Promise', async () => {
    const env = new Environment();
    env.addAsyncGlobal('fetchData', async () => 'result');
    await assert.rejects(
      () => env.renderStringAsync('{{ fetchData() }}', {}),
      (err) => {
        assert.ok(err.message.includes('Promise'));
        return true;
      }
    );
  });
});

describe('sync render with async-only registrations', () => {
  it('gives clear error when async global used in sync render', () => {
    const env = new Environment();
    env.addAsyncGlobal('getData', () => 'fetched');
    assert.throws(
      () => env.renderString('{{ getData() }}', {}),
      (err) => {
        assert.ok(err.message.includes('async global'));
        assert.ok(err.message.includes('renderStringAsync'));
        return true;
      }
    );
  });

  it('gives clear error when async filter used in sync render', () => {
    const env = new Environment();
    env.addAsyncFilter('shout', (val) => String(val).toUpperCase());
    assert.throws(
      () => env.renderString('{{ name | shout }}', { name: 'hello' }),
      (err) => {
        assert.ok(err.message.includes('async filter'));
        assert.ok(err.message.includes('renderStringAsync'));
        return true;
      }
    );
  });

  it('gives clear error when async filter overrides builtin in sync render', () => {
    const env = new Environment();
    env.addAsyncFilter('upper', (val) => String(val).toUpperCase() + '!');
    assert.throws(
      () => env.renderString('{{ name | upper }}', { name: 'hello' }),
      (err) => {
        assert.ok(err.message.includes('async filter'));
        assert.ok(err.message.includes('renderStringAsync'));
        return true;
      }
    );
  });
});

describe('async template tags', () => {
  it('asyncEach renders in async mode (via sync bridge)', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync(
      '{% asyncEach item in items %}{{ item }}{% endeach %}',
      { items: ['a', 'b', 'c'] }
    );
    assert.equal(result, 'abc');
  });

  it('asyncAll renders in async mode', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync(
      '{% asyncAll item in items %}{{ item }}{% endall %}',
      { items: [1, 2, 3] }
    );
    assert.equal(result, '123');
  });

  it('ifAsync renders in async mode', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync(
      '{% ifAsync show %}visible{% endif %}',
      { show: true }
    );
    assert.equal(result, 'visible');
  });

  it('ifAsync yields empty when condition is false', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync(
      '{% ifAsync show %}visible{% endif %}',
      { show: false }
    );
    assert.equal(result, '');
  });

  it('asyncEach with empty list runs else branch', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync(
      '{% asyncEach x in items %}{{ x }}{% else %}empty{% endeach %}',
      { items: [] }
    );
    assert.equal(result, 'empty');
  });

  it('asyncAll with empty list runs else branch', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync(
      '{% asyncAll x in items %}{{ x }}{% else %}none{% endall %}',
      { items: [] }
    );
    assert.equal(result, 'none');
  });

  it('asyncAll preserves iteration order (sequential engine)', async () => {
    const env = new Environment();
    const result = await env.renderStringAsync(
      '{% asyncAll i in items %}{{ i }}:{% endall %}',
      { items: [3, 1, 4] }
    );
    assert.equal(result, '3:1:4:');
  });

  it('nested asyncEach with async filter', async () => {
    const env = new Environment();
    env.addAsyncFilter('mark', (v) => `[${v}]`);
    const result = await env.renderStringAsync(
      '{% asyncEach row in rows %}{{ row | mark }}{% endeach %}',
      { rows: ['a', 'b'] }
    );
    assert.equal(result, '[a][b]');
  });

  it('sync render executes asyncEach like Nunjucks renderString', () => {
    const nunjucks = require('nunjucks');
    const env = new Environment();
    const src = '{% asyncEach x in items %}{{ x }}{% endeach %}';
    const ctx = { items: [1, 2] };
    assert.equal(env.renderString(src, ctx), nunjucks.renderString(src, ctx));
  });
});

describe('async callback return values and Promise rejections', () => {
  it('async filter returning a Nunjucks SafeString keeps it safe under autoescape', async () => {
    const nunjucks = require('nunjucks');
    const env = new Environment();
    env.configure({ autoescape: true });
    env.addAsyncFilter('mk', (v) => new nunjucks.runtime.SafeString('<b>' + v + '</b>'));
    assert.equal(await env.renderStringAsync('{{ "x" | mk }}', {}), '<b>x</b>');
    assert.equal(await env.renderStringAsync('{% filter mk %}<i>{% endfilter %}', {}), '<b><i></b>');
  });

  it('sync filter returning a Nunjucks SafeString keeps it safe under autoescape', () => {
    const nunjucks = require('nunjucks');
    const env = new Environment();
    env.configure({ autoescape: true });
    env.addFilter('mk', (v) => new nunjucks.runtime.SafeString('<b>' + v + '</b>'));
    assert.equal(env.renderString('{{ "x" | mk }}', {}), '<b>x</b>');
  });

  it('async global returning a Nunjucks SafeString keeps it safe under autoescape', async () => {
    const nunjucks = require('nunjucks');
    const env = new Environment();
    env.configure({ autoescape: true });
    env.addAsyncGlobal('mk', () => new nunjucks.runtime.SafeString('<b>g</b>'));
    assert.equal(await env.renderStringAsync('{{ mk() }}', {}), '<b>g</b>');
  });

  it('plain objects with a val key are not treated as SafeString', async () => {
    const env = new Environment();
    env.configure({ autoescape: true });
    env.addAsyncFilter('plain', () => ({ val: '<b>' }));
    assert.equal(await env.renderStringAsync('{{ "x" | plain }}', {}), '[object Object]');
  });

  it('filter returning undefined renders empty (like Nunjucks)', async () => {
    const env = new Environment();
    env.addAsyncFilter('nada', () => undefined);
    env.addFilter('nadaSync', () => undefined);
    assert.equal(await env.renderStringAsync('[{{ "x" | nada }}]', {}), '[]');
    assert.equal(env.renderString('[{{ "x" | nadaSync }}]', {}), '[]');
  });

  it('global returning undefined renders empty', async () => {
    const env = new Environment();
    env.addAsyncGlobal('nada', () => undefined);
    assert.equal(await env.renderStringAsync('[{{ nada() }}]', {}), '[]');
  });

  it('undefined filter result behaves as undefined for default()', async () => {
    const env = new Environment();
    env.addAsyncFilter('nada', () => undefined);
    assert.equal(await env.renderStringAsync('{{ "x" | nada | default("d") }}', {}), 'd');
  });

  for (const [label, setup, tpl] of [
    ['async filter', (env) => env.addAsyncFilter('boom', async () => { throw new Error('kaboom'); }), '{{ "a" | boom }}'],
    ['async filter block', (env) => env.addAsyncFilter('boom', async () => { throw new Error('kaboom'); }), '{% filter boom %}a{% endfilter %}'],
    ['async global', (env) => env.addAsyncGlobal('boom', async () => { throw new Error('kaboom'); }), '{{ boom() }}'],
  ]) {
    it('rejected Promise from ' + label + ' rejects render without an unhandled rejection', async () => {
      const env = new Environment();
      setup(env);
      const unhandled = [];
      const onUnhandled = (err) => unhandled.push(err);
      process.on('unhandledRejection', onUnhandled);
      try {
        await assert.rejects(() => env.renderStringAsync(tpl, {}), (err) => {
          assert.ok(err.message.includes('returned a Promise'));
          return true;
        });
        await new Promise((r) => setTimeout(r, 50));
      } finally {
        process.off('unhandledRejection', onUnhandled);
      }
      assert.deepEqual(unhandled, []);
    });
  }
});

describe('async tag parity with Nunjucks async rendering', () => {
  it('asyncEach / asyncAll expose loop variables and else branches', async () => {
    const env = new Environment();
    assert.equal(
      await env.renderStringAsync(
        '{% asyncEach x in xs %}{{ loop.index }}{{ loop.first }}{{ loop.last }}{{ x }};{% else %}E{% endeach %}',
        { xs: ['a', 'b'] }
      ),
      '1truefalsea;2falsetrueb;'
    );
    assert.equal(
      await env.renderStringAsync('{% asyncAll x in xs %}{{ loop.revindex }}{% else %}E{% endall %}', { xs: [] }),
      'E'
    );
  });

  it('nested asyncEach sees its own loop and async filters run inside conditions', async () => {
    const env = new Environment();
    env.addAsyncFilter('neg', (v) => !v);
    assert.equal(
      await env.renderStringAsync(
        '{% asyncEach x in xs %}{% asyncAll y in ys %}{{ loop.index }}{% endall %}{{ loop.index }}{% endeach %}',
        { xs: [1, 2], ys: ['a', 'b'] }
      ),
      '121122'
    );
    assert.equal(await env.renderStringAsync('{% ifAsync false | neg %}Y{% else %}N{% endif %}', {}), 'Y');
  });

  it('async render matches sync render for include, extends/super, import, macros, call, and switch', async () => {
    const env = new Environment();
    env.setTemplateMap({
      'p.njk': '{{ v }}<{% block b %}P{% endblock %}',
      'c.njk': '{% extends "p.njk" %}{% block b %}C{{ super() }}{% endblock %}|{% include "missing.njk" ignore missing %}{% include "p.njk" without context %}',
      'm.njk': '{% macro hi(n) %}Hi {{ n }}{% endmacro %}{% macro w() %}[{{ caller() }}]{% endmacro %}',
      'x.njk':
        '{% import "m.njk" as m %}{% extends "c.njk" %}{% block b %}G{{ super() }}{{ m.hi(v) }}{% call m.w() %}c{% endcall %}{% switch v %}{% case 2 %}two{% default %}d{% endswitch %}{% endblock %}',
    });
    const sync = env.renderTemplate('x.njk', { v: 2 });
    const asyncOut = await env.renderTemplateAsync('x.njk', { v: 2 });
    assert.equal(asyncOut, sync);
    assert.equal(asyncOut, '2<GCPHi 2[c]two');
  });

  it('thrown errors from async filters and globals reject the render promise', async () => {
    const env = new Environment();
    env.addAsyncFilter('boom', () => { throw new Error('filter-kaboom'); });
    env.addAsyncGlobal('gboom', () => { throw new Error('global-kaboom'); });
    await assert.rejects(() => env.renderStringAsync('{{ "a" | boom }}', {}), /filter-kaboom/);
    await assert.rejects(() => env.renderStringAsync('{{ gboom() }}', {}), /global-kaboom/);
  });
});

describe('renderStringAsync nested output', () => {
  it('counts UTF-16 units in chained length filters', async () => {
    const env = new Environment();
    const x = String.fromCodePoint(0x1f600);
    for (const filter of ['upper', 'lower', 'trim', 'capitalize', 'title']) {
      const expression = '{{ x | ' + filter + ' | length }}';
      assert.equal(await env.renderStringAsync(expression, { x }), '2');
      assert.equal(
        await env.renderStringAsync('{% if true %}' + expression + '{% endif %}', { x }),
        '2',
      );
      assert.equal(
        await env.renderStringAsync(
          '{% for x in items %}' + expression + '{% endfor %}',
          { items: [x] },
        ),
        '2',
      );
    }
  });
});
