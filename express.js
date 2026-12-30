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

/** Express merges `res.locals` into `viewOpts` and may attach helper functions — only JSON data reaches the Rust renderer. */
function templateContextFromViewOpts(viewOpts) {
  // Express already builds `viewOpts` as `{ ...app.locals, ...res.locals, ...renderOptions }`,
  // so render options win over `res.locals`, which win over `app.locals` (same as Nunjucks).
  // Re-applying `_locals` here would let `res.locals` override explicit render options.
  const merged = { ...viewOpts }
  delete merged._locals
  try {
    return JSON.parse(JSON.stringify(merged))
  } catch {
    return {}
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
  const fromApp =
    typeof app.get === 'function' && app.get('views') ? app.get('views') : null
  const rawViews = opts.views ?? fromApp
  const roots = listViewsRoots(rawViews)
  const viewsRoot = roots[0]
  const exts = (Array.isArray(opts.ext) ? opts.ext : [opts.ext ?? 'njk']).map((e) =>
    String(e).replace(/^\./, ''),
  )
  const invalidateOnViewCacheOff = opts.invalidateOnViewCacheOff !== false
  const env = new Environment()
  if (opts.configure) {
    env.configure(opts.configure)
  }
  if (roots.length > 1) {
    env.setLoaderCallback(createMultiRootLoader(roots))
  } else {
    env.setLoaderRoot(viewsRoot)
  }
  const engine = (filePath, viewOpts, cb) => {
    try {
      if (
        invalidateOnViewCacheOff &&
        typeof app.get === 'function' &&
        app.get('view cache') === false
      ) {
        env.invalidateCache()
      }
      const viewsRaw =
        typeof app.get === 'function' && app.get('views')
          ? app.get('views')
          : rawViews
      const relRoots = listViewsRoots(viewsRaw)
      // Honor explicit engine roots before interpreting the filename through app settings.
      const mappingRoots = opts.views != null ? [...roots, ...relRoots] : relRoots
      const rel = templateNameRelativeToViewsRoots(filePath, mappingRoots)
      const ctx = templateContextFromViewOpts(viewOpts)
      const html = env.renderTemplate(rel, ctx)
      cb(null, html)
    } catch (err) {
      cb(err)
    }
  }
  for (const ext of exts) app.engine(ext, engine)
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
  if (!env.__runjucksHasLoader) {
    const fromApp =
      typeof app.get === 'function' && app.get('views') ? app.get('views') : 'views'
    const roots = listViewsRoots(fromApp)
    try {
      if (roots.length > 1) env.setLoaderCallback(createMultiRootLoader(roots))
      else env.setLoaderRoot(roots[0])
    } catch {
      // Leave the loader unset; rendering reports "no template loader configured".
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
