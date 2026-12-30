---
title: JavaScript API
description: configure, Environment, templates, maps, and extensions — how to use Runjucks from Node.js.
---

Types ship in `index.d.ts`; the [generated API reference](../../api/) is the source for signatures. Below is a **usage-oriented** overview without repeating every parameter.

## Top-level helpers

| Export | Role |
|--------|------|
| `renderString(template, context)` | Render a string with the **default** environment (see `configure`). |
| `configure(path?, options?)` | Create the module default `Environment` (Nunjucks-style). `path` may be a directory or an array of directories searched in order; a plain object first argument is treated as options. `options.express` registers the environment on an Express app. Returns that environment. |
| `render(name, context)` | Render a **named** template from the default environment’s active loader. |
| `reset()` | Clear the module default environment (mainly for tests). |
| `compile(src, env?, path?, eagerCompile?)` | Build a `Template` from source; optional env and eager validation. |
| `serializeContextForRender` | From **`@zneep/runjucks/serialize-context`** — converts `Map` / `Set` (and nested values) to JSON-friendly data for `context`. |
| `fetchTemplateMap` | From **`@zneep/runjucks/fetch-template-map`** — `async` helper: given `{ name, url }[]` and optional settings, returns a **`name → source`** object for **`setTemplateMap`** after **`fetch`**. See [Remote templates](#remote-templates). |
| `installJinjaCompat` | From **`@zneep/runjucks/install-jinja-compat`** — **no-op**; Nunjucks needs this call for slice syntax; Runjucks does not. Safe to import when porting apps that still call it. |
| `renderWithCallback` / `renderWithCallbackAsync` | From **`@zneep/runjucks/render-with-callback`** — invoke **`(err, html)`** callbacks wrapping **`renderTemplate`** / **`renderTemplateAsync`** (optional migration sugar; core APIs remain sync / Promise). |

## `Environment`

Create with `new Environment()` or use the instance returned by `configure()`.

### Rendering

- **`renderString(template, context)`** — Render inline source. Context is a plain object; values should be JSON-serializable for predictable behavior. The environment **caches parsed templates** when the same source string is rendered again with unchanged lexer/parser settings (custom delimiters, `trimBlocks`, registered extensions, etc.).
- **`setTemplateMap({ name: source, … })`** — Provide in-memory templates for `{% include %}`, `{% extends %}`, `{% import %}`, `{% from %}`, `renderTemplate`, and `getTemplate`. Replacing the map clears the named-template parse cache for that environment.
- **`setLoaderRoot(path)`** — Load named templates from a directory on disk. Prefer an absolute path; a relative directory is resolved against the current working directory, and an empty path refers to the working directory itself. Template names use forward slashes. `..` segments are normalized (so `pages/../layout.njk` works), and absolute names are accepted, as long as the result stays inside the root. Paths and symbolic links that escape the root are rejected. Absolute names may use either the configured root path or its canonical path when the root itself is a symbolic link. Replaces any previous loader (`setTemplateMap` or an earlier `setLoaderRoot`). See [Limitations](../limitations/) for Express and security notes.
- **Multiple filesystem roots** — `configure(['/path/to/theme', '/path/to/shared'])` searches directories in order and loads the first matching file. Duplicate roots are searched once, and a directory that does not exist yet becomes usable if it is created later. Relative references remain in the root that supplied the referring template. Same containment rules apply to every root. Rust embedders can use `FileSystemLoader::with_roots` (see [Multiple loaders and caching in Rust](#rust-loaders)).
- **`setLoaderCallback(fn)`** — Synchronous **`(name: string) => string | null | undefined | { src: string, path?: string }`** (main thread). `null` or `undefined` means a missing template, which `{% include … ignore missing %}` skips. An optional non-empty `path` is the absolute file path or logical template path used to resolve relative references from that template; without it, the requested template name is used. Returning a later result without `path`, a missing result, or an error clears previously recorded path metadata for that name. Invalid return values are errors. Replaces any previous loader. Calls the callback on every load and does not use per-name parse caching. For remote templates, prefetch the sources first.
- **`invalidateCache()`** — Clears **named** and **inline** parse caches (Nunjucks-style `invalidateCache`). Replacing the loader via `setTemplateMap` / `setLoaderRoot` / `setLoaderCallback` clears only the named-template cache.
- **`renderTemplate(name, context)`** — Render a template from the active loader (map or disk).
- **`getTemplate(name, eagerCompile?, …)`** — Load a `Template` instance and fail immediately if it does not exist. With `eagerCompile`, invalid source also fails early. Supports Nunjucks callback overloads; see [`Template`](#template).
- **`render(name, context?, callback?)`** — Nunjucks-compatible named-template rendering. `renderTemplate` remains available as the original Runjucks method.

### `Template`

`new Template(src, env?, path?, eagerCompile?)` or `compile(…)` returns a template with `render(context?, callback?)`, `renderAsync(context?)`, and `compile()`. The Rust engine **parses once per `Template` instance** (lazy on first `render`, or immediately when **`eagerCompile`** is true) and reuses the parsed AST on later renders. **Runtime options** such as **`setAutoescape`** still apply on each render.

As in Nunjucks, omitting `env` or passing `null` creates a separate environment that loads templates from `views`. Pass the environment returned by `configure()` to use that configuration. `template.env` refers to the associated environment. The source may also be a Nunjucks descriptor `{ type: 'string', obj: '…' }`.

The `path` argument identifies the template in errors and anchors relative `include`, `extends`, `import`, and `from` references. Omitted, `undefined`, and `null` contexts are treated as empty contexts.

```js
const page = runjucks.compile('{% include "./part.njk" %}{{ title }}', env, 'pages/index.njk')
const html = page.render({ title: 'Home' })

page.render((err, html) => { /* ... */ })
page.render({ title: 'Home' }, (err, html) => { /* ... */ })
const asyncHtml = await page.renderAsync({ title: 'Home' })

env.getTemplate('pages/index.njk', (err, template) => { /* ... */ })
env.render('pages/index.njk', { title: 'Home' }, (err, html) => { /* ... */ })
env.renderString('{{ title }}', { title: 'Home' }, (err, html) => { /* ... */ })
```

Rendering callbacks are invoked asynchronously and support the asynchronous rendering features available to `renderAsync()`. `getTemplate()` callbacks run when the synchronous loader completes, as in Nunjucks. `env.getTemplate(name, eagerCompile, parentName, ignoreMissing)` resolves a relative name against `parentName` and can return an empty template when the requested template is missing.

## Context and `throwOnUndefined`

By default, missing variables render as empty. With **`throwOnUndefined: true`** (via `configure`), accessing an undefined name is an error. **`undefined` and `null`** from JavaScript both participate in the same JSON-style model the engine uses — treat them with the same expectations as in [Limitations](../limitations/).

## Performance

For practical guidance (caching, release builds, measuring), see **[Performance](../performance/)**. The engine caches parsed templates and applies Rust-side optimizations automatically; the page explains what that means for Node apps.
