---
title: Template language
description: What Runjucks supports in templates — tags, expressions, filters, and whitespace — versus full Nunjucks.
---

Runjucks aims to match [Nunjucks templating](https://mozilla.github.io/nunjucks/templating.html) closely. This page summarizes **user-visible** behavior. For exact Node entrypoints, see [JavaScript API](../javascript-api/).

## Text and comments

| Feature | Notes |
|--------|--------|
| Plain text | Output as-is. |
| `{# … #}` | Comments removed from output. |

## `{{ … }}` expressions

- **Literals** — strings, numbers, booleans, `null`.
- **Numeric literals** — integers and decimals, including trailing-dot floats such as `1.` and `-1.` (`{{ 1. + 2 }}` renders `3`). Runjucks also accepts scientific notation: `1e3`, `1E3`, `1.5e-2`, and `2e+4`. Scientific notation is a **Runjucks extension**; Nunjucks 3.2.4 does not accept it, so avoid it in templates shared with Nunjucks. Malformed forms such as `1e`, `1e+`, and `1e3.5` are rejected.
- **Strings in expressions** — single-quoted strings may contain closing delimiters such as `}}` or `%}`. Bracketed subscripts such as `obj["a]b"]` and `obj["a:b"]` ignore brackets and colons inside quoted keys.
- **Variables** — dotted and bracket paths; `in` and chained comparisons.
- **Operators** — arithmetic, logic, `not`, comparisons.
- **Aggregates** — `[ … ]` lists and `{ … }` objects.
- **Inline conditionals** — `a if cond else b`.
- **Filters** — `value \| filter` and `value \| filter(args)`; pipelines chain left-to-right. Filters accept [keyword arguments](#filter-keyword-arguments).
- **`is` tests** — `value is name` and call forms such as `equalto(…)` / `sameas(…)` where supported.
- **Calls** — macros, `super()`, `caller()`, and built-in globals such as `range`, `cycler`, `joiner` (see [JavaScript API](../javascript-api/) for globals and custom behavior).

**Slices:** Jinja-style array slices (e.g. `arr[1:4]`, `arr[::2]`) are accepted without a separate “compat” install — unlike stock `nunjucks`, which needs `installJinjaCompat()` for that syntax.

Built-in **filter** names and behavior are listed in the [Node.js API reference](../../api/) (TypeDoc). The set is large and growing; if something differs from Nunjucks, check [Limitations](../limitations/).

## Filter keyword arguments

Pipes and `{% filter %}` blocks accept keyword arguments in both synchronous and asynchronous renders:

```jinja
{{ content | myFilter(a=1, b=2) }}
{{ content | myFilter("prefix", a=1, b=2) }}
{% filter myFilter(a=1, b=2) %}Hello {{ name }}{% endfilter %}

{{ users | sort(reverse=true, case_sensitive=false, attribute="name") }}
{{ "ff" | int(base=16) }}
{{ value | int(default=0) }}
```

Place keyword arguments after any positional arguments. The built-in `int` filter unpacks `default` and `base`; `sort` unpacks `reverse`, `case_sensitive`, and `attribute`. Other built-in filters expect positional arguments (for example, `join(", ")`), as in Nunjucks.

Custom filters registered with `addFilter` or `addAsyncFilter` receive one trailing object, matching Nunjucks:

```js
env.addFilter('myFilter', (input, ...args) => {
  const last = args[args.length - 1]
  const kwargs = last && typeof last === 'object' && last.__keywords === true ? last : {}
  return input + ' [' + (kwargs.a ?? '') + ', ' + (kwargs.b ?? '') + ']'
})
```

For `content | myFilter("prefix", a=1, b=2)`, the callback receives `content`, `"prefix"`, and `{ a: 1, b: 2, __keywords: true }`. When no keyword arguments are passed, no trailing object is added. See [JavaScript API](../javascript-api/#globals-filters-tests).

## `{% … %}` tags

Supported constructs include:

- **`if` / `elif` / `else` / `endif`** — including `elseif` alias.
- **`for` / `else` / `endfor`** — single or multiple loop variables, tuple unpack, `key, value` over objects (stable key order), `loop.*` (`index`, `index0`, `first`, `last`, `length`, `revindex`, `revindex0`), optional `{% else %}` when the sequence is empty.
- **`switch` / `case` / `default` / `endswitch`** — including fall-through behavior for empty `case` bodies (JavaScript-style).
- **`set`** — `{% set x = expr %}`, multi-target `{% set a, b = expr %}`, and block capture `{% set x %}…{% endset %}` with frame rules aligned to Nunjucks.
- **`include`** — expression template name; `ignore missing`; optional `without context` / `with context` (see [Limitations](../limitations/) for nuances vs upstream).
- **`extends`**, **`block` / `endblock`**, **`{{ super() }}`** — multi-level inheritance.
- **`macro` / `endmacro`** — defaults and keyword arguments at call sites.
- **`import` / `from`** — namespaces, imported macros, and top-level `{% set %}` exports.
- **`call` / `endcall`**, **`caller()`** — optional caller argument lists on the opening `{% call %}` tag.
- **`filter` / `endfilter`** — block filtered as a whole; accepts positional and [keyword arguments](#filter-keyword-arguments), dotted filter names, and `)` inside quoted arguments.
- **`raw` / `endraw`**, **`verbatim` / `endverbatim`** — literal regions; nesting is balanced like Nunjucks.

### Relative template paths

`{% extends %}`, `{% include %}`, `{% import %}`, and `{% from %}` resolve names that start with `./` or `../` against the directory of the template that defines the reference. This applies to synchronous and asynchronous rendering, including references computed at runtime.

```jinja
{# pages/home.njk #}
{% extends "../layouts/base.njk" %}
{% block body %}
  {% include "./card.njk" %}
  {% include "shared/footer.njk" %}
  {% import "./macros.njk" as macros %}
  {% from "../shared/helpers.njk" import helper %}
{% endblock %}
```

`./card.njk` loads `pages/card.njk`, while `../layouts/base.njk` loads `layouts/base.njk`. A bare name such as `shared/footer.njk` is looked up from the loader root instead.

- An inherited `{% block %}` resolves relative references against the template that defined that block, including when calling `super()`. Each step of a multi-level `extends` chain resolves against its own template.
- An imported macro uses the template where the macro was defined. The body passed to a `caller()` uses the template containing that body.
- Included and imported templates resolve their own relative references.
- With multiple search roots, relative references stay in the root that supplied the referring template. If that template is reached through a symbolic link inside the root, its relative references resolve beside the link.
- Paths that escape every allowed filesystem root are rejected. References passed directly to `renderTemplate` or from an inline `renderString` have no containing named template.

### Async tags

The following tags are supported inside **async render** (`renderStringAsync` / `renderTemplateAsync`). Using them with the synchronous `renderString` raises an error directing you to the async API.

- **`asyncEach` / `endeach`** — sequential iteration, same behavior as `for` but signals async intent. `{% asyncEach item in items %}{{ item }}{% endeach %}`.
- **`asyncAll` / `endall`** — parallel-intent iteration (currently sequential in Runjucks, matching Nunjucks behavior). `{% asyncAll item in items %}{{ item }}{% endall %}`.
- **`ifAsync` / `endif`** — conditional that may depend on async-resolved values. `{% ifAsync show %}visible{% endif %}`.

## Whitespace control

Nunjucks-style trim markers work: `{%-`, `-%}`, `{{-`, `-}}`, and comments such as `{#- … -#}` (for example, `a {#- note -#} b` renders `ab`). These interact with **`trimBlocks`** / **`lstripBlocks`** on the environment (see [JavaScript API](../javascript-api/)). Block-tag trimming does not apply the same rules to comment-only lines as to `{% %}` tags; `endraw` / `endverbatim` closing tags follow upstream newline behavior.

## Custom tag extensions

Register opening tag names (and optional closing names) on the environment; your **`process(context, args, body)`** runs when those tags appear. This is a **declarative** model — not the Nunjucks extension API that customizes parsing in JavaScript. By default, extension output follows the environment's autoescape setting. Register a trusted extension with `addExtension(…, { autoescape: false })` to emit its returned value without escaping; block bodies are still escaped normally. See [JavaScript API](../javascript-api/#custom-tags-addextension).

## When in doubt

Use the [Nunjucks templating docs](https://mozilla.github.io/nunjucks/templating.html) for language concepts, then verify against Runjucks behavior or the [Limitations](../limitations/) page. A detailed parity backlog for maintainers lives in the GitHub repo ([`ai_docs/NUNJUCKS_PARITY.md`](https://github.com/Nikolay-Pomytkin/runjucks/blob/main/ai_docs/NUNJUCKS_PARITY.md)).
