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
function templateNameRelativeToViewsRoots(filePath, roots) {
  const absFile = path.resolve(filePath)
  for (const root of roots) {
    const rel = path.relative(root, absFile)
    if (rel && !rel.startsWith('..') && !path.isAbsolute(rel)) {
      return rel.split(path.sep).join('/')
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
  const realRoots = roots.map((r) => {
    try {
      return fs.realpathSync(r)
    } catch {
      return r
    }
  })
  return (name) => {
    const n = String(name).replace(/\\/g, '/')
    for (const root of realRoots) {
      const full = path.resolve(root, n)
      // Same containment rules as `setLoaderRoot`: `..` may normalize inside the root,
      // but nothing may escape it (including via symlinks).
      const rel = path.relative(root, full)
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
      // `path` lets relative ./ and ../ references stay in the root that supplied this template.
      return { src: fs.readFileSync(real, 'utf8'), path: real }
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
      const rel = templateNameRelativeToViewsRoots(filePath, relRoots)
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
