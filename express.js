'use strict'

const fs = require('node:fs')
const path = require('node:path')
const { Environment } = require('./index.js')

function resolveViewsDir(raw) {
  if (raw == null) return path.resolve(process.cwd())
  const first = Array.isArray(raw) ? raw[0] : raw
  return path.resolve(String(first))
}

/** @param {string | string[] | null | undefined} raw */
function listViewsRoots(raw) {
  if (raw == null) return [path.resolve(process.cwd())]
  if (Array.isArray(raw)) {
    const mapped = raw.map((r) => path.resolve(String(r)))
    return mapped.length > 0 ? mapped : [path.resolve(process.cwd())]
  }
  return [path.resolve(String(raw))]
}

/**
 * @param {string} filePath
 * @param {string[]} roots absolute
 */
function containedRelative(root, file) {
  const rel = path.relative(root, file)
  return rel && !isOutsideRoot(rel) ? rel.split(path.sep).join('/') : null
}

function templateNameRelativeToViewsRoots(filePath, roots) {
  const absFile = path.resolve(filePath)
  for (const root of roots) {
    const rel = containedRelative(root, absFile)
    if (rel) return rel
  }
  // Express may pass a canonical filename for a symlinked views directory, or vice versa.
  let realFile
  try {
    realFile = fs.realpathSync(absFile)
  } catch {
    realFile = null
  }
  if (realFile !== null) {
    for (const root of roots) {
      try {
        const rel = containedRelative(fs.realpathSync(root), realFile)
        if (rel) return rel
      } catch {
        // Ignore missing or inaccessible roots; other roots may still match.
      }
    }
  }
  return path.relative(roots[0], absFile).split(path.sep).join('/')
}

function isOutsideRoot(rel) {
  return rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel)
}

/**
 * @param {string[]} roots absolute
 */
function createMultiRootLoader(roots) {
  const searchRoots = roots.map((r) => {
    const abs = path.resolve(String(r))
    try {
      return { abs, canonical: fs.realpathSync(abs), aliases: [] }
    } catch {
      // Retry missing roots at load time; they may be created after configuration.
      return { abs, canonical: null, aliases: [] }
    }
  })
  const unique = []
  for (const entry of searchRoots) {
    const existing = unique.find(
      (r) =>
        (r.canonical !== null && r.canonical === entry.canonical) ||
        (r.abs === entry.abs),
    )
    if (existing) {
      if (!existing.aliases.includes(entry.abs)) existing.aliases.push(entry.abs)
    } else {
      if (entry.canonical !== null && entry.abs !== entry.canonical) {
        entry.aliases.push(entry.abs)
      }
      unique.push(entry)
    }
  }
  return (name) => {
    const raw = String(name)
    if (raw.includes('\0')) return null
    const n = raw.replace(/\\/g, '/')
    for (const entry of unique) {
      // Existing roots remain pinned to the directory configured by the application.
      // A root that did not exist at configuration time becomes usable once created.
      let root = entry.canonical
      if (root === null) {
        try {
          root = fs.realpathSync(entry.abs)
        } catch {
          continue
        }
      }
      let full = path.resolve(root, n)
      let rel = path.relative(root, full)
      if (isOutsideRoot(rel) && path.isAbsolute(n)) {
        for (const alias of [entry.abs, ...entry.aliases]) {
          const aliasRel = path.relative(alias, path.resolve(n))
          if (!isOutsideRoot(aliasRel)) {
            full = path.resolve(root, aliasRel)
            rel = path.relative(root, full)
            break
          }
        }
      }
      if (isOutsideRoot(rel)) continue
      let real
      try {
        real = fs.realpathSync(full)
        if (!fs.statSync(real).isFile()) continue
      } catch {
        continue
      }
      const realRel = path.relative(root, real)
      if (isOutsideRoot(realRel)) continue
      // Preserve the requested location within the supplying root, like Nunjucks:
      // relative references from an internal symlink resolve beside the symlink.
      return { src: fs.readFileSync(real, 'utf8'), path: full }
    }
    return null
  }
}

/** Convert contexts containing cycles or BigInts while preserving unrelated locals. */
function convertNonJsonContext(root) {
  const ancestors = new WeakSet()
  const OMIT = Symbol('omit')

  function convert(value, key) {
    if (
      (value !== null && typeof value === 'object') ||
      typeof value === 'bigint'
    ) {
      if (typeof value.toJSON === 'function') value = value.toJSON(key)
    }
    if (typeof value === 'bigint') {
      const number = Number(value)
      return Number.isSafeInteger(number) ? number : value.toString()
    }
    if (value == null) return value
    if (typeof value === 'function' || typeof value === 'symbol') return OMIT
    if (typeof value !== 'object') return value

    if (value instanceof Number) return Number(value)
    if (value instanceof String) return String(value)
    if (value instanceof Boolean) return value.valueOf()

    if (ancestors.has(value)) return null
    ancestors.add(value)
    try {
      if (Array.isArray(value)) {
        const out = []
        for (let i = 0; i < value.length; i++) {
          const item = convert(value[i], String(i))
          out.push(item === OMIT ? null : item)
        }
        return out
      }
      const out = {}
      for (const k of Object.keys(value)) {
        const item = convert(value[k], k)
        if (item !== OMIT) {
          Object.defineProperty(out, k, {
            value: item,
            enumerable: true,
            writable: true,
            configurable: true,
          })
        }
      }
      return out
    } finally {
      ancestors.delete(value)
    }
  }

  return JSON.parse(JSON.stringify(convert(root, '')))
}

