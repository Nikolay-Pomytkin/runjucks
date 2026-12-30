# Per-extension autoescape (and per-template note)

This note tracks the **per-extension autoescape** item from [`NUNJUCKS_PARITY.md`](NUNJUCKS_PARITY.md).

## Status

- **Per-extension `autoescape: false` opt-out — Shipped.**
  - **Rust core:** `Environment::register_extension_with_autoescape(name, tag_specs, handler, autoescape)` (plus `Environment::extension_autoescape(name)` and `ExtensionDescriptor::autoescape`). `Environment::register_extension` keeps its existing signature and defaults `autoescape` to `true`.
  - **Sync & async renderers:** [`renderer.rs`](../native/crates/runjucks-core/src/renderer.rs) and [`async_renderer/nodes.rs`](../native/crates/runjucks-core/src/async_renderer/nodes.rs) escape `Node::ExtensionTag` output iff `env.autoescape && ext.autoescape`, matching Nunjucks 3.2.4's `suppressValue(res, ext.autoescape && env.opts.autoescape)`.
  - **Node NAPI:** `env.addExtension(name, tags, blocks, process, options?)` accepts an optional 5th argument `{ autoescape?: boolean }` (or a bare boolean). Mirroring Nunjucks `compileCallExtension`, only boolean `false` disables escaping; omitting the argument or passing `undefined` / `null` / a non-boolean keeps the default `true`. `env.getExtension(name)` includes `autoescape: boolean`.
  - **Tests:** [`__test__/per-template-autoescape-spike.test.mjs`](../__test__/per-template-autoescape-spike.test.mjs) (direct parity matrix against `nunjucks@3.2.4`, sync + async, simple + block tags, descriptor + re-registration), [`__test__/extensions.test.mjs`](../__test__/extensions.test.mjs), and [`native/crates/runjucks-core/tests/extensions.rs`](../native/crates/runjucks-core/tests/extensions.rs).
- **Per-template filename autoescape rules — Still deferred (not in Nunjucks 3.2.4 runtime).**
  - In `nunjucks@3.2.4`, `opts.autoescape` is a single environment-level truthy/falsy flag (not a filename rule table). Per-filename rules remain a separate future design decision if ever requested.

## Nunjucks 3.2.4 reference semantics

- **Global flag:** `Environment` stores `opts.autoescape` (truthy/falsy in JS, default `true`). Normal interpolations call `runtime.suppressValue(val, env.opts.autoescape)`.
- **Extension tags:** In [`compiler.js` (`compileCallExtension`)](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/compiler.js) and [`nodes.js` (`CallExtension`)](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/nodes.js):
  - `var autoescape = typeof node.autoescape === 'boolean' ? node.autoescape : true;`
  - Emits `runtime.suppressValue(res, autoescape && env.opts.autoescape)` for both sync and async extensions.
  - Block extension bodies are still rendered (and escaped) under `env.opts.autoescape`; only the extension handler's returned string is exempt when `ext.autoescape === false`.
- **Upstream test:** `nunjucks/tests/compiler.js` — *“should not autoescape when extension set false”* — expects raw `<b>Foo</b>` with global autoescape on.
