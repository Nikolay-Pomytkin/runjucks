import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Environment } from '../index.js';

const nunjucks = require('nunjucks');

function njEnv(map) {
  const L = nunjucks.Loader.extend({
    getSource(name) {
      const src = map[name];
      return src === undefined ? null : { src, path: name, noCache: true };
    },
  });
  return new nunjucks.Environment(new L(), { autoescape: false });
}

function rjEnv(map) {
  const env = new Environment(null, { autoescape: false });
  env.setTemplateMap(map);
  return env;
}

const renderCases = [
  {
    name: 'child extends base and imports lib extending base at top level',
    entry: 'child.njk',
    templates: {
      'base.njk': '{% block body %}BASE{% endblock %}',
      'lib.njk': '{% extends "base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}{% block body %}LIB{% endblock %}',
      'child.njk': '{% extends "base.njk" %}{% import "lib.njk" as lib %}{% block body %}{{ lib.greet("world") }}|{{ super() }}{% endblock %}',
    },
  },
  {
    name: 'child extends base and imports lib extending base inside overridden block',
    entry: 'child.njk',
    templates: {
      'base.njk': '[{% block body %}BASE{% endblock %}]',
      'lib.njk': '{% extends "base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}{% block body %}LIB{% endblock %}',
      'child.njk': '{% extends "base.njk" %}{% block body %}{% import "lib.njk" as lib %}{{ lib.greet("world") }}|{{ super() }}{% endblock %}',
    },
  },
  {
    name: 'child extends base and from-imports lib extending base inside block',
    entry: 'child.njk',
    templates: {
      'base.njk': '[{% block body %}BASE{% endblock %}]',
      'lib.njk': '{% extends "base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}{% block body %}LIB{% endblock %}',
      'child.njk': '{% extends "base.njk" %}{% block body %}{% from "lib.njk" import greet %}{{ greet("world") }}{% endblock %}',
    },
  },
  {
    name: 'child extends base and includes helper extending base inside block',
    entry: 'child.njk',
    templates: {
      'base.njk': '[{% block body %}BASE{% endblock %}]',
      'helper.njk': '{% extends "base.njk" %}{% block body %}HELPER{% endblock %}',
      'child.njk': '{% extends "base.njk" %}{% block body %}CHILD+{% include "helper.njk" %}{% endblock %}',
    },
  },
  {
    name: 'child extends base and includes base directly inside block',
    entry: 'child.njk',
    templates: {
      'base.njk': '[{% block body %}BASE{% endblock %}]',
      'child.njk': '{% extends "base.njk" %}{% block body %}C+{% include "base.njk" %}{% endblock %}',
    },
  },
  {
    name: '3-level extends with shared mid parent in included helper',
    entry: 'child.njk',
    templates: {
      'base.njk': '({% block body %}B{% endblock %})',
      'mid.njk': '{% extends "base.njk" %}{% block body %}M[{{ super() }}]{% endblock %}',
      'helper.njk': '{% extends "mid.njk" %}{% block body %}H[{{ super() }}]{% endblock %}',
      'child.njk': '{% extends "mid.njk" %}{% block body %}C[{{ super() }}]+{% include "helper.njk" %}{% endblock %}',
    },
  },
  {
    name: 'imported macro includes helper extending shared base',
    entry: 'child.njk',
    templates: {
      'base.njk': '[{% block body %}B{% endblock %}]',
      'helper.njk': '{% extends "base.njk" %}{% block body %}H{% endblock %}',
      'lib.njk': '{% macro m() %}{% include "helper.njk" %}{% endmacro %}',
      'child.njk': '{% extends "base.njk" %}{% import "lib.njk" as lib %}{% block body %}C:{{ lib.m() }}{% endblock %}',
    },
  },
  {
    name: 'imported macro includes shared base directly',
    entry: 'child.njk',
    templates: {
      'base.njk': '[{% block body %}B{% endblock %}]',
      'lib.njk': '{% macro m() %}{% include "base.njk" %}{% endmacro %}',
      'child.njk': '{% extends "base.njk" %}{% import "lib.njk" as lib %}{% block body %}C:{{ lib.m() }}{% endblock %}',
    },
  },
  {
    name: 'conditional extends with shared parent in from-import',
    entry: 'child.njk',
    ctx: { use_a: true },
    templates: {
      'base_a.njk': 'A({% block body %}a{% endblock %})',
      'base_b.njk': 'B({% block body %}b{% endblock %})',
      'lib.njk': '{% extends "base_a.njk" %}{% macro m() %}M{% endmacro %}',
      'child.njk': '{% if use_a %}{% extends "base_a.njk" %}{% else %}{% extends "base_b.njk" %}{% endif %}{% block body %}{% from "lib.njk" import m %}{{ m() }}+{{ super() }}{% endblock %}',
    },
  },
  {
    name: 'base default block includes helper extending base',
    entry: 'base.njk',
    templates: {
      'base.njk': '({% block body %}{% include "helper.njk" %}{% endblock %})',
      'helper.njk': '{% extends "base.njk" %}{% block body %}H{% endblock %}',
    },
  },
  {
    name: 'guarded base include of helper extending base',
    entry: 'child.njk',
    ctx: { depth: 1 },
    templates: {
      'base.njk': '{% if depth > 0 %}{% set depth = depth - 1 %}{% include "helper.njk" %}{% endif %}[{% block body %}BASE{% endblock %}]',
      'helper.njk': '{% extends "base.njk" %}{% block body %}HELPER{% endblock %}',
      'child.njk': '{% extends "base.njk" %}{% block body %}CHILD{% endblock %}',
    },
  },
  {
    name: 'nested block override includes helper extending base',
    entry: 'child.njk',
    templates: {
      'base.njk': '{% block outer %}O({% block inner %}I{% endblock %}){% endblock %}',
      'helper.njk': '{% extends "base.njk" %}{% block inner %}H{% endblock %}',
      'child.njk': '{% extends "base.njk" %}{% block inner %}C+{% include "helper.njk" %}{% endblock %}',
    },
  },
  {
    name: 'diamond include graph',
    entry: 'child.njk',
    templates: {
      'shared.njk': 'S',
      'a.njk': 'A({% include "shared.njk" %})',
      'b.njk': 'B({% include "shared.njk" %})',
      'child.njk': '{% include "a.njk" %}-{% include "b.njk" %}',
    },
  },
  {
    name: '4-level extends with super, imported macros, and include in overridden blocks',
    entry: 'l3.njk',
    templates: {
      'l0.njk': 'L0({% block b %}b0{% endblock %})',
      'l1.njk': '{% extends "l0.njk" %}{% from "m.njk" import tag %}{% block b %}L1[{{ tag(super()) }}]{% endblock %}',
      'l2.njk': '{% extends "l1.njk" %}{% block b %}L2[{{ super() }}|{% include "p.njk" %}]{% endblock %}',
      'l3.njk': '{% extends "l2.njk" %}{% set val = "v3" %}{% block b %}L3[{{ super() }}]{% endblock %}',
      'm.njk': '{% macro tag(x) %}<{{ x }}>{% endmacro %}',
      'p.njk': 'P({{ val }})',
    },
  },
  {
    name: 'dynamic extends with ternary and filter expression',
    entry: 'child.njk',
    ctx: { use_a: true },
    templates: {
      'base_a.njk': 'A:{% block b %}a{% endblock %}',
      'base_b.njk': 'B:{% block b %}b{% endblock %}',
      'child.njk': '{% extends ("base_" ~ ("A" if use_a else "B") ~ ".njk") | lower %}{% block b %}X{{ super() }}{% endblock %}',
    },
  },
  {
    name: 'dynamic extends at second inheritance level',
    entry: 'child.njk',
    ctx: { gp_name: 'gp.njk' },
    templates: {
      'gp.njk': 'GP({% block body %}g{% endblock %})',
      'mid.njk': '{% extends gp_name %}{% block body %}M:{{ super() }}{% endblock %}',
      'child.njk': '{% extends "mid.njk" %}{% block body %}C:{{ super() }}{% endblock %}',
    },
  },
];

