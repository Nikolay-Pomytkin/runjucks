# Nunjucks parity backlog

**Audience:** maintainers porting behavior and tracking gaps vs [Nunjucks](https://mozilla.github.io/nunjucks/). For **users**, see the Starlight site ([`docs/src/content/docs/guides/`](../docs/src/content/docs/guides/)) — **Template language**, **JavaScript API**, **Limitations** — and the repo **README** for install/build. This file keeps **implementation references** and **checkboxes**; it is not the public product doc. Status reviewed against `main` through **#27** (`9a553b5`); open pull requests are not included.

**Scope vs mozilla.io docs:** The official site documents the **full Nunjucks product** — async tags, callback/promise APIs, **precompile**, **browser** bundles, and extension `parse()` hooks. Runjucks is **Node-native** with a **sync-first** API and an optional **Promise-based async path** (`renderStringAsync`, `renderTemplateAsync`, `addAsyncFilter` / `addAsyncGlobal`, tags `asyncEach` / `asyncAll` / `ifAsync`). **Precompile**, **browser** bundles, and Nunjucks’ **callback-style** async `render` (no Promises) remain **P3** / non-goals unless the roadmap changes ([P3_ROADMAP.md](P3_ROADMAP.md)). Near–**100% parity** below means **that sync language + builtins + documented Node API subset**, not every feature on [templating.html](https://mozilla.github.io/nunjucks/templating.html) and [api.html](https://mozilla.github.io/nunjucks/api.html).

**External references (language & API):**

- [Templating](https://mozilla.github.io/nunjucks/templating.html) — tag/expression syntax.
- [API](https://mozilla.github.io/nunjucks/api.html) — `configure`, `Environment`, loaders, `compile`, async rendering, extensions, precompile, `installJinjaCompat`.

**Priorities:**

| Tier | Meaning |
|------|---------|
| **P0** | Unblocks real-world templates; ship first |
| **P1** | Common Nunjucks usage; important for adoption |
| **P2** | Ecosystem / DX; nice-to-have for parity |
| **P3** | Advanced / async; explicitly deferred |

---

## Recently shipped parity

| Feature | Status | Implementation / tests |
|---------|--------|------------------------|
| Filter keyword arguments on `\|` and `{% filter %}` | Shipped (#21) | Sync + async; custom filters receive a trailing `__keywords: true` object; `int` and `sort` unpack named arguments. |
| Trailing-dot floats and scientific notation | Shipped (#21) | `1.` matches Nunjucks; `1e3` / `1.5e-2` are Runjucks extensions beyond Nunjucks 3.2.4. |
| Per-extension `autoescape: false` | Shipped (#19) | `addExtension(…, { autoescape: false })`; [`PER_TEMPLATE_AUTOESCAPE.md`](PER_TEMPLATE_AUTOESCAPE.md). Per-filename rules remain deferred. |
| Relative `extends` / `include` / `import` / `from` | Shipped (#20, #27) | `./` and `../` resolve against the defining template, block, or macro. |
| Multi-root filesystem loaders and Express | Shipped (#20, #27) | `configure([…])`, `env.express(app)`, `expressEngine`; render options override `res.locals`, which override `app.locals`. |
| `fetchTemplateMap` | Shipped; extended in #27 | Base URLs, custom fetch and request options, bounded concurrency, cancellation, optional skipping of 404/410. |
| Loader cache invalidation | Shipped (#27) | Replacing a Rust loader cannot reuse the previous loader’s cached parse; filesystem and Rust custom loaders support disabling the parse cache. |
| Async renderer and callback return values | Shipped (#22) | Sync and async callbacks preserve returned Nunjucks `SafeString` values and treat returned `undefined` as undefined. |

Details for users: [Template language](../docs/src/content/docs/guides/syntax.md) and [JavaScript API](../docs/src/content/docs/guides/javascript-api.md).

## Prioritized Nunjucks API parity queue

**Maintainer action order** for closing gaps vs the [Nunjucks API](https://mozilla.github.io/nunjucks/api.html) and loader ecosystem. Tiers match **Priorities** above. The **API surface matrix** is in [Nunjucks API surface](#nunjucks-api-surface-high-level-matrix); deferred product tracks are in [P3_ROADMAP.md](P3_ROADMAP.md).

### P2 — Ecosystem / drop-in DX (highest ROI for “more like Nunjucks npm”)

1. **HTTP(S) / URL loading** — **Done (recipe + helper):** [Limitations](../docs/src/content/docs/guides/limitations.md) documents fetch → map → `setTemplateMap` / `setLoaderCallback`; **`@zneep/runjucks/fetch-template-map`** implements `fetchTemplateMap`; tests in [`__test__/loader-url-pattern.test.mjs`](../__test__/loader-url-pattern.test.mjs). No native HTTP loader in Rust (by design).
2. **`configure` / `autoescape` depth** — **Done (JS truthiness):** `configure({ autoescape })` accepts boolean / string / number / `null` and normalizes to one engine boolean (Nunjucks-style truthiness); **`setAutoescape`** stays boolean-only. Documented in [limitations](../docs/src/content/docs/guides/limitations.md) and [JavaScript API](../docs/src/content/docs/guides/javascript-api.md); tests in [`__test__/configure-autoescape.test.mjs`](../__test__/configure-autoescape.test.mjs). **Per-extension** `autoescape: false` opt-out is **shipped** (`addExtension(..., { autoescape: false })`); per-filename autoescape rules are not part of Nunjucks 3.2.4 and remain deferred.
3. **`runjucks/express` vs `nunjucks.express`** — **Shipped:** `env.express(app)` / `configure(path, { express: app })` and `expressEngine` both support multiple roots; render options take precedence over `res.locals` and `app.locals`. [`__test__/express.test.mjs`](../__test__/express.test.mjs) covers missing view → 500, `configure.trimBlocks`, `view cache` off + parse invalidation, **`res.locals` JSON round-trip** (functions stripped), and **error middleware** receiving render errors. Multi-root and symlink cases are covered by [`__test__/loader-express-parity.test.mjs`](../__test__/loader-express-parity.test.mjs) and [`__test__/loader-parity.test.mjs`](../__test__/loader-parity.test.mjs). Remaining difference: `expressEngine` handles only registered extensions; use `env.express(app)` for arbitrary extensions.
4. **`getExtension`** — **Stub by design** (`name`, `tags`, sorted `tags`, `blocks`, `autoescape`); the Rust registry does not store **priority** / arbitrary ids — nothing to expose beyond [`ExtensionDescriptor`](../native/crates/runjucks-core/src/environment.rs). Docs: [JavaScript API](../docs/src/content/docs/guides/javascript-api.md). **`parse()`-style objects** remain out of scope.

### P3 — Large effort or different product shape

1. **Callback-only async `render(name, ctx, cb)`** — Core exposes **Promise** APIs; optional JS adapters [`render-with-callback.js`](../render-with-callback.js) wrap **`renderTemplate`** / **`renderTemplateAsync`** with **`(err, html)`** ([P3_ROADMAP.md](P3_ROADMAP.md)).
2. **`precompile` / `precompileString` / `PrecompiledLoader`** — Upstream emits JS for Nunjucks’ runtime; Runjucks uses a Rust AST — needs a **codegen or WASM** story, not a small NAPI tweak.
3. **Browser bundle (UMD / ESM) / WASM target** — Distribution and loader story for non-Node hosts.
4. **`installJinjaCompat()`** — **Shipped (no-op):** [`install-jinja-compat.js`](../install-jinja-compat.js); slices and most Jinja-like syntax already work without calling it.
5. **`addExtension` with `parse(parser, nodes)`** — Nunjucks parser-hook extensions; Runjucks uses **declarative** `addExtension` + `process(…)` instead (no plan to clone the JS parser API).
6. **Parallel `asyncAll`** — Runjucks runs **`asyncAll` sequentially** for deterministic output; true overlap would be new semantics.

### Ongoing / test-driven (not one API ticket)

- **ECMAScript `Map` / `Set` in context** — Core is JSON-shaped through NAPI; use objects/arrays or [`serialize-context`](../serialize-context.js) until a bounded bridge is a product priority.
- **Safe-string / `copySafeness` and filter chains** — **Hardened (P1):** `copySafeness` now matches Nunjucks 3.2.4 across `capitalize`, `center`, `indent`, `nl2br`, `striptags`, `title`, `trim`, `truncate`, `replace` (literal preserves safeness, RegExp returns plain string), fused/variable filter fast-paths (`upper`/`lower` drop safeness), `length` on safe/undefined, `SafeString == string`, and `SafeString is iterable`.
- **RegExp** — Rust `regex` with documented flags; full ECMAScript `RegExp` parity is a non-goal except where tests require it.
- **`include` / `import` / `extends` edge cases** — **Hardened (P1):** 3-level `extends` chains now render the root ancestor AST (fixing middle-template block skips and dynamic parent chain root content), nested `{% block %}` definitions participate in `super()`, and top-level `{% set %}` in child templates extending a parent is executed before parent rendering. See **Tags → Partial**.

---

## Roadmap: “partial parity” (prioritized)

Features that are **mostly** implemented but differ from Nunjucks in edge cases — or need deliberate sequencing. **Do not** tackle all of these at once; pick **one track** until shipped.

| Wave | Focus | Rationale |
|------|--------|-----------|
| **1 — P1** | **Live `addGlobal` callables** (JS functions from Node; Rust `add_global_callable` for tests) | **Shipped** — unblocks migrations (`{{ fn(…) }}`); see **P1 spec** below. |
| **2** | **`{% import %}` / `{% from %}` exports** — multi-target `{% set %}`, block `{% set %}…{% endset %}` as exports | **Shipped** — [`eval_exported_top_level_sets`](../native/crates/runjucks-core/src/renderer.rs) / [`collect_top_level_set_exports`](../native/crates/runjucks-core/src/renderer.rs); Rust tests in [`import_from.rs`](../native/crates/runjucks-core/tests/import_from.rs); **conformance** IDs `tag_import_multi_target_export`, `tag_import_block_set_export`, `tag_from_import_multi_and_block`, `tag_import_chained_top_level_sets` in [`tag_parity_cases.json`](../native/fixtures/conformance/tag_parity_cases.json) (also on [`perf/conformance-allowlist.json`](../perf/conformance-allowlist.json)). |
| **3 — P2** | Loaders, Express, optional `getExtension` | **Shipped (Node loaders + Express)** — **`setLoaderRoot`** (filesystem), multi-root **`configure`**, relative template references, **`setTemplateMap`**, **`setLoaderCallback`** (sync JS with optional `{ src, path }`), optional **`runjucks/express`**, **`getExtension`** descriptor. **HTTP(S):** no Rust `http:` loader — use **`fetch`** + **`setTemplateMap`** / [`fetch-template-map`](../fetch-template-map.js) ([`__test__/loader-url-pattern.test.mjs`](../__test__/loader-url-pattern.test.mjs)). **No** upstream-style async loader or **`PrecompiledLoader`**. |
| **Defer** | **ECMAScript `Map` / `Set`** in context, **full RegExp parity**, remaining **copySafeness** edge cases, **include** quirks vs nunjucks 3.x | Pursue when a **concrete** template or conformance ID demands it — often avoidable at the app layer. |
| **Separate** | **Nunjucks callback `render`**, **true parallel `asyncAll`**, precompile, browser bundle | **P3** — Runjucks async uses **Promises** and **sequential** `asyncAll`; see [P3_ROADMAP.md](P3_ROADMAP.md). |

### P1 spec: live globals (`addGlobal` + template calls)

**Goal:** Match Nunjucks’ pattern: `env.addGlobal('fn', function (...) { ... })` and `{{ fn(1, 2) }}` / keyword args per [keyword arguments](https://mozilla.github.io/nunjucks/templating.html#keyword-arguments) (`foo(1, 2, bar=3)` → last argument is a plain object in JS).

**Scope (shipped):**

- **Node (NAPI):** `addGlobal(name, value)` accepts a **JavaScript function**; synchronous call from the Rust renderer into that function during `render` / `renderTemplate` / `Template#render` (same thread as today — no async).
- **Rust core:** `Environment` holds `custom_globals: HashMap<…, Arc<dyn Fn(&[Value], &[(String, Value)]) -> Result<Value>>>` (or equivalent). **`add_global` with JSON** removes any registered callable for that name. Public **`add_global_callable`** (or similar) for integration tests without Node.
- **Calling convention:** Positional arguments map to JS arguments in order; non-empty keyword map is appended as a **single** trailing `serde_json::Value::Object` (Nunjucks-style hash), matching how custom filters/tests bridge kwargs elsewhere.
- **`is callable`:** Globals registered as functions resolve like other callable markers (`__runjucks_callable` / existing rules).
- **Output:** Interpolating a bare global function reference (`{{ fn }}`) should not dump noisy JSON — align with **empty string** for pure callable markers where that matches expectations (document in tests).

**Non-goals (this wave):** Calling **methods** on arbitrary objects (`obj.method()` unless `obj` is already supported); async functions; passing non-JSON-safe exotic values beyond what `serde_json` can round-trip for args/results.

---

## Documented language ([templating.html](https://mozilla.github.io/nunjucks/templating.html)) vs Runjucks

Cross-check the official [Nunjucks templating reference](https://mozilla.github.io/nunjucks/templating.html) (tags, expressions, filters, globals). This table is the **language** layer; the [API](https://mozilla.github.io/nunjucks/api.html) matrix is below.

| Topic | Status | Notes |
|-------|--------|--------|
| **Tags** `if`, `for`, `macro`, `set`, `extends`, `block`, `include`, `import`, `raw`, `verbatim`, `filter`, `call` | Shipped | See **Tags → Implemented**; `switch` also supported. |
| **`{% asyncEach %}`, `{% asyncAll %}`, `{% ifAsync %}`** | Shipped (async API only) | Use `renderStringAsync` / `renderTemplateAsync`. `asyncAll` is **sequential** (not parallel); see **Tags → Async**. |
| **Expressions:** literals, math, comparisons, inline `if`, calls | Mostly shipped | **Partial:** arbitrary **function calls** from **context** (still JSON-only); **global** callables via **`addGlobal` (Node)** / [`add_global_callable`](../native/crates/runjucks-core/src/environment.rs) (Rust) — see **Roadmap → P1 spec**. |
| **Numeric literals** | Shipped | Integers, decimals, trailing-dot floats (`1.`); scientific notation (`1e3`, `1.5e-2`) is a Runjucks extension that breaks compatibility with Nunjucks 3.2.4. |
| **Regex literals** `r/pattern/flags` | Shipped | Rust `regex` crate; flags **`g`** (find), **`i`**, **`m`**, **`y`** — not full ECMAScript semantics. See **Expressions → Regex**. |
| **`for` over Map / Set / iterables** | Partial | Core uses JSON values; **object** iteration uses sorted keys. **`length`** on JSON objects counts keys. ECMAScript **`Map`/`Set`** in Node context are not first-class (serialize to JSON or use objects/arrays) — see **Map / Set / length** below. |
| **`is` tests (`defined`, `callable`, `gt`, `mapping`, …)** | Shipped | **Dotted lookups** (`o.a`, `items[0]`) use Nunjucks-style **missing → undefined** so `is defined` matches upstream; **`lib.mac` is callable** for import namespaces uses the same rules. Builtin list: **Expressions → Builtin `is` tests**. |
| **Builtin filters / globals** | Mostly shipped | Behavioral gaps — **Filters → Partial**; `range`, `cycler`, `joiner` shipped. |
| **`installJinjaCompat()`** (Pythonic APIs, etc.) | Optional no-op | [`install-jinja-compat.js`](../install-jinja-compat.js) for migrations; slices work without calling it — see [limitations](../docs/src/content/docs/guides/limitations.md#jinja-compatibility). |

### Regex literals (implementation)

- Parsed in [`parser/expr.rs`](../native/crates/runjucks-core/src/parser/expr.rs); evaluated in [`renderer.rs`](../native/crates/runjucks-core/src/renderer.rs).
- **`.test(str)`** and regex-backed `replace(r/.../, "...")` are supported on regex values for common Nunjucks cases. Other `RegExp` methods are not implemented.

### Map / Set / `length` (documented [for](https://mozilla.github.io/nunjucks/templating.html#for) / [length](https://mozilla.github.io/nunjucks/templating.html))

- In core, context values are JSON: **`length`** on **`Object`** is the key count; **`for`** over plain objects uses **sorted keys** for stable output (see user guides).
- **ECMAScript `Map` / `Set`:** not represented in the Rust engine; pass **objects** or **arrays of pairs** from Node if you need structured data. NAPI continues to use JSON-shaped values (no native Map/Set bridge).

### Test strategy (maintainers)

**Layers (bottom = most localized, top = broadest regression signal):**

1. **Rust unit / integration** — [`native/crates/runjucks-core/tests/`](../native/crates/runjucks-core/tests/) by feature (`filters.rs`, `import_from.rs`, `is_tests.rs`, …): fast, no NAPI; use for edge cases not worth a JSON golden.
2. **Shared JSON goldens** — [`native/fixtures/conformance/*.json`](../native/fixtures/conformance/): schema in [`README.md`](../native/fixtures/conformance/README.md); `expected` is Nunjucks output; use `skip: true` until Runjucks matches.
3. **Rust reads goldens** — [`tests/conformance.rs`](../native/crates/runjucks-core/tests/conformance.rs), [`tests/tag_parity.rs`](../native/crates/runjucks-core/tests/tag_parity.rs) assert core output vs fixtures.
4. **Node vs Nunjucks** — [`perf/conformance-allowlist.json`](../perf/conformance-allowlist.json) drives [`parity.test.mjs`](../__test__/parity.test.mjs) (same `id`s as allowlisted); proves the **npm** addon matches **nunjucks** for cases with **`compareWithNunjucks` ≠ false**, and runjucks matches **`expected`** for all allowlisted rows (including Runjucks-only goldens).
5. **Node conformance** — [`__test__/conformance/run.mjs`](../__test__/conformance/run.mjs) runs fixtures through NAPI without comparing to Nunjucks.
6. **Perf** — [`perf/run.mjs`](../perf/run.mjs) / [`perf/synthetic.mjs`](../perf/synthetic.mjs): throughput only, not correctness. Correctness vs Nunjucks is **[`__test__/parity.test.mjs`](../__test__/parity.test.mjs)**, not the perf harness (see [RUNJUCKS_PERF.md](RUNJUCKS_PERF.md)).

### Testing model: full parity vs partial vs Runjucks-only goldens

| Tier | When to use | Gates |
|------|----------------|--------|
| **Full parity** | Template is valid **nunjucks 3.2.4** syntax; output should match upstream | JSON `expected` + allowlist + [`parity.test.mjs`](../__test__/parity.test.mjs) (runjucks ≡ nunjucks ≡ golden) |
| **Intentional divergence** | Runjucks accepts different syntax or semantics (e.g. `{% include %}` `without context`) | Rust / Node tests + **Tags → Partial** / [limitations](../docs/src/content/docs/guides/limitations.md) — **not** compared to nunjucks in [`parity.test.mjs`](../__test__/parity.test.mjs) |
| **Runjucks-only golden** | Freeze stable output for divergent syntax; still want a JSON vector | Set **`compareWithNunjucks: false`** + **`divergenceNote`** on the fixture ([conformance README](../native/fixtures/conformance/README.md)); [`parity.test.mjs`](../__test__/parity.test.mjs) asserts runjucks ≡ `expected` only. Perf harness skips these for nunjucks baseline ([`perf/run.mjs`](../perf/run.mjs)). |

**Pointers:** API surface smoke: [`__test__/napi-surface.test.mjs`](../__test__/napi-surface.test.mjs). Runjucks-only **error** substrings: [`__test__/error-cases.test.mjs`](../__test__/error-cases.test.mjs). JSON ingress parity: [`json-ingress.test.mjs`](../__test__/json-ingress.test.mjs).

**Upstream-ported cases (maintainers):** [`__test__/upstream/README.md`](../__test__/upstream/README.md) — scenarios inspired by Nunjucks’ upstream suite ([`tests/` on GitHub](https://github.com/mozilla/nunjucks/tree/master/tests)), optionally checked out beside this repo or via `RUNJUCKS_NUNJUCKS_TESTS` (see that README). Ported with `node:test`, not Mocha. Use for extra regression signal beyond JSON goldens; skipped tests document known partials (`sameas` object identity across distinct bindings, `Map`/`Set` length). Does **not** replace the conformance allowlist or parity gate.

**Follow-on epics (test-driven):**

| Epic | Notes |
|------|--------|
| **SafeString / copySafeness edge cases** | Common `escape` / `safe` / `e` / `forceescape` chains plus macro / `caller()` / `super()` output are covered, including additional `replace` + macro/caller chain vectors; keep extending [`filters-ported.test.mjs`](../__test__/upstream/filters-ported.test.mjs) + Rust tests when a new mismatch shows up. |
| **`Map` / `Set` in context** | Explicit Node cases with `skip` until NAPI/model supports or product stays JSON-only. |
| **Include `with` / `without` context** | Port only what `setTemplateMap` can express; compare to `nunjucks` in harness. |
| **Extends / dynamic parent cycles** | Targeted `templateMap` scenarios; see **Tags → Partial**. |
| **Regex** | Port string-only snippets from upstream; ECMAScript parity is non-goal except documented flags. |
| **Conformance allowlist** | All current fixture IDs are allowlisted; for **new** vectors, append the `id` once green. Avoid duplicating the same scenario in three places — prefer one canonical home. |
| **Nunjucks `parse(parser, nodes)` extensions** | No upstream port; Runjucks [`addExtension`](../__test__/extensions.test.mjs) stays declarative. |

---

## At a glance: remaining work vs Nunjucks

| Area | Still open / partial | Notes |
|------|----------------------|--------|
| **Tags (async)** | `{% asyncEach %}`, `{% asyncAll %}`, `{% ifAsync %}` | **Shipped** when using **`renderStringAsync`** / **`renderTemplateAsync`**. **`asyncAll`** is **sequential** (deterministic order), not worker-parallel — see **Tags → Async**. |
| **Expressions** | `addGlobal` with **live JS callables** (`{{ fn(…) }}`) | **Shipped** (Node); context fields remain JSON — see **Roadmap → P1 spec**. |
| **Expressions** | Builtin **`is`** tests (`gt`, `ne`, `escaped`, `mapping`, …) | **Shipped** — see **Expressions → Builtin `is` tests**; **`equalto` / `sameas`** use `===`-style rules for JSON context (same-variable vs distinct bindings). |
| **Filters** | `length` on ECMAScript `Map`/`Set` in Node (not JSON-shaped) | Partial — core **`length`** on objects is key count; see **Map / Set / length**. **`safe`/`escape` chains** aligned for common cases — see **Filters → Partial**. |
| **Node API** | **URL / remote templates** | **Shipped (prefetch helper)** — **`setTemplateMap`**, **`setLoaderRoot`**, **`setLoaderCallback`**; prefetch over HTTP with **`fetch`** / [`fetch-template-map`](../fetch-template-map.js) (no **Rust** `http:` loader). **`runjucks/express`** optional. **No** `PrecompiledLoader` / upstream **`WebLoader`** class. |
| **Node API** | **Async** `renderString` / `render` | **Shipped (Promise API)** — **`renderStringAsync`**, **`renderTemplateAsync`**, **`addAsyncFilter`**, **`addAsyncGlobal`** shipped. Optional **`render-with-callback.js`** for **`(err, html)`**; core remains Promise-based — see **Deferred spikes**. |
| **Node API** | **`precompile` / `precompileString`**, **browser bundle** | **P3** — different product shape; runjucks is Node-native. |
| **Node API** | **`installJinjaCompat()`**-style shim | **Shipped (no-op)** — [`install-jinja-compat.js`](../install-jinja-compat.js); slices already native. |
| **Extensions** | Nunjucks **`parse(parser, nodes)`** extension API | Not planned; Runjucks uses **declarative** `addExtension` + `process(…)` (shipped). |
| **Conformance** | **Perf parity allowlist** | All fixture IDs on [`perf/conformance-allowlist.json`](../perf/conformance-allowlist.json) are tracked; **`npm run check:conformance-allowlist`** fails if a non-skipped JSON `id` is missing. Perf harness: [`perf/run.mjs`](../perf/run.mjs). |

---

## Path to near-100% parity (concrete next milestones)

If we optimize strictly for **Nunjucks 3.2.4 migration confidence** (not P3 browser/precompile), the highest-value path is to close behavioral gaps and expand parity coverage in this order:

1. **Safe-string/copySafeness hardening (P1) — Shipped**
   - Closed `copySafeness` mismatches across `capitalize`, `center`, `indent`, `nl2br`, `striptags`, `title`, `trim`, `truncate`, regex `replace`, variable/fused filter fast-paths (`upper`/`lower`), macro/`caller()`/`super()` + `trim`, `length` on safe/undefined, `SafeString == string`, and `SafeString is iterable`.
   - Added 15 new vectors in [`filter_cases.json`](../native/fixtures/conformance/filter_cases.json), 2 in [`render_cases.json`](../native/fixtures/conformance/render_cases.json), and upstream coverage in [`__test__/upstream/filters-ported.test.mjs`](../__test__/upstream/filters-ported.test.mjs) (187 total allowlisted conformance vectors: 186 compared with Nunjucks 3.2.4, 1 runjucks-only golden, 0 skipped).

2. **`include`/`extends` edge-behavior parity (P1) — Shipped for tracked cases**
   - Fixed 3-level `extends` root-ancestor rendering (middle-template block skip + dynamic parent chains), nested block `super()`, and top-level `{% set %}` in child templates extending a parent (sync + async). Added 5 new vectors in [`tag_parity_cases.json`](../native/fixtures/conformance/tag_parity_cases.json).
   - Relative references across `extends`, `include`, `import`, and `from` shipped in #20 for sync and async renderers.
   - Multi-level `extends` executes leaf and intermediate template setup (variables, imports, and macros) in child-to-parent order before rendering the root, in both sync and async renderers. Block rendering remains deferred to the root.
- Keep runjucks-only divergences explicitly tagged with `compareWithNunjucks: false` + `divergenceNote`.

3. **Expression/runtime parity cleanup (P1) — Shipped**
   - Closed JS-semantics gaps in operators, comparisons, `in`, output stringification, dict literal keys, `is` tests, and filter coercion/type errors (see **Expressions & runtime**). Remaining known deltas: JS object/array **identity** across the JSON boundary (distinct equal-content arrays/objects compare equal structurally, while Nunjucks uses reference equality), SafeString `list`/`dictsort` exposing object internals, and lone UTF-16 surrogates.
   - **Lexer & parser parity (shipped):** keyword filter arguments on `|` and `{% filter %}` (trailing `__keywords: true` object for custom sync/async filters + `makeMacro` unpacking on `int` and `sort`, matching Nunjucks 3.2.4), trailing-dot float literals (`1.`), scientific notation literals (`1e3`, `1.5e-2`, `2e+4`; Runjucks extension beyond Nunjucks 3.2.4), single-quoted strings with closing delimiters (`%}` / `}}`), comment whitespace trimming (`{#- ... -#}`), and string-aware bracket subscripts (`obj["a]b"]`, `obj["a:b"]`).
   - Continue closing subtle `is`/comparison/coercion differences with upstream tests (especially mixed numeric/string relational cases and undefined propagation paths).
   - Prefer adding cases to JSON conformance so Rust + Node stay aligned automatically.
   - **Done when:** no open mismatches in `is` tests and comparison behavior for JSON-shaped data.

4. **Loader/Express migration polish (P2) — Shipped**
   - **Relative references:** `{% include %}`, `{% extends %}`, `{% import %}`, `{% from %}` names starting with `./` or `../` now resolve against the directory of the template that contains them (Nunjucks `Loader.isRelative` / `resolve`), in both sync and async renderers, including literal cycle scans. Bare names stay loader-root relative. Relative references inside inherited blocks resolve against the template that defined the block, relative references inside imported macros resolve against the template that defined the macro, and `caller()` bodies resolve against the caller's template. With several search roots, a loader callback may return `{ src, path }` (absolute file path); relative references are then anchored to that file, so they stay in the root that supplied the parent template.
   - **Filesystem loader:** `..` segments are normalized and rejected only when they escape the root (`pages/../layout.njk` works); absolute names are accepted only inside the root. Symlinks escaping the root are still rejected (stricter than Nunjucks, intentional).
   - **`configure(path?, opts?)`:** the package entry ([`api.js`](../api.js), wrapping generated `index.js`) accepts `configure('views')`, `configure(['a', 'b'], opts)`, `configure(opts)`, and `configure()`. Multi-root arrays search roots in order with the same containment rules. `opts.express` calls `env.express(app)`. `noCache` / `watch` are accepted; filesystem templates are re-read on every render, so edits to entry and child templates are always picked up.
   - **`Environment.express(app)`:** installs a Nunjucks-style Express `View` that renders the view name directly (any extension, e.g. `res.render('page.html')`), falling back to `app.get('views')` when the environment has no loader.
   - **Express locals:** `expressEngine` no longer re-applies `res.locals` over render options; precedence is render options > `res.locals` > `app.locals`, as in Express/Nunjucks. `expressEngine` accepts `ext` as an array (`['njk', 'html']`). Its multi-root loader now enforces root containment.
   - **Errors:** load/parse/runtime errors from named templates are prefixed with `(template-name)` unless the message already names the template.
   - Tests: [`__test__/loader-express-parity.test.mjs`](../__test__/loader-express-parity.test.mjs) compares against `nunjucks@3.2.4`.
   - **Loader hardening (#27):** see [Loader caching and Rust loaders](#loader-caching-and-rust-loaders).
   - Remaining deltas: `expressEngine` (the `app.engine` style helper) still only handles the extensions it registers; use `env.express(app)` for Nunjucks-style extension handling. `watch` does not install a watcher.

5. **Coverage accounting + release gate (P1/P2)**
   - **Shipped:** [`scripts/check-conformance-allowlist.mjs`](../scripts/check-conformance-allowlist.mjs) now prints parity summary counts (`total`, `comparedWithNunjucks`, `runjucksOnlyGoldens`, `skipped`) plus per-suite breakdown.
   - Keep `perf/conformance-allowlist.json` synchronized as new IDs go green.
   - **Done when:** maintainers can quote parity progress from CI without manual counting.

### Suggested “next PR” checklist

- Add 3–5 new upstream-derived conformance vectors focused on one gap category (recommended: copySafeness).
- Ensure each new non-skipped fixture ID is added to [`perf/conformance-allowlist.json`](../perf/conformance-allowlist.json).
- Run: `npm run build`, `npm test`, `npm run test:rust`, `npm run check:conformance-allowlist`.
- Update this document’s relevant “Partial/Remaining” bullets as cases move to green.

---

## Nunjucks API surface (high-level matrix)

How Runjucks compares to the [documented Nunjucks API](https://mozilla.github.io/nunjucks/api.html) and the [`Environment` implementation](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/environment.js) in upstream.

| Nunjucks concept | Runjucks today |
|------------------|----------------|
| `configure(path?, opts?)` / `new Environment(loaders?, opts)` | `configure(path?, opts?)` accepts a directory, a directory array, or options (Nunjucks shapes); templates also via **`setTemplateMap`** (name → source), **`setLoaderRoot(path)`** (sync filesystem under `path`), or **`setLoaderCallback`**. |
| Loaders (`FileSystemLoader`, `WebLoader`, `PrecompiledLoader`, …) | **Disk:** **`setLoaderRoot`** ([`FileSystemLoader`](../native/crates/runjucks-core/src/loader.rs)). **In-memory / callback:** **`setTemplateMap`**, **`setLoaderCallback`**. **HTTP(S):** prefetch in JS (`fetch` / [`fetch-template-map`](../fetch-template-map.js)) then register sources — **no** built-in Rust URL loader, **no** `PrecompiledLoader`, **no** npm `WebLoader` equivalent. |
| `render` / `renderString` (sync + **callback**) | **Sync** `renderString` / `render` / `renderTemplate`; **async** via **`renderStringAsync`**, **`renderTemplateAsync`** (return Promises). Optional JS **`renderWithCallback`** / **`renderWithCallbackAsync`** ([`render-with-callback.js`](../render-with-callback.js)) for **`(err, html)`**; no callback-only core API. |
| `compile` / `Template` / `getTemplate(name, eagerCompile?, …)` | **Shipped** — Rust **AST** is cached (per `Template` for inline source; per environment for named templates from the map). No Nunjucks-style **JavaScript** bytecode cache. |
| `addFilter` / `addTest` / `addGlobal` | **Shipped** — custom sync/async filters accept keyword arguments; callbacks may return Nunjucks `SafeString` or `undefined`. `addGlobal` JSON values + **P1: JS functions** (see **Roadmap → P1 spec**). **`addAsyncFilter` / `addAsyncGlobal`** for async templates (Promise callables). |
| `addExtension` — JS object with **`parse`** | **Shipped** — declarative model: tag names + optional block ends + **`process(context, args, body)`** + optional **`{ autoescape: false }`** opt-out (matches Nunjucks `ext.autoescape = false` in sync & async renderers). |
| `hasExtension` / `removeExtension` | **Shipped** (Rust: [`Environment::has_extension`](../native/crates/runjucks-core/src/environment.rs) / [`remove_extension`](../native/crates/runjucks-core/src/environment.rs); NAPI: [`hasExtension`](../native/crates/runjucks-napi/src/lib.rs) / [`removeExtension`](../native/crates/runjucks-napi/src/lib.rs)). |
| `getExtension` | **Shipped as a stub descriptor** — NAPI returns `{ name, tags, blocks, autoescape }` for introspection (or `null` when missing); it does not expose the Rust-side handler object. |
| `express(app)` | **Shipped** — `env.express(app)` installs a Nunjucks-style Express view; `configure(path, { express: app })` calls it. `require('@zneep/runjucks/express').expressEngine(app, opts?)` remains available as an `app.engine` helper. |
| `invalidateCache` | **`invalidateCache()`** clears **named** and **inline** parse caches (NAPI). **`setTemplateMap`** / **`setLoaderRoot`** / **`setLoaderCallback`** clear the named cache when replacing the loader. Direct Rust loader replacement is also detected (#27). |
| `precompile` / precompiled loader | **Not implemented**. |
| `installJinjaCompat()` | **Optional no-op** — [`install-jinja-compat.js`](../install-jinja-compat.js) for migrations; slice syntax already works without calling it — see [limitations](../docs/src/content/docs/guides/limitations.md). |

---

### Loader caching and Rust loaders

**Shipped (#27):**

- Cached named parses hold a weak reference to their loader, so replacing `Environment::loader` directly in Rust cannot produce a stale hit when a new loader reuses the old loader’s address. Stable map loaders skip reloading; filesystem loaders re-read source and reuse the AST only when the source matches.
- **Node:** `setLoaderCallback` treats `undefined` as a missing template and accepts absolute or logical relative `path` metadata in `{ src, path }`. Multi-root `configure` recognizes root aliases and directories created after configuration; relative references from internal symbolic links resolve beside the link.
- **Rust:** [`loader.rs`](../native/crates/runjucks-core/src/loader.rs) provides `FileSystemLoader::with_roots`, `FileSystemLoader::with_no_cache`, and `SourceLoader` returning `TemplateSource { src, path, no_cache }`. Root containment remains enforced, including symbolic links.
- **Express:** `expressEngine` maps filenames through symlinked view directories and prioritizes explicitly configured `opts.views`.
- **Remote prefetch:** `fetchTemplateMap(entries, options?)` supports `baseUrl`, `fetch`, `fetchOptions`, `concurrency` (default `1`), and `ignoreMissing` (404/410), and preserves special template names as own properties.
- Tests: [`__test__/loader-parity.test.mjs`](../__test__/loader-parity.test.mjs), [`native/crates/runjucks-core/tests/loader.rs`](../native/crates/runjucks-core/tests/loader.rs).

## Tags

### Implemented (parser + renderer)

`if`/`elif`/`else`/`endif`, `for`/`else`/`endfor` (single, multi-var, k/v, `loop.*`), `switch`/`case`/`default`/`endswitch`, `set`/`endset` (multi-target, block capture, frame scoping), `include` (expression, `ignore missing`, `without context` / `with context`), `import`/`from` (top-level macros + top-level `{% set %}` exports: single-target, multi-target same-value assign, and block capture — `with context` / `without context` for module scope), `extends` (expression, evaluated at render; see Partial), `block`/`endblock`, `macro`/`endmacro` (defaults + call kwargs), `{{ super() }}`, `{% call %}…{% endcall %}` / `caller()`, `{% filter %}…{% endfilter %}` (positional and keyword arguments), `{% raw %}`/`{% endraw %}`, `{% verbatim %}`/`{% endverbatim %}`.

### Async (requires `renderStringAsync` / `renderTemplateAsync`)

- [x] **`{% asyncEach %}…{% endeach %}`**, **`{% asyncAll %}…{% endall %}`**, **`{% ifAsync %}…{% endif %}`** — **Shipped** on the async renderer ([`async_renderer`](../native/crates/runjucks-core/src/async_renderer/)). **`asyncAll`** runs body iterations **in sequence** (deterministic; not worker-parallel). Tests: [`__test__/async-render.test.mjs`](../__test__/async-render.test.mjs), [`tests/async_renderer.rs`](../native/crates/runjucks-core/tests/async_renderer.rs) (with `--features async`).

### Partial

- **`{% include %}`**: **`without context`** supported; **`with context`** parses as no-op vs default. Stock **nunjucks 3.x** does not parse these on `include` (not on npm parity allowlist).
- **`{% extends %}`**: dynamic parent at render time. **Literal-only** `{% extends "…" %}` chains are **pre-checked** for cycles via [`scan_literal_extends_graph`](../native/crates/runjucks-core/src/renderer.rs) before render; dynamic `{% extends expr %}` still relies on runtime resolution (and runtime errors for bad chains).

---

## Expressions & runtime

### Implemented

**Numeric literals:** includes trailing-dot floats and Runjucks-specific scientific notation. String scanning preserves closing delimiters inside single-quoted strings and bracket characters inside quoted subscripts; comments support `{#- … -#}` trimming.


`Literal`, `Variable`, `GetAttr`, `GetItem` (including Jinja-style `arr[start:stop:step]`) — **missing** keys / out-of-bounds indices yield the internal **undefined** sentinel (not JSON `null`) so `is defined` matches Nunjucks for `{{ o.missing }}`, `{{ arr[99] }}`, and **import namespaces** (`{{ lib.nope }}`). `Call` (macros, `super()`, `caller()`, built-in globals), `Filter`, `List`, `Dict`, `InlineIf`, `Unary`, `Binary`, `Compare`, builtin `is` tests (see table below), plus `add_test` / `addTest`. **`throwOnUndefined`**, unknown custom `is` tests throw, **`addGlobal`** with JSON values, default globals (`range`, `cycler`, `joiner`). **Import namespaces:** `lib.mac` as a value uses a `__runjucks_callable` marker so `is callable` / `is defined` work without calling the macro.

### Builtin `is` tests (vs [nunjucks `tests.js`](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/tests.js))

| Test names | Status | Notes |
|------------|--------|--------|
| `defined`, `callable`, `null` / `none`, `undefined` | Shipped | `undefined` uses internal sentinel; JSON `null` is not undefined. |
| `equalto`, **`eq`** (alias), **`sameas`** (alias of `equalto`) | Shipped | **`===` semantics** for values from **distinct** bindings: two objects/arrays from different context keys are **never** equal, even if structurally identical. **`{{ o is sameas(o) }}`** / **`{{ o is equalto(o) }}`** is **true** (same template variable). `select` / `reject` always use the “distinct binding” path. |
| `truthy`, `falsy`, `number`, `string`, `lower`, `upper` | Shipped | |
| `odd`, `even`, `divisibleby` | Shipped | JS `ToNumber` on both operands and JS `%` (`"4" is even`, `null is even`, `6 is divisibleby("3")`); non-numeric → `false`, no error. |
| **`greaterthan`**, **`gt`**, **`lessthan`**, **`lt`**, **`ge`**, **`le`**, **`ne`** | Shipped | JS relational comparison (`"" is le(0)`, `"2" is lt(10)`, `[1] is lt(2)`); **`ne(x)`** is `!== x`; **`ne()`** with no arg → `!== undefined` (Nunjucks). |
| **`escaped`** | Shipped | True for **`safe`** / marked-safe wrapper values. |
| **`iterable`**, **`mapping`** | Shipped | JSON model: strings + arrays + SafeString **iterable**; plain objects, SafeString and RegExp **mapping**. `is iterable` on `undefined`/`null` throws like Nunjucks. Not ECMAScript **`Map`/`Set`** (see below). |

**Expression/runtime parity cleanup (P1 #3):**

- **Operators follow JS semantics** (Nunjucks compiles them to JS operators): `+` concatenates when either primitive is a string (`"1" + 2` → `12`); `- * / % // **` and unary `+`/`-` apply JS `ToNumber` (`"6" / "2"` → `3`, undefined → `NaN`, no type errors); `/ 0` → `Infinity` / `NaN`; `~` uses JS `ToString` (`missing ~ 2` → `undefined2`, `[1,2] ~ ""` → `1,2`).
- **`==` / `!=`** use JS abstract equality (`"1" == 1`, `null == missing`, `[] == false`); **`<` `<=` `>` `>=`** use JS relational comparison, including mixed strings, `null`, and booleans.
- **`in` / `not in`**: arrays use `===`; strings and object keys use `ToString`; object lookups include `Object.prototype` keys (`"toString" in o`). `in` on `undefined` throws.
- **Output**: arrays render with JS `Array.prototype.toString` (`[1,2]` → `1,2`, nested flattened, `null`/undefined elements empty) and objects render `[object Object]`. Numbers use JS formatting (`0.000001` instead of `1e-6`). `NaN` / `±Infinity` are kept as internal markers so they render and compare like JS.
- **Dict literal bare-name keys** are literal property names (`{a: 1}` → key `a`), not variable lookups.
- **Filters**: `int` uses `parseInt` (`"3.5"` → `3`, `"  12abc"` → `12`, `0x` prefix), `float` uses `parseFloat` prefix parsing, `round` uses `Math.round` (negative halves toward +∞), `round`/`abs` coerce with `ToNumber`. `length`, `first`, `last`, `reverse`, `list` use UTF-16 code units on strings. `sort` compares with JS relational operators (stable). `slice`/`batch`/`random` accept strings. `join(sep, attr)` reads array indexes. `dump` matches `JSON.stringify` for undefined/NaN and SafeString key order (`val`, `length`).
- **Filter type errors match Nunjucks**: filters that read a property of `undefined`/`null` now throw instead of returning a value (`string`, `first`, `last`, `join`, `groupby`, `batch`, `slice`, `select`, `reject`, `selectattr`, `rejectattr`, `trim`, `sum`, `dictsort`, `random`, `urlize`). String-method filters (`upper`, `lower`, `capitalize`, `title`, `striptags`, `truncate`, `indent`, `wordcount`) normalize `null`/`undefined`/`false` to `''` and throw on booleans/numbers/objects/arrays, including the fused/direct fast paths (sync + async). `wordcount` returns `null` for empty/nullish input; `urlencode` no longer leaks internal markers for `undefined`/SafeString; `length` on booleans/numbers renders empty.
- Added 14 vectors to `render_cases.json` and 17 to `filter_cases.json` (218 allowlisted total). Unskipped upstream `is`-test ports (`undefined`, `escaped`, `mapping`, comparison tests, `iterable`) and added `"3.5" | int`.

### Partial

- **User callables from context:** **template context** (`renderString(…, ctx)`) remains JSON-serializable only (no live JS/Rust closures in `ctx`). Use **`addGlobal` with a function** (Node) or **`add_global_callable`** (Rust embedders) for invocable globals.
- **`is callable`:** filter names are not template values; Nunjucks **3.2.4** and Runjucks both return `false` / `undefined` semantics for `{{ upper is callable }}` / `{{ upper is defined }}`.
- **Slices:** runjucks accepts slice syntax **without** `installJinjaCompat()`; upstream needs compat for the same syntax in vanilla Nunjucks.

### Remaining

- [x] **`addGlobal` with live JS functions** — callable from template expressions (**P1**); see **Roadmap → P1 spec**, [`runjucks-napi` `addGlobal`](../native/crates/runjucks-napi/src/lib.rs), [`Environment::add_global_callable`](../native/crates/runjucks-core/src/environment.rs).

---

## Filters

### Implemented

**Keyword arguments (shipped, #21):** supported by `|` pipelines and `{% filter … %}` blocks in both renderers. See [Template language](../docs/src/content/docs/guides/syntax.md#filter-keyword-arguments).

Built-ins in [`filters::apply_builtin`](../native/crates/runjucks-core/src/filters.rs) include: `upper`, `lower`, `length`, `join` (optional `attr`), `replace`, `random` (seeded via `setRandomSeed` / `random_seed`), `round`, `escape` / `e`, `safe`, `forceescape`, `default` / `d`, `batch`, `abs`, `capitalize`, `first`, `last`, `sort`, `reverse`, `trim`, `int`, `float`, `string`, `title`, `truncate`, `striptags`, `urlencode`, `indent`, `nl2br`, `sum`, `wordcount`, `dictsort`, `center`, `dump`, `list`, `slice`, `urlize`, `selectattr`, `rejectattr`, `select`, `reject`, `groupby`.

**`striptags` (shipped):** `preserveLinebreaks` is aligned with Nunjucks behavior (line-edge trim, CRLF, newline caps).

Upstream Nunjucks built-ins live in [`nunjucks/src/filters.js`](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/filters.js); compare exports when adding or auditing filters.

### Partial

- **`length`:** JSON **object** key count is supported; ECMAScript **`Map`/`Set`** (non-JSON context values) are not.

- **Safe-string chaining:** `escape` preserves marked-safe input; `safe | escape`, `escape | safe`, `safe | e`, `safe | forceescape`, regex-backed `replace` (safe and unsafe inputs), and macro / `caller()` / `super()` render output match Nunjucks for common HTML cases; other filter combinations may still differ from upstream `copySafeness`.

### Remaining

- None tracked as missing filter **names** — gaps are **behavioral** (partials above).

---

## Node / NAPI API

### Implemented

`renderString` (top-level + `Environment`), **`renderStringAsync`**, `Environment` (`setAutoescape`, `setDev`, `setRandomSeed`, `setTemplateMap`, **`setLoaderRoot`** (sync disk loader), **`setLoaderCallback`** (sync JS `getSource(name)` → source / `null`), **`invalidateCache`**, `renderTemplate`, **`renderTemplateAsync`**, `getTemplate`, `addFilter`, **`addAsyncFilter`**, `addTest`, `addExtension`, `hasExtension`, `getExtension`, `removeExtension`, `addGlobal`, **`addAsyncGlobal`**, `configure`), module-level `configure` / `render` / `reset`, `compile`, `Template` (`.render(ctx)`). Options: `autoescape`, `dev`, `throwOnUndefined`, `trimBlocks`, `lstripBlocks`, `tags` (custom delimiters). Optional **`@zneep/runjucks/express`** (`expressEngine`), **`@zneep/runjucks/serialize-context`** (`serializeContextForRender`), **`@zneep/runjucks/install-jinja-compat`** (`installJinjaCompat` no-op), **`@zneep/runjucks/render-with-callback`** (`renderWithCallback` / `renderWithCallbackAsync` — thin JS adapters over sync / Promise APIs).

### Remaining

- [x] **Built-in URL / `http(s):` loader** — **By design:** no Rust `http:` loader in the addon (avoids blocking the event loop). Use **`setLoaderCallback`**, app-layer **`fetch`** + **`setTemplateMap`**, or **`@zneep/runjucks/fetch-template-map`** — same story as **P2 queue → HTTP(S) / URL loading** (done).
- [x] **Nunjucks-style `render` with callback** — optional JS adapters [`render-with-callback.js`](../render-with-callback.js) (`renderWithCallback`, `renderWithCallbackAsync`); core remains Promise-based.
- [ ] **`precompile` / `precompileString`** — **P3**.
- [ ] **Browser build** (UMD / ESM / WASM) — **P3**.
- [x] **`installJinjaCompat()`** — no-op in [`install-jinja-compat.js`](../install-jinja-compat.js) (slices already native).

---

## Deferred spikes (P3 — separate efforts)

Do **not** batch these into a single parity sprint; each needs its own design note or explicit product decision. Minimum bar before implementation: see [P3_ROADMAP.md](P3_ROADMAP.md) and [`PER_TEMPLATE_AUTOESCAPE.md`](PER_TEMPLATE_AUTOESCAPE.md) (proof + mismatch tests).

| Item | Defer reason | Spike / proof |
|------|----------------|---------------|
| **Per-template filename autoescape** | **Per-extension `autoescape: false` is shipped** (`addExtension(..., { autoescape: false })` + Rust `register_extension_with_autoescape`, sync + async). Only per-filename rules (not in Nunjucks 3.2.4 runtime) remain deferred — would require tracking current template in `RenderState`. | [`PER_TEMPLATE_AUTOESCAPE.md`](PER_TEMPLATE_AUTOESCAPE.md) + parity tests in [`__test__/per-template-autoescape-spike.test.mjs`](../__test__/per-template-autoescape-spike.test.mjs) |
| **`precompile` / `PrecompiledLoader`** | Rust AST ≠ Nunjucks JS bytecode. | Codegen or WASM story; see **P3_ROADMAP** |
| **Browser bundle** | Native addon is Node-first. | Distribution plan |
| **`parse(parser, nodes)` extensions** | Conflicts with Rust lexer/parser. | Document “won’t implement” |
| **Parallel `asyncAll`** | Would break sequential semantics and tests. | Product decision |
| **Callback-only core `render`** | Duplicates Promise path. | Use [`render-with-callback.js`](../render-with-callback.js) |

---

## Conformance & perf

### Current state

- **230** allowlisted JSON vectors (non-skipped): [`render_cases.json`](../native/fixtures/conformance/render_cases.json) (86) + [`filter_cases.json`](../native/fixtures/conformance/filter_cases.json) (73) + [`tag_parity_cases.json`](../native/fixtures/conformance/tag_parity_cases.json) (71). **228** are compared with Nunjucks 3.2.4 and **2** are Runjucks-only goldens; **0** skipped.
- **Allowlist hygiene** — run **`npm run check:conformance-allowlist`** so every non-skipped fixture `id` appears in [`perf/conformance-allowlist.json`](../perf/conformance-allowlist.json).
- **Parity gate** — [`__test__/parity.test.mjs`](../__test__/parity.test.mjs) vs `nunjucks` npm using that allowlist. Env fixtures in [`__test__/conformance/run.mjs`](../__test__/conformance/run.mjs).

### Next steps

- [ ] **New conformance vectors** — when adding rows to the JSON fixtures, append the new `id` to [`perf/conformance-allowlist.json`](../perf/conformance-allowlist.json) once Runjucks matches Nunjucks; `npm run perf` can include them for trends.

### Maintainer workflow (allowlist + upstream tests)

1. After editing [`native/fixtures/conformance/*.json`](../native/fixtures/conformance/) (non-`skip` rows), run **`npm run check:conformance-allowlist`** — every fixture `id` must appear in [`perf/conformance-allowlist.json`](../perf/conformance-allowlist.json).
2. **Parity vs npm Nunjucks:** [`__test__/parity.test.mjs`](../__test__/parity.test.mjs) uses that allowlist; add **`compareWithNunjucks: false`** + **`divergenceNote`** when syntax or semantics intentionally differ ([Testing model](#testing-model-full-parity-vs-partial-vs-runjucks-only-goldens)).
3. **Extra regressions** (not a substitute for allowlist): extend [`__test__/upstream/filters-ported.test.mjs`](../__test__/upstream/filters-ported.test.mjs) when a **copySafeness** / filter-chain mismatch appears; file an issue or add a minimal case before widening scope.

### Behavioral follow-ups (incremental)

- **Safe-string / `copySafeness`:** extend [`__test__/upstream/filters-ported.test.mjs`](../__test__/upstream/filters-ported.test.mjs) and/or filter conformance rows when a real template finds a new chain; no blanket guarantee vs Nunjucks for every filter ordering.
- **`Map` / `Set`:** policy unchanged — use [`serialize-context.js`](../serialize-context.js) / **`serializeContextForRender`** or plain objects; see **Map / Set / length** above.
- **Include / import / extends:** keep exercising edge cases in Rust ([`composition.rs`](../native/crates/runjucks-core/tests/composition.rs)) and Node (`__test__/tags-extended.test.mjs`); promote to **`parity.test.mjs`** only when stock **nunjucks 3.2.4** accepts the same syntax.

---


## Upstream runtime feature pass

Compared against `nunjucks@3.2.4` and aligned:

- Comment whitespace control (`{#-`, `-#}`), deferred `{% raw -%}` trimming, and `lstripBlocks` not stripping indentation before comments.
- `range` coercion, `cycler.current` / `cycler.reset()`, and falsy `joiner` separators.
- `{% set %}` scoping: loop assignments to context-only names stay in the loop frame; `{% block %}` assignments do not leak.
- Runtime macro binding: definition order, nested and conditional macros, aliases (`{% set f = m %}`), macros passed as arguments, and user macros named `super` / `caller`.
- `{% import %}` / `{% from %}` execute the imported module so chained imports work, and imported macros use the module context captured at import time (caller context only with `with context`).
- `for` iterates strings.

Known remaining differences: printing a function value shows Nunjucks function source, while Runjucks prints `""` or `"[object Object]"`; object `for` order is sorted keys rather than insertion order; `{% set loop = ... %}` inside a loop does not throw on the next iteration.

## Out of scope / non-goals (current)

- **Nunjucks callback-only async in core**, **true parallel `asyncAll`**, **browser precompile** as a supported path — see [`P3_ROADMAP.md`](P3_ROADMAP.md) (Promise-based async templates are shipped; optional [`render-with-callback.js`](../render-with-callback.js) for `(err, html)` ergonomics).
- **Nunjucks browser precompile** workflow as a supported product path (runjucks is Node-native).
- Exact **`undefined` vs `null`** JS semantics in Rust’s JSON model (both collapse similarly; templates should not rely on distinction).

---

## References

- **Per-extension autoescape (shipped) & per-template note:** [`PER_TEMPLATE_AUTOESCAPE.md`](PER_TEMPLATE_AUTOESCAPE.md)
- **P3 deferred tracks (precompile, browser, callback-async):** [`P3_ROADMAP.md`](P3_ROADMAP.md)
- **User docs (this repo):** [`docs/src/content/docs/guides/`](../docs/src/content/docs/guides/)
- **Upstream Nunjucks sources:** [nunjucks/src on GitHub](https://github.com/mozilla/nunjucks/tree/master/nunjucks/src) — not checked into this repo; use the npm package, GitHub, or an optional sibling checkout ([`__test__/upstream/README.md`](../__test__/upstream/README.md)).
- **Conformance fixtures:** [`native/fixtures/conformance/`](../native/fixtures/conformance/)
- **Perf harness:** [`perf/README.md`](../perf/README.md)
- **Rust core:** [`native/crates/runjucks-core/src/`](../native/crates/runjucks-core/src/)
- **NAPI bindings:** [`native/crates/runjucks-napi/src/lib.rs`](../native/crates/runjucks-napi/src/lib.rs)

- **Async renderer audit (2026-12-30):** sync vs async output matched on all 231 conformance vectors and on probes for `asyncEach` / `asyncAll` / `ifAsync` (`loop.*`, `else`, nesting, async filters/globals in iterables and conditions), `{% filter %}` blocks with async filters, includes, `extends`/`super()`, imports, macros/`call`, and `switch`. Fixed at the N-API boundary (sync and async callbacks): a JS callback returning a Nunjucks `SafeString` now stays safe under autoescape instead of throwing `JS functions cannot be represented as a serde_json::Value`; a callback returning `undefined` now renders empty like Nunjucks instead of throwing; and an `async` callback that returns a **rejected** Promise no longer causes an unhandled rejection (the render promise still rejects with the documented "returned a Promise" error, since Promise-returning callbacks remain unsupported). Remaining gap: a `SafeString` passed in the **context** is not preserved as safe HTML. Since the context-conversion changes in #24, it renders as an ordinary object (for example, `[object Object]`) instead of failing conversion.