/** Express merges res.locals into viewOpts and may attach helper functions — only JSON data reaches the Rust renderer. */
function templateContextFromViewOpts(viewOpts) {
  // Express already builds viewOpts as { ...app.locals, ...res.locals, ...renderOptions },
  // so render options win over res.locals, which win over app.locals (same as Nunjucks).
  // Direct engine callers may pass unmerged _locals; those have lower priority.
  const suppliedLocals =
    viewOpts && typeof viewOpts._locals === 'object' && viewOpts._locals !== null
      ? viewOpts._locals
      : null
  const merged = suppliedLocals
    ? { ...suppliedLocals, ...viewOpts }
    : { ...viewOpts }
  delete merged._locals
  try {
    return JSON.parse(JSON.stringify(merged))
  } catch (err) {
    if (err instanceof TypeError && /circular|BigInt/i.test(err.message)) {
      return convertNonJsonContext(merged)
    }
    throw err
  }
}

const loaderTracking = new WeakMap()
const fallbackViews = new WeakMap()

function setEnvironmentRoots(env, roots) {
  if (roots.length > 1) env.setLoaderCallback(createMultiRootLoader(roots))
  else env.setLoaderRoot(roots[0])
}

function sameRoots(a, b) {
  return a.length === b.length && a.every((root, i) => root === b[i])
}

/**
 * Keep an implicit loader in sync with Express's views setting.
 * Explicitly replacing the environment's loader stops this synchronization.
 */
function followAppViews(env, app, initialRoots) {
  let tracking = loaderTracking.get(env)
  if (!tracking) {
    tracking = { active: null, internal: false }
    for (const method of ['setLoaderRoot', 'setTemplateMap', 'setLoaderCallback']) {
      const original = env[method]
      if (typeof original !== 'function') continue
      const state = tracking
      Object.defineProperty(env, method, {
        configurable: true,
        writable: true,
        value: function (...args) {
          const result = original.apply(this, args)
          if (this === env && !state.internal) state.active = null
          return result
        },
      })
    }
    loaderTracking.set(env, tracking)
  }
  const state = tracking
  const controller = {
    roots: [...initialRoots],
    previous: new Set(),
  }
  state.active = controller

  return {
    active() {
      return state.active === controller
    },
    sync() {
      if (state.active !== controller) return false
      const current = app.get('views')
      if (!current) return true
      const next = listViewsRoots(current)
      if (!sameRoots(controller.roots, next)) {
        state.internal = true
        try {
          setEnvironmentRoots(env, next)
          env.invalidateCache()
        } finally {
          state.internal = false
        }
        for (const root of controller.roots) controller.previous.add(root)
        for (const root of next) controller.previous.delete(root)
        controller.roots = next
      }
      return true
    },
    mappingRoots() {
      return [...controller.roots, ...controller.previous]
    },
  }
}

/**
 * Register Runjucks as an Express view engine.
 *
 * @param {import('express').Express} app
 * @param {object} [opts]
 * @param {string | string[]} [opts.views] - Template root directory (absolute or cwd-relative). Defaults to `app.get('views')` when set, otherwise `process.cwd()`. If `views` is an **array**, all roots are searched for template sources (via `setLoaderCallback`); relative names passed to `renderTemplate` are resolved against the root that contains the file Express resolved.
 * @param {string | string[]} [opts.ext] - Engine extension(s) without dot (default `njk`). Pass an array (e.g. `['njk', 'html']`) to render several extensions with Runjucks.
 * @param {import('./index.js').ConfigureOptions} [opts.configure] - Passed to `env.configure()` before `setLoaderRoot`.
 * @param {boolean} [opts.invalidateOnViewCacheOff] - When `true` (default), if `app.get('view cache') === false` (typical in development), call `env.invalidateCache()` before each render so disk-backed templates pick up lexer/parser changes without a stale parse cache. Express’s `view cache` controls Express’s own template path resolution cache; Runjucks additionally caches parsed ASTs — this option aligns “no view cache” with clearing that parse cache.
 * @returns {import('./index.js').Environment}
 */