const cycleCases = [
  {
    name: 'true circular extends (literal)',
    entry: 'a.njk',
    templates: {
      'a.njk': '{% extends "b.njk" %}{% block b %}A{% endblock %}',
      'b.njk': '{% extends "a.njk" %}{% block b %}B{% endblock %}',
    },
  },
  {
    name: 'true circular extends (dynamic)',
    entry: 'a.njk',
    ctx: { parent: 'b.njk' },
    templates: {
      'a.njk': '{% extends parent %}{% block b %}A{% endblock %}',
      'b.njk': '{% extends "a.njk" %}{% block b %}B{% endblock %}',
    },
  },
  {
    name: 'true circular include',
    entry: 'a.njk',
    templates: {
      'a.njk': '{% include "b.njk" %}',
      'b.njk': '{% include "a.njk" %}',
    },
  },
  {
    name: 'true circular import',
    entry: 'a.njk',
    templates: {
      'a.njk': '{% import "b.njk" as b %}{{ b }}',
      'b.njk': '{% import "a.njk" as a %}{{ a }}',
    },
  },
  {
    name: 'unconditional base include of helper extending base',
    entry: 'child.njk',
    templates: {
      'base.njk': '{% include "helper.njk" %}{% block body %}BASE{% endblock %}',
      'helper.njk': '{% extends "base.njk" %}{% block body %}HELPER{% endblock %}',
      'child.njk': '{% extends "base.njk" %}{% block body %}CHILD{% endblock %}',
    },
  },
  {
    name: 'unconditional base import of lib extending base',
    entry: 'child.njk',
    templates: {
      'base.njk': '{% import "lib.njk" as lib %}{% block body %}B{% endblock %}',
      'lib.njk': '{% extends "base.njk" %}{% macro m() %}M{% endmacro %}',
      'child.njk': '{% extends "base.njk" %}{% block body %}C{% endblock %}',
    },
  },
];

