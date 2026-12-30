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
| `installJinjaCompat` | From **`@zneep/runjucks/install-jinja-compat`** — enables Jinja constants `True`, `False` and `None` and returns an uninstall function. Array slices work without calling it. |
| `renderWithCallback` / `renderWithCallbackAsync` / `renderStringWithCallback` / `renderStringWithCallbackAsync` | From **`@zneep/runjucks/render-with-callback`** — invoke `(err, html)` callbacks for named or inline templates. The context may be omitted by passing the callback directly as the third argument. |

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

### Template caching

- **`setTemplateMap`** — Parsed templates are cached by name. Call `setTemplateMap` again to change the templates.
- **Filesystem loaders** — Files are read again on every render. The parsed AST is reused only if the loaded source is unchanged, so edits to both the entry template and templates it includes, extends, or imports appear on the next render.
- **`setLoaderCallback`** — The callback runs on every load; its parsed templates are not cached by name.
- Changing lexer/parser settings, such as custom delimiters or registered extensions, prevents reuse of parsed templates created with the old settings.

`configure` accepts Nunjucks’ `noCache` and `watch` options for migration compatibility. They do not change Runjucks’ caching behavior, and no filesystem watcher is installed.

Errors from loading, parsing, or rendering a named template are prefixed with the template name, for example `(pages/home.njk)`, unless the error already names it. See [Relative template paths](../syntax/#relative-template-paths) for composition rules.

### Remote templates

```js
const { Environment } = require('@zneep/runjucks')
const { fetchTemplateMap } = require('@zneep/runjucks/fetch-template-map')

const env = new Environment()
const controller = new AbortController()
const templates = await fetchTemplateMap(
  [
    { name: 'pages/home.njk', url: 'pages/home.njk' },
    { name: 'pages/nav.njk', url: 'pages/nav.njk' },
  ],
  {
    baseUrl: 'https://example.com/templates/',
    concurrency: 4,
    fetchOptions: { signal: controller.signal },
    ignoreMissing: true,
  },
)
env.setTemplateMap(templates)
console.log(env.renderTemplate('pages/home.njk', {}))
```

| Option | Behavior |
|--------|----------|
| `baseUrl` | Resolve relative URLs against this base using standard URL rules. Keep the trailing slash when the base is a directory. |
| `fetch` | Custom fetch implementation; defaults to global `fetch`. |
| `fetchOptions` | Request options passed to every request, such as headers or an abort `signal`. |
| `concurrency` | Maximum simultaneous requests; a positive integer, default `1` (sequential). |
| `ignoreMissing` | Omit templates that return HTTP 404 or 410; default `false`. |

The helper validates all entries before starting requests. Other HTTP errors reject with an error carrying `status` and `url`. A failure stops pending requests. When duplicate template names are supplied, the later entry determines the result. Template names such as `__proto__` are stored as ordinary own properties. Refetch and call `setTemplateMap` again to refresh remote templates.

### Rust loaders

Rust embedders assign loaders to the public `Environment::loader` field:

- `FileSystemLoader::new(root)` loads from one directory. `FileSystemLoader::with_roots(roots)` searches several directories in order.
- `FileSystemLoader::with_no_cache(true)` disables caching of parsed filesystem templates. Files are re-read on every load either way.
- `runjucks_core::loader::SourceLoader::new(…)` wraps a callback returning `Ok(Some(TemplateSource { src, path, no_cache }))` or `Ok(None)` for a missing template. `path` anchors relative references, and `no_cache` disables parse caching for that source.
- Replacing a Rust loader directly does not reuse cached parses from the previous loader, even if the new loader occupies the same memory address. Stable loaders such as maps are cached until the loader changes; filesystem loaders compare the current source on each load.

### Options

- **`setAutoescape` / `setDev` / `setRandomSeed`** — Autoescape HTML in outputs, dev flag (reserved), and a fixed seed for `| random` in tests. **`setAutoescape` accepts only a boolean.**
- **`configure({ autoescape?, dev?, throwOnUndefined?, trimBlocks?, lstripBlocks?, tags? })`** — Instance method; mirrors Nunjucks’ `configure` for these flags. **`autoescape`** accepts **boolean, string, number, or `null`** and is normalized with **JavaScript-like truthiness** (same idea as Nunjucks’ `suppressValue`): `false`, `0`, `""`, and `null` turn escaping **off**; other values (including non-empty strings such as `"html"`) turn it **on**. The Rust engine stores a **single boolean** per environment. Individual custom extensions can opt out of escaping their own output ([custom tags](#custom-tags-addextension)); there is no autoescape switch based on filename extensions (see [Limitations](../limitations/)). **`tags`** sets custom delimiters (`blockStart`, `blockEnd`, `variableStart`, `variableEnd`, `commentStart`, `commentEnd`).

### Globals, filters, tests

- **`addGlobal(name, value)`** — JSON-serializable values **or** a **JavaScript function** invoked when the template calls `name(…)` (keyword arguments follow Nunjucks: trailing object). See [Limitations](../limitations/) for context vs globals.
- **`addFilter(name, fn)`** — `(input, ...args) => any`. Overrides a built-in filter with the same name. Runs **synchronously** during render. [Keyword arguments](../syntax/#filter-keyword-arguments) arrive as a trailing object with `__keywords: true`.
- **`addTest(name, fn)`** — `(value, ...args) => boolean` (truthy return). Used for `is` tests and for `select` / `reject`. Built-in test names still use built-in implementations.

### Async rendering

Runjucks supports Promise-based async rendering, matching the Nunjucks async API surface:

- **`renderStringAsync(template, context)`** — Returns `Promise<string>`. Supports all sync features plus async-only tags (`asyncEach`, `asyncAll`, `ifAsync`) and async filters/globals.
- **`renderTemplateAsync(name, context)`** — Same as above for named templates from the active loader.
- **`addAsyncFilter(name, fn)`** — Register an async filter `(input, ...args) => any`. Available in both sync and async render paths.
- **`addAsyncGlobal(name, fn)`** — Register an async global callable `(...args) => any`. Available in both sync and async render paths.

```js
const env = new Environment();
env.setTemplateMap({ 'page.html': '{% asyncEach item in items %}{{ item | shout }}{% endeach %}' });

env.addAsyncFilter('shout', (val) => String(val).toUpperCase());

const result = await env.renderTemplateAsync('page.html', { items: ['a', 'b', 'c'] });
// => "ABC"
```

The async renderer supports the same composition and value rules as the synchronous renderer, including [relative template paths](../syntax/#relative-template-paths), multi-level inheritance, and [filter keyword arguments](../syntax/#filter-keyword-arguments). Output from expressions, `asyncEach` / `asyncAll` loops, and includes is written directly to the result buffer.

#### Callback return values

Callbacks registered with `addFilter`, `addAsyncFilter`, `addGlobal`, or `addAsyncGlobal` handle these return values the same way in synchronous and asynchronous renders:

- **Nunjucks `SafeString`** — Returning `new nunjucks.runtime.SafeString('<b>Hello</b>')` preserves its safe-string status, so the HTML is emitted without escaping under autoescape. A plain object such as `{ val: '<b>Hello</b>' }` is not treated as a safe string.
- **`undefined`** — Renders as empty output, and `| default("fallback")` can replace it.

```js
const nunjucks = require('nunjucks') // only needed for its SafeString class

env.addAsyncFilter('label', () => new nunjucks.runtime.SafeString('<b>Hello</b>'))
env.addAsyncGlobal('nothing', () => undefined)

await env.renderStringAsync('{{ "" | label }}[{{ nothing() }}] {{ nothing() | default("fallback") }}', {})
// => "<b>Hello</b>[] fallback"
```

A `SafeString` passed directly **in the render context** is not preserved as safe HTML; only callback return values receive this conversion.

> **Note:** Rendering executes synchronously on the calling thread; the result is wrapped in an already-resolved Promise. This matches the Nunjucks callback API surface but does not yield the event loop during render. JS callbacks registered via `addAsyncFilter` / `addAsyncGlobal` must be **synchronous** functions (not `async` functions) — the "async" refers to the render mode, not the callback. Passing an `async` function will produce a clear error at render time. If that returned Promise rejects, Runjucks attaches a handler to avoid an unhandled rejection; the render itself still reports the error.

### Custom tags (`addExtension`)

```js
env.addExtension(
  'myExtensionName',
  ['tagOne', 'tagTwo'],
  { tagOne: 'endtagOne' }, // optional: opening tag → closing tag name
  (context, argsString, body) => {
    // body is null for simple tags; a string for block tags
    return '…'
  },
  { autoescape: false } // optional: omit or true to escape output when env autoescape is on
)
```

By default, extension output is HTML-escaped whenever the environment's `autoescape` is on. Pass **`{ autoescape: false }`** (or `false`) as the optional 5th argument to emit that extension's output verbatim, matching Nunjucks' `ext.autoescape = false`. Only boolean `false` opts out. This applies to both synchronous and asynchronous rendering. A block tag's body is still rendered with the environment's normal escaping:

```js
env.addExtension('notice', ['notice'], { notice: 'endnotice' },
  (context, args, body) => '<aside>' + body + '</aside>',
  { autoescape: false })

env.renderString('{% notice %}{{ value }}{% endnotice %}', { value: '<b>Hi</b>' })
// => "<aside>&lt;b&gt;Hi&lt;/b&gt;</aside>"
```

Only opt out for trusted extension output. Registering the same extension again without the option restores the default escaping behavior.

Tag **parsing** is fixed in the engine; your callback only **produces output** from the already-parsed arguments and optional inner body. This differs from Nunjucks’ JavaScript `parse()` hook for extensions.

### `getExtension` (introspection)

- **`getExtension(name)`** returns **`{ name, tags, blocks, autoescape }`** when a custom extension is registered, or **`null`** if not. **`tags`** lists opening tag names (**sorted** for stable output); **`blocks`** maps an opening tag name to its closing tag name (for block-style tags only). This object is for **tooling and tests** — it does not expose the underlying Rust or JavaScript `process` callback. Nunjucks’ **`getExtension`** returns the **live extension object** (including any `parse` hook); Runjucks only exposes this **descriptor**, not parser hooks or the same object identity as upstream.

## Express (optional)

Use `configure` with `express`, or call `env.express(app)`, for Nunjucks-style integration:

```js
const express = require('express')
const path = require('node:path')
const { configure } = require('@zneep/runjucks')

const app = express()
const env = configure(
  [path.join(__dirname, 'views'), path.join(__dirname, 'shared-views')],
  { express: app, autoescape: true },
)
app.set('view engine', 'njk')

app.get('/', (req, res) => {
  res.locals.title = 'Site title'
  res.render('pages/home', { title: 'Hi' }) // title is "Hi"
})
```

`env.express(app)` keeps the environment’s existing loader. If none is configured, it uses `app.get('views')`, falling back to `./views`. It renders view names directly, so an explicit filename with any extension works (for example, `res.render('page.html')`). A view name without an extension gets the default `view engine` extension. The environment is available as `app.get('runjucksEnv')` and `app.get('nunjucksEnv')`.

Alternatively, `expressEngine` registers an Express `app.engine` handler:

```js
const express = require('express')
const { expressEngine } = require('@zneep/runjucks/express')

const app = express()
app.set('views', ['/path/to/views', '/path/to/shared-views'])
app.set('view engine', 'njk')
expressEngine(app, { ext: ['njk', 'html'] })

app.get('/', (req, res) => {
  res.render('home', { title: 'Hi' })
})
```

`expressEngine` creates a new `Environment`, applies optional `configure` options such as `expressEngine(app, { configure: { trimBlocks: true } })`, and uses `opts.views` or `app.get('views')` as the template directory or directories. Multiple roots are searched in order. `ext` defaults to `njk` and accepts a string or an array of extensions. Unlike `env.express(app)`, this helper only handles the extensions it registers.

Both integrations map rendered filenames back to their view directories, including when a view directory is reached through a symbolic link. `expressEngine` gives explicitly configured `opts.views` priority when mapping those filenames. Templates and symbolic links outside the configured roots cannot be loaded.

View data is merged by Express with precedence **render options > `res.locals` > `app.locals`**. The result is converted with **`JSON.parse(JSON.stringify(…))`**, so functions often attached by Express are dropped and only JSON-compatible data reaches the engine.

In `expressEngine`, when **`app.get('view cache') === false`** (common in development), **`invalidateCache()`** runs before each render by default; set **`invalidateOnViewCacheOff: false`** on `expressEngine` options to disable this. Filesystem edits are detected because files are re-read on every render. Both integrations render **synchronously** and pass the result or error to Express through its view callback.

## `Template`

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
