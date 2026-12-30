'use strict'

// Public Node entry point. Wraps the NAPI-RS generated `index.js` so module-level
// `configure(path?, opts?)` accepts the same argument shapes as Nunjucks 3.2.4
// (`configure('views')`, `configure(['a', 'b'], opts)`, `configure(opts)`), and so
// `Environment` gains Nunjucks-style `express(app)`.

const fs = require('node:fs')
const path = require('node:path')
const native = require('./index.js')

/** Nunjucks `lib.isObject`: plain objects only (arrays are treated as a path list). */
function isPlainObject(v) {
  return Object.prototype.toString.call(v) === '[object Object]'
}

function isOutsideRoot(rel) {
  return rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel)
}

/** Multi-root filesystem loader with the same containment rules as `setLoaderRoot`. */
function createMultiRootLoader(roots) {
  const realRoots = roots.map((r) => {
    const abs = path.resolve(String(r))
    try {
      return fs.realpathSync(abs)
    } catch {
      return abs
    }
  })
  return (name) => {
    const n = String(name).replace(/\\/g, '/')
    for (const root of realRoots) {
      const full = path.resolve(root, n)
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

function applyTemplatesPath(env, templatesPath) {
  if (templatesPath == null) return
  if (Array.isArray(templatesPath)) {
    if (templatesPath.length === 1) {
      env.setLoaderRoot(String(templatesPath[0]))
    } else if (templatesPath.length > 1) {
      env.setLoaderCallback(createMultiRootLoader(templatesPath))
    }
    return
  }
  env.setLoaderRoot(String(templatesPath))
}

/**
 * Nunjucks-style `configure(templatesPath?, opts?)`.
 * `templatesPath` may be a directory string or an array of directories (searched in order).
 * If the first argument is a plain object it is treated as `opts` (Nunjucks behavior).
 * Supported opts: `autoescape`, `dev`, `throwOnUndefined`, `trimBlocks`, `lstripBlocks`, `tags`,
 * and `express` (an Express app; equivalent to `env.express(app)`).
 * `noCache` is accepted for compatibility: filesystem templates are re-read on every render.
 */
function configure(templatesPath, opts) {
  if (isPlainObject(templatesPath)) {
    opts = templatesPath
    templatesPath = null
  }
  opts = opts || {}
  const env = native.configure(opts)
  applyTemplatesPath(env, templatesPath)
  if (opts && opts.express) {
    env.express(opts.express)
  }
  return env
}

const api = Object.assign({}, native, { configure })

const Environment = native.Environment
// Track whether a loader was configured so `env.express(app)` only falls back to the
// Express `views` directory when the environment has no loader yet.
const loaderConfigured = new WeakSet()
if (Environment && Environment.prototype) {
  for (const method of ['setLoaderRoot', 'setTemplateMap', 'setLoaderCallback']) {
    const orig = Environment.prototype[method]
    if (typeof orig !== 'function') continue
    Environment.prototype[method] = function (...args) {
      const result = orig.apply(this, args)
      loaderConfigured.add(this)
      return result
    }
  }
  Object.defineProperty(Environment.prototype, '__runjucksHasLoader', {
    configurable: true,
    get() {
      return loaderConfigured.has(this)
    },
  })
}
if (Environment && Environment.prototype && typeof Environment.prototype.express !== 'function') {
  /**
   * Nunjucks `Environment.express(app)`: use this environment as the Express view engine.
   * Returns the environment.
   */
  Object.defineProperty(Environment.prototype, 'express', {
    configurable: true,
    writable: true,
    value: function express(app) {
      const { attachExpressView } = require('./express.js')
      return attachExpressView(this, app)
    },
  })
}

module.exports = api
// Explicit assignments keep named ESM imports (`import { Environment } from '@zneep/runjucks'`) working.
module.exports.Environment = api.Environment
module.exports.JsEnvironment = api.JsEnvironment
module.exports.Template = api.Template
module.exports.JsTemplate = api.JsTemplate
module.exports.compile = api.compile
module.exports.configure = configure
module.exports.render = api.render
module.exports.renderString = api.renderString
module.exports.renderStringFromJson = api.renderStringFromJson
module.exports.renderStringFromJsonBuffer = api.renderStringFromJsonBuffer
module.exports.reset = api.reset