const nonStringCases = [
  {
    name: 'extends rejects SafeString',
    entry: 'child.njk',
    templates: {
      'base.njk': 'B({% block b %}b{% endblock %})',
      'child.njk': '{% extends ("base.njk" | safe) %}{% block b %}C{% endblock %}',
    },
  },
  {
    name: 'import rejects SafeString',
    entry: 'main.njk',
    templates: {
      'lib.njk': '{% macro m() %}M{% endmacro %}',
      'main.njk': '{% import ("lib.njk" | safe) as l %}{{ l.m() }}',
    },
  },
  {
    name: 'from-import rejects SafeString',
    entry: 'main.njk',
    templates: {
      'lib.njk': '{% macro m() %}M{% endmacro %}',
      'main.njk': '{% from ("lib.njk" | safe) import m %}{{ m() }}',
    },
  },
];

describe('shared-parent extends and inheritance parity vs Nunjucks 3.2.4', () => {
  for (const c of renderCases) {
    it(c.name, async () => {
      const ctx = c.ctx || {};
      const expected = njEnv(c.templates).render(c.entry, ctx);
      const env = rjEnv(c.templates);
      assert.equal(env.render(c.entry, ctx), expected);
      assert.equal(await env.renderTemplateAsync(c.entry, ctx), expected);
    });
  }

  for (const c of cycleCases) {
    it(`cycle error: ${c.name}`, async () => {
      const ctx = c.ctx || {};
      const env = rjEnv(c.templates);
      assert.throws(() => env.render(c.entry, ctx), /circular/i);
      await assert.rejects(() => env.renderTemplateAsync(c.entry, ctx), /circular/i);
    });
  }

  for (const c of nonStringCases) {
    it(`non-string template name: ${c.name}`, async () => {
      const ctx = c.ctx || {};
      assert.throws(() => njEnv(c.templates).render(c.entry, ctx), /template names must be a string/);
      const env = rjEnv(c.templates);
      assert.throws(() => env.render(c.entry, ctx), /template names must be a string/);
      await assert.rejects(() => env.renderTemplateAsync(c.entry, ctx), /template names must be a string/);
    });
  }

  it('relative filesystem loader shared parent matches Nunjucks 3.2.4 (sync + async)', async () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rj-shared-parent-'));
    try {
      fs.mkdirSync(path.join(tmpDir, 'sub'));
      fs.writeFileSync(path.join(tmpDir, 'base.njk'), '[{% block body %}BASE{% endblock %}]');
      fs.writeFileSync(
        path.join(tmpDir, 'sub/helper.njk'),
        '{% extends "../base.njk" %}{% block body %}HELPER{% endblock %}',
      );
      fs.writeFileSync(
        path.join(tmpDir, 'sub/lib.njk'),
        '{% extends "../base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}',
      );
      fs.writeFileSync(
        path.join(tmpDir, 'sub/child.njk'),
        '{% extends "../base.njk" %}{% block body %}{% import "./lib.njk" as lib %}{{ lib.greet("rel") }}+{% include "./helper.njk" %}{% endblock %}',
      );

      const nj = new nunjucks.Environment(new nunjucks.FileSystemLoader(tmpDir), { autoescape: false });
      const expected = nj.render('sub/child.njk');

      const rj = new Environment(null, { autoescape: false });
      rj.setLoaderRoot(tmpDir);
      assert.equal(rj.render('sub/child.njk'), expected);
      assert.equal(await rj.renderTemplateAsync('sub/child.njk'), expected);
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});