function expressEngine(app, opts = {}) {
  opts = opts || {}
  const fromApp =
    typeof app.get === 'function' && app.get('views') ? app.get('views') : null
  const rawViews = opts.views ?? fromApp
  const roots = listViewsRoots(rawViews)
  const exts = (Array.isArray(opts.ext) ? opts.ext : [opts.ext ?? 'njk']).map((e) =>
    String(e).replace(/^\./, ''),
  )
  const invalidateOnViewCacheOff = opts.invalidateOnViewCacheOff !== false
  const env = new Environment()
  if (opts.configure) {
    env.configure(opts.configure)
  }
  setEnvironmentRoots(env, roots)
  const dynamicViews =
    opts.views == null && typeof app.get === 'function'
      ? followAppViews(env, app, roots)
      : null
  const activeViews = []
  const engine = (filePath, viewOpts, cb) => {
    let html
    try {
      if (
        invalidateOnViewCacheOff &&
        ((typeof app.get === 'function' && app.get('view cache') === false) ||
          (viewOpts != null && viewOpts.cache === false))
      ) {
        env.invalidateCache()
      }
      const viewsRaw =
        typeof app.get === 'function' && app.get('views')
          ? app.get('views')
          : rawViews
      const relRoots = listViewsRoots(viewsRaw)
      // Honor explicit engine roots before interpreting the filename through app settings.
      let mappingRoots = opts.views != null ? [...roots, ...relRoots] : relRoots
      if (dynamicViews && dynamicViews.sync()) {
        // Express can retain a previously resolved view in its own view cache.
        mappingRoots = dynamicViews.mappingRoots()
      }
      // Keep the relative name originally associated with an Express cached view,
      // including when the old and new view roots overlap.
      let mapping = mappingRoots
      const activeView = activeViews[activeViews.length - 1]
      if (
        dynamicViews &&
        dynamicViews.active() &&
        activeView &&
        viewOpts &&
        viewOpts.cache &&
        app.cache
      ) {
        const cached = app.cache[activeView.name]
        if (
          cached &&
          cached.path === filePath &&
          cached.engine === engine &&
          cached.root != null
        ) {
          const originalRoots = listViewsRoots(cached.root)
          const abs = path.resolve(filePath)
          if (originalRoots.some((root) => containedRelative(root, abs))) {
            mapping = originalRoots
          }
        }
      }
      const rel = templateNameRelativeToViewsRoots(filePath, mapping)
      const ctx = templateContextFromViewOpts(viewOpts)
      html = env.renderTemplate(rel, ctx)
    } catch (err) {
      cb(err)
      return
    }
    // An exception in the consumer callback must not call that callback twice.
    cb(null, html)
  }
  for (const ext of exts) app.engine(ext, engine)
  if (dynamicViews && typeof app.render === 'function') {
    const originalRender = app.render
    app.render = function render(name, ...args) {
      activeViews.push({ name })
      try {
        return originalRender.call(this, name, ...args)
      } finally {
        activeViews.pop()
      }
    }
  }
  return env
}

/**
 * Nunjucks `env.express(app)` equivalent: install a View class that renders the view name
 * (plus the default extension when the name has none) with `env`, like `nunjucks` does.
 * Unlike `expressEngine`, the view name is passed straight to the loader, so relative
 * `{% include %}` / `{% extends %}` resolve against the template's directory, and any file
 * extension works (`res.render('page.html')`).
 *
 * If `env` has no loader yet, it defaults to `app.get('views')` (or `./views`).
 *
 * @param {import('./index.js').Environment} env
 * @param {import('express').Express} app
 */
function attachExpressView(env, app) {
  let dynamicViews = null
  if (!env.__runjucksHasLoader) {
    const fromApp =
      typeof app.get === 'function' && app.get('views') ? app.get('views') : 'views'
    const roots = listViewsRoots(fromApp)
    try {
      setEnvironmentRoots(env, roots)
      if (typeof app.get === 'function') {
        dynamicViews = followAppViews(env, app, roots)
        fallbackViews.set(env, { app, controller: dynamicViews })
      }
    } catch {
      // Leave the loader unset; rendering reports "no template loader configured".
    }
  } else {
    const existing = fallbackViews.get(env)
    if (existing && existing.controller.active()) {
      // The fallback loader remains tied to the app that originally supplied it.
      dynamicViews = existing.controller
    }
  }
  function RunjucksView(name, viewOpts) {
    this.name = name
    this.defaultEngine = viewOpts.defaultEngine
    this.ext = path.extname(name)
    if (!this.ext && !this.defaultEngine) {
      throw new Error('No default engine was specified and no extension was provided.')
    }
    if (!this.ext) {
      this.name += this.ext =
        (this.defaultEngine[0] !== '.' ? '.' : '') + this.defaultEngine
    }
    this.path = this.name
  }
  RunjucksView.prototype.render = function render(viewOpts, cb) {
    let html
    try {
      if (dynamicViews) dynamicViews.sync()
      html = env.renderTemplate(this.name, templateContextFromViewOpts(viewOpts))
    } catch (err) {
      cb(err)
      return
    }
    cb(null, html)
  }
  app.set('view', RunjucksView)
  app.set('nunjucksEnv', env)
  app.set('runjucksEnv', env)
  return env
}

module.exports = { expressEngine, attachExpressView }
