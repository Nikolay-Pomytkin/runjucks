'use strict'

// Public Node entry point. Wraps the NAPI-RS generated `index.js` so module-level
// `configure(path?, opts?)` accepts the same argument shapes as Nunjucks 3.2.4
// (`configure('views')`, `configure(['a', 'b'], opts)`, `configure(opts)`), and so
// `Environment` gains Nunjucks-style `express(app)`.

const fs = require('node:fs')
const path = require('node:path')
const native = require('./index.js')
require('./template-compat.js').install(native)

/** Nunjucks `lib.isObject`: plain objects only (arrays are treated as a path list). */
function isPlainObject(v) {
  return Object.prototype.toString.call(v) === '[object Object]'
}

function isOutsideRoot(rel) {
  return rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel)
}

/** Multi-root filesystem loader with the same containment rules as `setLoaderRoot`. */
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

function applyTemplatesPath(env, templatesPath) {
  if (templatesPath == null) return
  if (Array.isArray(templatesPath)) {
    if (templatesPath.length === 0) {
      env.setLoaderCallback(() => null)
    } else if (templatesPath.length === 1) {
      env.setLoaderRoot(String(templatesPath[0]))
    } else if (templatesPath.length > 1) {
      env.setLoaderCallback(createMultiRootLoader(templatesPath))
    }
    return
  }
  env.setLoaderRoot(templatesPath === '' ? '.' : String(templatesPath))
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

// Nunjucks `new Environment(loaders?, opts?)`: apply `opts` at construction time.
// Loader arguments are not wired here (loaders are configured with setLoaderRoot /
// setTemplateMap / setLoaderCallback), matching the previous constructor behavior.
const NativeEnvironment = native.Environment
class Environment extends NativeEnvironment {
  constructor(loaders, opts) {
    super()
    if (opts !== undefined && opts !== null && typeof this.configure === 'function') {
      this.configure(opts)
    }
  }
}
Object.defineProperty(Environment, 'name', { value: 'Environment' })
// `configure()` returns native instances, so keep `instanceof Environment` true for them.
Object.defineProperty(Environment, Symbol.hasInstance, {
  value: (inst) => inst instanceof NativeEnvironment,
})

const api = Object.assign({}, native, { configure, Environment })

// (Environment is the Nunjucks-compatible subclass declared above.)
// Track whether a loader was configured so `env.express(app)` only falls back to the
// Express `views` directory when the environment has no loader yet.
const loaderConfigured = new WeakSet()
if (NativeEnvironment && NativeEnvironment.prototype) {
  for (const method of ['setLoaderRoot', 'setTemplateMap', 'setLoaderCallback']) {
    const orig = NativeEnvironment.prototype[method]
    if (typeof orig !== 'function') continue
    NativeEnvironment.prototype[method] = function (...args) {
      const result = orig.apply(this, args)
      loaderConfigured.add(this)
      return result
    }
  }
  Object.defineProperty(NativeEnvironment.prototype, '__runjucksHasLoader', {
    configurable: true,
    get() {
      return loaderConfigured.has(this)
    },
  })
}
if (NativeEnvironment && NativeEnvironment.prototype && typeof NativeEnvironment.prototype.express !== 'function') {
  /**
   * Nunjucks `Environment.express(app)`: use this environment as the Express view engine.
   * Returns the environment.
   */
  Object.defineProperty(NativeEnvironment.prototype, 'express', {
    configurable: true,
    writable: true,
    value: function express(app) {
      const { attachExpressView } = require('./express.js')
      return attachExpressView(this, app)
    },
  })
}


// Nunjucks-compatible `runtime.SafeString` / `runtime.markSafe` (drop-in for
// `nunjucks.runtime`). Instances passed in a render context, or returned from JS
// filters/globals, are not autoescaped. Detection in the native layer relies on
// `SafeString.prototype` inheriting from `String.prototype` with an own string `val`.
function SafeString(val) {
  if (typeof val !== 'string') {
    return val
  }
  this.val = val
  this.length = val.length
}
SafeString.prototype = Object.create(String.prototype, {
  length: {
    writable: true,
    configurable: true,
    value: 0,
  },
})
SafeString.prototype.valueOf = function valueOf() {
  return this.val
}
SafeString.prototype.toString = function toString() {
  return this.val
}

function copySafeness(dest, target) {
  if (dest instanceof SafeString) {
    return new SafeString(target)
  }
  return target.toString()
}

function markSafe(val) {
  const type = typeof val
  if (type === 'string') {
    return new SafeString(val)
  } else if (type !== 'function') {
    return val
  }
  return function wrapSafe() {
    const ret = val.apply(this, arguments)
    if (typeof ret === 'string') {
      return new SafeString(ret)
    }
    return ret
  }
}

native.__registerSafeString(SafeString)
delete api.__registerSafeString

const runtime = { SafeString, markSafe, copySafeness }

module.exports = api
api.runtime = runtime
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
module.exports.runtime = runtime
