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
  markUnmanaged(env)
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
  configuredDefaultEnv = env
  if (apiHelpers.recordOpts) apiHelpers.recordOpts(env, opts)
  if (templatesPath == null) {
    installEnvironmentLoaders(env, new FileSystemLoader('.', { noCache: opts && opts.noCache }))
  } else {
    applyTemplatesPath(env, templatesPath)
    // Expose Nunjucks-shaped loader metadata without replacing the native filesystem loader.
    const paths = templatesPath === '' ? '.' : templatesPath
    env.loaders = [new FileSystemLoader(Array.isArray(templatesPath) && templatesPath.length === 0 ? [] : paths, { noCache: opts && opts.noCache })]
  }
  if (opts && opts.express) {
    env.express(opts.express)
  }
  return env
}

// Nunjucks Environment loader support (new Environment(loaders, opts)).
const loadersLib = require('./env-loaders.js')
const { Loader, FileSystemLoader } = loadersLib

const NativeEnvironment = native.Environment
const nativeProto = NativeEnvironment.prototype

function isPlainObjectOrNull(v) {
  return v === null || v === undefined || isPlainObject(v)
}

/** Installs Nunjucks-style loaders on env (constructor argument). */
function installEnvironmentLoaders(env, loaders) {
  const state = loadersLib.getState(env)
  let list
  if (!loaders) {
    list = [new FileSystemLoader('views')]
  } else {
    list = Array.isArray(loaders) ? loaders : [loaders]
  }
  state.loaders = list
  state.managed = true
  env.loaders = list
  loadersLib.initLoaders(env, list)
  // The implicit default loader ("views") does not count as an explicitly configured loader,
  // so env.express(app) can still fall back to the Express views directory.
  if (loaders) loaderConfigured.add(env)
  nativeProto.__setNunjucksLoaderCallback.call(env, (name, parentPath) => {
    const info = loadersLib.lookupSync(state, name, parentPath || undefined)
    if (info && info.missing) {
      if (typeof info.resolvedName === 'string' && info.resolvedName !== name) {
        return { missingResolvedName: info.resolvedName }
      }
      return null
    }
    return loadersLib.sourceResult(info)
  })
}

function hasAsyncLoader(env) {
  const state = loadersLib.states.get(env)
  return Boolean(state && state.managed && state.loaders.some((l) => l && l.async))
}

class Environment extends NativeEnvironment {
  constructor(loaders, opts) {
    super()
    if (opts !== undefined && opts !== null && typeof this.configure === 'function') {
      this.configure(opts)
    }
    if (apiHelpers.recordOpts) apiHelpers.recordOpts(this, opts)
    installEnvironmentLoaders(this, loaders)
  }
}
Object.defineProperty(Environment, 'name', { value: 'Environment' })
// configure() returns native instances, so keep instanceof Environment true for them.
Object.defineProperty(Environment, Symbol.hasInstance, {
  value: (inst) => inst instanceof NativeEnvironment,
})


function normalizeTemplateSource(src) {
  if (typeof src === 'string') return src
  if (src instanceof String) return String(src)
  if (src && typeof src === 'object' && src.type === 'string' && typeof src.obj === 'string') return src.obj
  return String(src)
}

function isSafeStringShape(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  if (!Object.prototype.hasOwnProperty.call(value, 'val') || typeof value.val !== 'string') return false
  const proto = Object.getPrototypeOf(value)
  return proto != null && Object.getPrototypeOf(proto) === String.prototype
}

// Replaces Nunjucks SafeString instances with the internal safe marker, which survives
// JSON conversion. 'seen' tracks ancestors so shared references are copied independently.
function markSafeStrings(value, seen) {
  if (value === null || typeof value !== 'object') return value
  if (isSafeStringShape(value)) return { __runjucks_safe: value.val }
  if (value instanceof String) return value.toString()
  if (value instanceof Number || value instanceof Boolean) return value.valueOf()
  if (typeof value.toJSON === 'function') return value
  if (seen.has(value)) return value
  seen.add(value)
  let out
  if (Array.isArray(value)) {
    out = value.map((v) => markSafeStrings(v, seen))
  } else {
    out = {}
    for (const key of Object.keys(value)) out[key] = markSafeStrings(value[key], seen)
  }
  seen.delete(value)
  return out
}

const WORKER_ENCODED = '__rj_worker_encoded'

function defineWorkerProperty(obj, key, value) {
  if (key === '__proto__') {
    Object.defineProperty(obj, key, { value, writable: true, enumerable: true, configurable: true })
  } else {
    obj[key] = value
  }
}

function workerBoxedType(v) {
  const proto = Object.getPrototypeOf(v)
  if (proto === null || proto === Object.prototype) return null
  let c = proto === String.prototype ? String
    : proto === Number.prototype ? Number
    : proto === Boolean.prototype ? Boolean
    : null
  if (!c) {
    switch (Object.prototype.toString.call(v)) {
      case '[object String]': c = String; break
      case '[object Number]': c = Number; break
      case '[object Boolean]': c = Boolean; break
      default: return null
    }
  }
  try {
    c.prototype.valueOf.call(v)
    return c === String ? 'string' : c === Number ? 'number' : 'boolean'
  } catch {
    return null
  }
}

function isWorkerAccessor(v, key) {
  for (let cur = v; cur !== null && (typeof cur === 'object' || typeof cur === 'function'); cur = Object.getPrototypeOf(cur)) {
    const d = Object.getOwnPropertyDescriptor(cur, key)
    if (d) return d.get !== undefined || d.set !== undefined
  }
  return false
}

// Worker contexts cross a structured-clone boundary. Preserve Date, undefined,
// symbols, boxed primitives, and shared identity. Serialization hooks and their
// lazy accessors remain on the main thread and are called through RPC on demand.
function normalizeWorkerContext(value, bridge) {
  if (value === null || (typeof value !== 'object' && typeof value !== 'symbol')) return value
  const seen = new Map()
  const stack = new Set()
  const encode = (info) => ({ [WORKER_ENCODED]: info })

  function copy(v, root = false) {
    if (typeof v === 'symbol') {
      const globalKey = Symbol.keyFor(v)
      return encode(globalKey !== undefined
        ? { kind: 'symbol', registered: true, globalKey }
        : { kind: 'symbol', description: v.description })
    }
    if (v === null || typeof v !== 'object') return v
    if (stack.has(v)) {
      throw new TypeError('Converting circular structure to JSON')
    }
    if (seen.has(v)) return seen.get(v)
    stack.add(v)

    const safe = isSafeStringShape(v)
    const boxedType = safe || Array.isArray(v) ? null : workerBoxedType(v)
    let meta = null
    let defer = false
    if (bridge && !root) {
      let hook
      let threw = false
      try {
        hook = v.toJSON
      } catch {
        threw = true
      }
      let defaultDate = v instanceof Date && hook === Date.prototype.toJSON
      if (defaultDate) {
        // Date.prototype.toJSON delegates to overridable conversion methods.
        try {
          defaultDate = v.toISOString === Date.prototype.toISOString &&
            v.valueOf === Date.prototype.valueOf &&
            v.toString === Date.prototype.toString &&
            v[Symbol.toPrimitive] === Date.prototype[Symbol.toPrimitive]
        } catch {
          defaultDate = false
        }
      }
      if (threw || (typeof hook === 'function' && !defaultDate)) {
        const id = bridge.hooks.push(v) - 1
        const d = Object.getOwnPropertyDescriptor(v, 'toJSON')
        meta = { hook: id, hookThrew: threw, enumerableHook: Boolean(d && d.enumerable) }
        defer = true
      } else if (v instanceof Date && typeof hook !== 'function') {
        const d = Object.getOwnPropertyDescriptor(v, 'toJSON')
        meta = {
          disabledDate: true,
          disabledValue: hook,
          enumerableHook: Boolean(d && d.enumerable),
        }
      }
    }

    let out
    let safePayload
    if (safe) {
      safePayload = v.val
      out = {}
    } else if (v instanceof Date) {
      out = new Date(v.getTime())
    } else if (Array.isArray(v)) {
      out = []
    } else if (v instanceof RegExp) {
      out = new RegExp(v.source, v.flags)
    } else {
      out = {}
    }

    if (boxedType) {
      const C = boxedType === 'string' ? String : boxedType === 'number' ? Number : Boolean
      const boxed = { type: boxedType, value: C.prototype.valueOf.call(v) }
      if (Object.getPrototypeOf(v) === C.prototype) {
        try {
          if (boxedType === 'string' && v.toString !== String.prototype.toString) {
            const converted = v.toString()
            if (typeof converted === 'string') boxed.stringConversion = converted
          } else if (boxedType === 'number' && v.valueOf !== Number.prototype.valueOf) {
            const converted = v.valueOf()
            if (typeof converted === 'number') boxed.numberConversion = converted
          } else if (boxedType === 'boolean' && v.valueOf !== Boolean.prototype.valueOf) {
            const converted = v.valueOf()
            if (typeof converted === 'boolean') boxed.booleanDisplay = converted
          }
        } catch {}
      }
      meta = Object.assign(meta || {}, { boxed })
    }

    if (safe) {
      // Keep the safe payload separate from all public properties.
      meta = Object.assign(meta || {}, { safe: safePayload })
    }

    // User-owned keys matching transport markers must remain ordinary data.
    if (!safe && !Array.isArray(v)) {
      if (Object.prototype.hasOwnProperty.call(v, WORKER_ENCODED) ||
          Object.prototype.hasOwnProperty.call(v, '__rj_worker_safe')) {
        meta = Object.assign(meta || {}, { literal: true })
      }
    }

    const inheritedKeys = []
    if (!Array.isArray(v) && (safe || boxedType || v instanceof Date || v instanceof RegExp)) {
      for (const key in v) {
        if (key !== 'toJSON' && !Object.prototype.hasOwnProperty.call(v, key)) inheritedKeys.push(key)
      }
      if (inheritedKeys.length) meta = meta || {}
    }

    // Structured clone drops custom properties attached to Date and RegExp objects.
    if (v instanceof RegExp && (Object.keys(v).length > 0 || inheritedKeys.length > 0)) {
      out = {}
      meta = Object.assign(meta || {}, { regexp: new RegExp(v.source, v.flags) })
    } else if (v instanceof Date && (inheritedKeys.length > 0 || Object.keys(v).some((key) => key !== 'toJSON' || !meta))) {
      out = {}
      meta = Object.assign(meta || {}, { date: new Date(v.getTime()) })
    }

    if (meta && (meta.hook !== undefined || meta.disabledDate) && meta.enumerableHook && !Array.isArray(v)) {
      meta.keyOrder = Object.keys(v)
    }
    const encoded = meta ? encode(Object.assign({ kind: 'object', value: out }, meta)) : out
    seen.set(v, encoded)

    // A disabled Date hook can itself be an object or symbol.
    if (meta && meta.disabledDate) {
      encoded[WORKER_ENCODED].disabledValue = copy(meta.disabledValue)
    }

    const deferred = (key) => {
      const id = bridge.properties.push({ obj: v, key }) - 1
      return encode({ kind: 'getter', id })
    }

    if (Array.isArray(v)) {
      for (let i = 0; i < v.length; i++) {
        if (defer && isWorkerAccessor(v, String(i))) {
          out[i] = deferred(String(i))
          continue
        }
        const child = v[i]
        out[i] = typeof child === 'function' ? undefined : copy(child)
      }
    } else {
      for (const key of Object.keys(v)) {
        if (safe && key === 'val') continue
        if (boxedType === 'string') {
          const primitive = meta.boxed.value
          const index = Number(key)
          if (Number.isInteger(index) && index >= 0 && index < primitive.length && String(index) === key) continue
        }
        if (meta && (meta.hook !== undefined || meta.disabledDate) && key === 'toJSON') continue
        if (defer && isWorkerAccessor(v, key)) {
          defineWorkerProperty(out, key, deferred(key))
          continue
        }
        const child = v[key]
        if (typeof child === 'function') continue
        defineWorkerProperty(out, key, copy(child))
      }
    }
    if (inheritedKeys.length) {
      const inherited = {}
      for (const key of inheritedKeys) {
        if (defer && isWorkerAccessor(v, key)) {
          defineWorkerProperty(inherited, key, deferred(key))
          continue
        }
        const child = v[key]
        if (typeof child === 'function') continue
        defineWorkerProperty(inherited, key, copy(child))
      }
      encoded[WORKER_ENCODED].inherited = inherited
    }
    stack.delete(v)
    return encoded
  }
  return copy(value, true)
}

// Contexts reach the renderer through JSON conversion, which drops the SafeString
// prototype shape. Rewrite SafeString values to the internal safe marker first so
// safe values (e.g. from getFilter('safe')) stay unescaped, including nested ones.
function prepareRenderContext(ctx) {
  if (ctx === null || typeof ctx !== 'object') return ctx
  return markSafeStrings(ctx, new Set())
}

// setAutoescape changes the native setting without updating opts; mirror it so
// worker renders use the effective escaping configuration.
{
  const proto = NativeEnvironment && NativeEnvironment.prototype
  const origSetAutoescape = proto && proto.setAutoescape
  if (typeof origSetAutoescape === 'function') {
    proto.setAutoescape = function setAutoescape(enabled, ...rest) {
      const result = origSetAutoescape.call(this, enabled, ...rest)
      if (this.opts) this.opts.autoescape = enabled
      return result
    }
  }
}

let configuredDefaultEnv = null
const templateSources = new WeakMap()
const api = Object.assign({}, native, { configure, Environment })

// (Environment is the Nunjucks-compatible subclass declared above.)
// Track whether a loader was configured so `env.express(app)` only falls back to the
// Express `views` directory when the environment has no loader yet.
const loaderConfigured = new WeakSet()
const nativeLoaders = new WeakMap()

// Native filesystem loaders pin their roots when registered, independently of
// later changes to the process working directory.
function captureLoaderRoot(root) {
  const roots = Array.isArray(root) ? root : [root]
  return createMultiRootLoader(roots)
}
const randomSeeds = new WeakMap()
{
  const proto = NativeEnvironment && NativeEnvironment.prototype
  const origSetRandomSeed = proto && proto.setRandomSeed
  if (typeof origSetRandomSeed === 'function') {
    proto.setRandomSeed = function setRandomSeed(seed, ...rest) {
      const result = origSetRandomSeed.call(this, seed, ...rest)
      if (seed === undefined || seed === null) randomSeeds.delete(this)
      else randomSeeds.set(this, seed)
      return result
    }
  }
}
const apiHelpers = {}
require('./env-api.js').install(NativeEnvironment.prototype, apiHelpers)
function markUnmanaged(env) {
  if (apiHelpers.markUnmanaged) apiHelpers.markUnmanaged(env)
}
if (NativeEnvironment && NativeEnvironment.prototype) {
  for (const method of ['setLoaderRoot', 'setTemplateMap', 'setLoaderCallback']) {
    const orig = NativeEnvironment.prototype[method]
    if (typeof orig !== 'function') continue
    NativeEnvironment.prototype[method] = function (...args) {
      const result = orig.apply(this, args)
      loaderConfigured.add(this)
      // The native environment copies template maps at registration; keep the same snapshot.
      const stored = method === 'setTemplateMap' && args[0] && typeof args[0] === 'object' ? [{ ...args[0] }, ...args.slice(1)] : args
      const snapshot = { method, args: stored }
      if (method === 'setLoaderRoot') snapshot.loader = captureLoaderRoot(stored[0])
      nativeLoaders.set(this, snapshot)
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

// ---- Nunjucks getTemplate / render wrappers for constructor loaders ----
{
  const L = loadersLib
  const P = NativeEnvironment.prototype
  const compatGetTemplate = P.getTemplate
  const compatRender = P.render
  const TemplateClass = api.Template

  function managedState(env) {
    const s = L.states.get(env)
    return s && s.managed ? s : null
  }

  function normalizeGetTemplateArgs(args) {
    let [name, eagerCompile, parentName, ignoreMissing, cb] = args
    if (typeof eagerCompile === 'function') {
      cb = eagerCompile
      eagerCompile = false
      parentName = undefined
      ignoreMissing = undefined
    } else if (typeof parentName === 'function') {
      cb = parentName
      eagerCompile = eagerCompile || false
      parentName = undefined
      ignoreMissing = undefined
    }
    return { name, eagerCompile, parentName, ignoreMissing, cb }
  }

  function rawName(name) {
    if (name && typeof name === 'object' && name.raw && Object.prototype.toString.call(name) === '[object Object]') {
      return name.raw
    }
    return name
  }

  // Templates loaded through the native loaders (setTemplateMap, setLoaderRoot,
  // setLoaderCallback) are remembered so Template.render callbacks can dispatch
  // them to the worker by their loading identity.
  function resolveRelativeLookup(name, parent) {
    const parts = String(parent).split('\\').join('/').split('/')
    parts.pop()
    for (const part of name.split('/')) {
      if (part === '.' || part === '') continue
      if (part === '..') parts.pop()
      else parts.push(part)
    }
    return parts.join('/') || '.'
  }

  function nativeLookupName(args) {
    let name = rawName(args[0])
    if (typeof name !== 'string') return null
    const parentName = typeof args[1] === 'function' || typeof args[2] === 'function' ? undefined : args[2]
    if (typeof parentName === 'string' && parentName && (name.startsWith('./') || name.startsWith('../'))) {
      name = resolveRelativeLookup(name, parentName)
    }
    return name
  }

  function recordNativeTemplate(env, args, result) {
    const lookup = nativeLookupName(args)
    const remember = (tmpl) => {
      if (tmpl && typeof tmpl === 'object' && !templateSources.has(tmpl)) {
        if (!lookup) return tmpl
        // ignore_missing returns an empty template (path '') that must not be reloaded by name.
        if (tmpl.path === '') templateSources.set(tmpl, { env, src: '', path: '' })
        else templateSources.set(tmpl, { env, named: lookup })
      }
      return tmpl
    }
    const cbIndex = args.findIndex((a) => typeof a === 'function')
    if (cbIndex !== -1) {
      const cb = args[cbIndex]
      const wrapped = args.slice()
      wrapped[cbIndex] = function (err, tmpl) {
        if (!err) remember(tmpl)
        return cb.apply(this, arguments)
      }
      return compatGetTemplate.apply(env, wrapped)
    }
    return remember(result)
  }

  function templateFromInfo(env, info, eagerCompile) {
    const text = loadersLib.sourceText(info.src)
    const tmpl = api.compile(text, env, info.path)
    templateSources.set(tmpl, { src: text, env, path: info.path })
    if (eagerCompile) tmpl.compile()
    return tmpl
  }

  function emptyTemplate(env, eagerCompile) {
    const tmpl = api.compile('', env, '')
    templateSources.set(tmpl, { src: '', env, path: '' })
    if (eagerCompile) tmpl.compile()
    return tmpl
  }

  function deliver(cb, err, tmpl) {
    if (typeof cb === 'function') {
      cb(err, tmpl)
      return undefined
    }
    if (err) throw err
    return tmpl
  }

  P.getTemplate = function getTemplate(...args) {
    const state = managedState(this)
    if (!state) {
      if (args.some((a) => typeof a === 'function')) return recordNativeTemplate(this, args, undefined)
      return recordNativeTemplate(this, args, compatGetTemplate.apply(this, args))
    }
    const a = normalizeGetTemplateArgs(args)
    let name = a.name
    if (name instanceof TemplateClass) {
      return compatGetTemplate.apply(this, args)
    }
    name = rawName(name)
    if (typeof name !== 'string') {
      throw new Error('template names must be a string: ' + name)
    }
    const parentName = a.parentName || undefined
    const cb = typeof a.cb === 'function' ? a.cb : null
    const anyAsync = state.loaders.some((l) => l && l.async)

    const build = (info) => {
      if (!info || info.missing) {
        if (a.ignoreMissing) return emptyTemplate(this, a.eagerCompile)
        throw new Error('template not found: ' + (info ? info.resolvedName : name))
      }
      return templateFromInfo(this, info, a.eagerCompile)
    }

    if (cb && anyAsync) {
      L.lookupAsync(state, name, parentName, (err, info) => {
        if (err) return cb(err)
        let tmpl
        try {
          tmpl = build(info)
        } catch (e) {
          return cb(e)
        }
        cb(null, tmpl)
      })
      return undefined
    }

    let info
    try {
      info = L.lookupSync(state, name, parentName)
    } catch (err) {
      if (L.isDeferred(err)) {
        // Nunjucks sync getTemplate returns undefined when an async loader has not finished.
        return undefined
      }
      if (cb && err && typeof err.message === 'string' && err.message.startsWith('template not found: ')) {
        cb(err)
        return undefined
      }
      throw err
    }
    let tmpl
    try {
      tmpl = build(info)
    } catch (err) {
      if (cb) {
        cb(err)
        return undefined
      }
      throw err
    }
    if (cb) {
      cb(null, tmpl)
      return undefined
    }
    return tmpl
  }

  const compatRenderString = P.renderString
  P.renderString = function renderString(src, ctx, opts, cb) {
    try {
      return compatRenderString.call(this, src, ctx, opts, cb)
    } catch (err) {
      if (L.isDeferred(err) && typeof ctx !== 'function' && typeof opts !== 'function' && typeof cb !== 'function') {
        return null
      }
      throw err
    }
  }

  P.render = function render(name, ctx, cb) {
    const state = managedState(this)
    if (!state) return compatRender.call(this, name, ctx, cb)
    if (typeof ctx === 'function') {
      cb = ctx
      ctx = {}
    }
    if (name instanceof TemplateClass) return compatRender.call(this, name, ctx, cb)
    if (typeof cb === 'function') {
      const anyAsync = state.loaders.some((l) => l && l.async)
      if (!anyAsync) {
        let tmpl
        try {
          tmpl = this.getTemplate(name)
        } catch (err) {
          process.nextTick(() => cb(err))
          return null
        }
        return compatRender.call(this, tmpl, ctx, cb)
      }
      this.getTemplate(name, (err, tmpl) => {
        if (err) {
          process.nextTick(() => cb(err))
          return
        }
        compatRender.call(this, tmpl, ctx, cb)
      })
      return null
    }
    let tmpl
    try {
      tmpl = this.getTemplate(name)
    } catch (err) {
      throw err
    }
    if (tmpl === undefined) return null
    return compatRender.call(this, tmpl, ctx)
  }
}


// ---- Asynchronous loader support through a worker thread ----
{
  const { Worker, MessageChannel } = require('node:worker_threads')
  const loaderErrors = new Map()
  let loaderErrorSeq = 1
  const L = loadersLib
  const apiRegs = require('./env-api.js')
  const P = NativeEnvironment.prototype

  function managedState(env) {
    const s = L.states.get(env)
    return s && s.managed ? s : null
  }

  function usesAsyncLoader(env) {
    const s = managedState(env)
    return Boolean(s && s.loaders.some((l) => l && l.async))
  }

  function hasDeferredAsyncFilter(env) {
    const r = apiRegs.regs.get(env)
    return Boolean(r && r.asyncFilters && Object.keys(r.asyncFilters).length)
  }

  const njRuntime = (() => {
    try {
      return null
    } catch {
      return null
    }
  })()

  function encodeReturn(v) {
    if (v && typeof v === 'object' && typeof v.then === 'function') {
      // Match the native bridge: reject unsupported Promises and prevent an
      // otherwise unhandled rejection from terminating the process.
      try {
        if (typeof v.catch === 'function') {
          const handled = v.catch(() => {})
          if (handled && typeof handled.catch === 'function') handled.catch(() => {})
        } else {
          Promise.resolve(v).catch(() => {})
        }
      } catch {
        // Report the unsupported Promise even if attaching a handler fails.
      }
      throw new Error(
        "async filter/global/extension callback returned a Promise. Callbacks " +
        "registered via addAsyncFilter/addAsyncGlobal/addExtension must be " +
        "synchronous functions, not async functions. The 'async' in the API name " +
        "refers to the async rendering mode, not the callback itself.",
      )
    }
    // Every value is wrapped so user-controlled object properties cannot be
    // mistaken for transport metadata or confer SafeString trust.
    if (v === undefined) return { kind: 'undefined' }
    if (v && typeof v === 'object' && typeof v.val === 'string' && Object.prototype.hasOwnProperty.call(v, 'val')) {
      const proto = Object.getPrototypeOf(v)
      if (proto && Object.getPrototypeOf(proto) === String.prototype) return { kind: 'safe', value: v.val }
    }
    if (typeof v === 'function') return { kind: 'value', value: null }
    return { kind: 'value', value: v }
  }

  function decodeArgs(args) {
    function unpack(node) {
      if (node.t === 'primitive') return node.v
      if (node.t === 'symbol') return node.description === undefined ? Symbol() : Symbol(node.description)
      if (node.t === 'array') return node.items.map(unpack)
      let out
      switch (node.t) {
        case 'safe': out = new api.runtime.SafeString(node.v); break
        case 'date': out = new Date(node.v === null ? NaN : node.v); break
        case 'regexp': out = new RegExp(node.source, node.flags); break
        case 'string': out = new String(node.v); break
        case 'number': out = new Number(node.v); break
        case 'boolean': out = new Boolean(node.v); break
        default: out = {}
      }
      for (const [k, child] of node.props) {
        Object.defineProperty(out, k, { value: unpack(child), writable: true, enumerable: true, configurable: true })
      }
      return out
    }
    return (args || []).map((a) => {
      if (a.kind === 'undefined') return undefined
      if (a.kind === 'exotic') return unpack(a.value)
      return a.value
    })
  }

  function setupFor(env) {
    const r = apiRegs.regs.get(env)
    const setup = { jinjaCompat: native.__getJinjaCompat(), opts: env.opts, filters: [], globals: [], tests: [], extensions: [], randomSeed: randomSeeds.has(env) ? randomSeeds.get(env) : null }
    const fns = { filters: new Map(), globals: new Map(), tests: new Map(), extensions: new Map() }
    if (r) {
      let id = 0
      for (const [name, fn] of Object.entries(r.filters)) {
        if (typeof fn !== 'function') continue
        const fid = id++
        setup.filters.push({ name, id: fid, async: Boolean(r.asyncFilters && r.asyncFilters[name]) })
        fns.filters.set(fid, { fn, async: Boolean(r.asyncFilters && r.asyncFilters[name]) })
      }
      id = 0
      for (const [name, ext] of Object.entries(r.declarativeExtensions || {})) {
        if (!ext || typeof ext.process !== 'function') continue
        const eid = id++
        setup.extensions.push({ name, id: eid, tags: ext.tags, blocks: ext.blocks || null, options: ext.options && typeof ext.options === 'object' ? { autoescape: ext.options.autoescape } : ext.options })
        fns.extensions.set(eid, ext.process)
      }
      for (const [name, ext] of Object.entries(r.extensions || {})) {
        if (!ext || typeof ext.process !== 'function' || !Array.isArray(ext.tags)) continue
        const eid = id++
        setup.extensions.push({ name, id: eid, tags: ext.tags, blocks: ext.blocks || null, options: ext.autoescape === false ? { autoescape: false } : undefined })
        fns.extensions.set(eid, ext.process.bind(ext))
      }
      id = 0
      for (const [name, fn] of Object.entries(r.tests)) {
        if (typeof fn !== 'function') continue
        const tid = id++
        setup.tests.push({ name, id: tid })
        fns.tests.set(tid, fn)
      }
      id = 0
      for (const [name, box] of Object.entries(r.globals)) {
        const value = box.value
        if (typeof value === 'function') {
          const gid = id++
          setup.globals.push({ name, id: gid, callable: true })
          fns.globals.set(gid, value)
        } else if (value !== undefined) {
          // Structured clone drops SafeString prototypes; transfer the safe marker instead.
          const transferred = Object.prototype.hasOwnProperty.call(box, 'snapshot')
            ? box.snapshot
            : markSafeStrings(value, new Set())
          setup.globals.push({ name, callable: false, value: transferred })
        }
      }
    }
    return { setup, fns }
  }


  function resolveNativeRelative(name, parent) {
    if (!parent || !(name.startsWith('./') || name.startsWith('../'))) return name
    const parts = String(parent).replace(/\\/g, '/').split('/')
    parts.pop()
    for (const part of name.split('/')) {
      if (part === '.' || part === '') continue
      if (part === '..') parts.pop()
      else parts.push(part)
    }
    return parts.join('/') || '.'
  }

  function loadNativeSnapshot(env, name, parent) {
    const snap = nativeLoaders.get(env)
    if (!snap) return null
    const resolved = resolveNativeRelative(String(name), parent)
    if (snap.method === 'setTemplateMap') {
      const map = snap.args[0] || {}
      if (!Object.prototype.hasOwnProperty.call(map, resolved)) return null
      return { src: String(map[resolved]), path: resolved }
    }
    if (snap.method === 'setLoaderCallback') {
      const fn = snap.args[0]
      const got = fn(resolved)
      if (got == null) return null
      if (typeof got === 'string') return { src: got, path: resolved }
      return { src: String(got.src), path: got.path == null ? resolved : got.path }
    }
    if (snap.method === 'setLoaderRoot') {
      const got = snap.loader(resolved)
      if (!got) return null
      return { src: got.src, path: got.path }
    }
    return null
  }

  function runInWorker(env, kind, source, context, cb, path) {
    const state = managedState(env)
    const sabControl = new SharedArrayBuffer(8)
    const sabData = new SharedArrayBuffer(32 * 1024 * 1024)
    const control = new Int32Array(sabControl)
    const data = new Uint8Array(sabData)
    const decoder = new TextDecoder()
    const encoder = new TextEncoder()
    const { port1, port2 } = new MessageChannel()
    const worker = new Worker(require('node:path').join(__dirname, 'env-loader-worker.js'), {
      workerData: { control: sabControl, data: sabData, port: port2 },
      transferList: [port2],
    })
    const { setup, fns } = setupFor(env)
    let finished = false
    const contextBridge = { hooks: [], properties: [] }

    function respond(obj) {
      const bytes = encoder.encode(JSON.stringify(obj))
      data.set(bytes, 0)
      Atomics.store(control, 1, bytes.length)
      Atomics.store(control, 0, 2)
      Atomics.notify(control, 0)
    }

    function handleRequest(msg) {
      if (msg.type === 'load') {
        if (!state) {
          try {
            const loaded = loadNativeSnapshot(env, msg.name, msg.parent || undefined)
            if (!loaded) return respond({ missing: true })
            respond(loaded)
          } catch (e) {
            respond({ error: e.message || String(e) })
          }
          return
        }
        L.lookupAsync(state, msg.name, msg.parent || undefined, (err, info) => {
          if (err) {
            loaderErrors.set(loaderErrorSeq, err)
            return respond({ error: 'runjucks-loader-error:' + loaderErrorSeq++, message: err.message || String(err) })
          }
          if (!info || info.missing) return respond({ missing: true })
          try {
            const src = L.sourceResult(info)
            respond({ src: src.src, path: src.path == null ? null : src.path })
          } catch (e) {
            respond({ error: e.message })
          }
        })
        return
      }
      if (msg.type === 'context-tojson' || msg.type === 'context-tojson-lookup' || msg.type === 'context-property') {
        try {
          let result
          if (msg.type === 'context-property') {
            const prop = contextBridge.properties[msg.id]
            if (!prop) throw new Error('context property not found')
            result = prop.obj[prop.key]
          } else {
            const obj = contextBridge.hooks[msg.id]
            if (!obj) throw new Error('context serialization hook not found')
            const hook = obj.toJSON
            if (msg.type !== 'context-tojson-lookup') {
              if (typeof hook !== 'function') throw new Error('context serialization hook is no longer callable')
              result = hook.call(obj, msg.key)
            }
          }
          if (typeof result === 'function') result = undefined
          // Normalize as a nested value so hooks on a returned property are retained.
          const holder = normalizeWorkerContext({ result }, contextBridge)
          const serialized = require('node:v8').serialize(holder.result).toString('base64')
          const response = { serialized }
          if (encoder.encode(JSON.stringify(response)).length > data.length) {
            throw new Error('runjucks worker RPC payload too large')
          }
          respond(response)
        } catch (e) {
          respond({ error: e && e.message ? e.message : String(e) })
        }
        return
      }
      if (msg.type === 'extension') {
        const fn = fns.extensions.get(msg.id)
        const args = decodeArgs(msg.args)
        if (typeof fn !== 'function') return respond({ error: 'callback not found' })
        try {
          const value = fn.apply(null, args)
          respond({ value: encodeReturn(value) })
        } catch (e) {
          respond({ error: e.message })
        }
        return
      }
      if (msg.type === 'filter' || msg.type === 'global' || msg.type === 'test') {
        const entry = msg.type === 'filter' ? fns.filters.get(msg.id) : msg.type === 'test' ? fns.tests.get(msg.id) : fns.globals.get(msg.id)
        const fn = msg.type === 'filter' && entry ? entry.fn : entry
        const args = decodeArgs(msg.args)
        if (typeof fn !== 'function') return respond({ error: 'callback not found' })
        if (msg.type === 'filter' && entry && entry.async) {
          let settled = false
          try {
            fn.call(null, ...args, (err, res) => {
              if (settled) return
              settled = true
              if (err) respond({ error: err.message || String(err) })
              else {
                try {
                  respond({ value: encodeReturn(res) })
                } catch (e) {
                  respond({ error: e.message })
                }
              }
            })
          } catch (e) {
            if (!settled) {
              settled = true
              respond({ error: e.message })
            }
          }
          return
        }
        try {
          const value = fn.apply(null, args)
          respond({ value: encodeReturn(value) })
        } catch (e) {
          respond({ error: e.message })
        }
        return
      }
      respond({ error: 'unknown rpc' })
    }

    function finish(err, html) {
      if (finished) return
      finished = true
      worker.terminate()
      process.nextTick(() => cb(err, html))
    }

    function waitForSignal() {
      const current = Atomics.load(control, 0)
      if (current === 1 || current === 3) {
        onSignal()
        return
      }
      const w = Atomics.waitAsync(control, 0, current)
      if (w.async) w.value.then(onSignal)
      else onSignal()
    }

    function onSignal() {
      const stateNow = Atomics.load(control, 0)
      if (stateNow === 1) {
        Atomics.store(control, 0, 4)
        const len = Atomics.load(control, 1)
        const msg = JSON.parse(decoder.decode(data.subarray(0, len)))
        handleRequest(msg)
        waitForSignal()
      } else if (stateNow === 3) {
        const len = Atomics.load(control, 1)
        const result = JSON.parse(decoder.decode(data.subarray(0, len)))
        if (result.ok) finish(null, result.html)
        else {
          const m = /runjucks-loader-error:(\d+)/.exec(result.error || '')
          if (m && loaderErrors.has(Number(m[1]))) {
            const orig = loaderErrors.get(Number(m[1]))
            loaderErrors.delete(Number(m[1]))
            finish(orig)
          } else finish(new Error(result.error))
        }
      } else {
        waitForSignal()
      }
    }

    worker.on('error', (err) => finish(err))
    let ctx = context
    if (ctx == null) ctx = {}
    try {
      ctx = normalizeWorkerContext(ctx, contextBridge)
      port1.postMessage({ type: 'render', kind, source, context: ctx, setup, path: path == null ? null : path })
    } catch (err) {
      worker.terminate()
      process.nextTick(() => cb(err))
      return
    }
    waitForSignal()
  }

  api.__runInWorkerForTemplate = (env, src, ctx, cb, path) => runInWorker(env, 'string', src, ctx, cb, path)
  api.__runInWorkerForNamedTemplate = (env, name, ctx, cb) => runInWorker(env, 'named', name, ctx, cb)

  const prevRender = P.render
  P.render = function render(name, ctx, cb) {
    if (typeof ctx === 'function') {
      cb = ctx
      ctx = {}
    }
    const passedTemplate = name instanceof api.Template ? templateSources.get(name) : null
    const owner = passedTemplate && passedTemplate.env ? passedTemplate.env : this
    if (typeof cb === 'function' && (usesAsyncLoader(this) || hasDeferredAsyncFilter(this) || (owner !== this && (usesAsyncLoader(owner) || hasDeferredAsyncFilter(owner))))) {
      if (name instanceof api.Template) {
        const stored = passedTemplate
        // A template renders with the environment it was compiled/loaded in, even
        // when passed to another environment's render().
        if (stored && stored.named) {
          runInWorker(owner, 'named', stored.named, ctx, cb)
          return null
        }
        if (stored && stored.src !== undefined) {
          runInWorker(owner, 'string', stored.src, ctx, cb, stored.path)
          return null
        }
      } else {
        // Match getTemplate(): Nunjucks also accepts template names as { raw: name }.
        const normalized = name && typeof name === 'object' && name.raw &&
          Object.prototype.toString.call(name) === '[object Object]' ? name.raw : name
        runInWorker(this, 'named', normalized, ctx, cb)
        return null
      }
    }
    return prevRender.call(this, name, ctx, cb)
  }

  const prevRenderString = P.renderString
  P.renderString = function renderString(src, ctx, opts, cb) {
    let callback = null
    if (typeof ctx === 'function') callback = ctx
    else if (typeof opts === 'function') callback = opts
    else if (typeof cb === 'function') callback = cb
    const path = opts && typeof opts === 'object' ? opts.path : undefined
    if (callback && (usesAsyncLoader(this) || hasDeferredAsyncFilter(this))) {
      let normalized
      try {
        normalized = require('./template-compat.js').sourceString(src)
      } catch (err) {
        process.nextTick(() => callback(err))
        return null
      }
      runInWorker(this, 'string', normalized, typeof ctx === 'function' ? {} : ctx, callback, path)
      return null
    }
    return prevRenderString.call(this, src, ctx, opts, cb)
  }

}


// Template.render callbacks must use the async-loader worker when includes load later.
{
  const tp = api.Template && api.Template.prototype
  if (tp && typeof tp.render === 'function') {
    const prev = tp.render
    tp.render = function render(context, parentFrame, callbackArg) {
      let cb
      if (typeof context === 'function') cb = context
      else if (typeof parentFrame === 'function') cb = parentFrame
      else if (typeof callbackArg === 'function') cb = callbackArg
      const stored = templateSources.get(this)
      const env = stored && stored.env
      const state = env && loadersLib.states.get(env)
      const asyncLoader = state && state.managed && state.loaders.some((l) => l && l.async)
      const regs = require('./env-api.js').regs.get(env)
      const asyncFilter = regs && regs.asyncFilters && Object.keys(regs.asyncFilters).length
      if (cb && (asyncLoader || asyncFilter) && stored && typeof api.__runInWorkerForTemplate === 'function') {
        const ctx = typeof context === 'function' ? {} : context
        if (stored.named) {
          api.__runInWorkerForNamedTemplate(env, stored.named, ctx == null ? {} : ctx, cb)
          return null
        }
        api.__runInWorkerForTemplate(env, stored.src, ctx == null ? {} : ctx, cb, stored.path)
        return null
      }
      return prev.apply(this, arguments)
    }
  }
}


// Nunjucks returns null from sync APIs when an async filter has not completed synchronously.
{
  const P = NativeEnvironment.prototype
  const isDeferredFilter = (err) => Boolean(err && typeof err.message === 'string' && err.message.includes('async filter did not complete synchronously'))
  for (const method of ['render', 'renderString', 'renderTemplate']) {
    const prev = P[method]
    if (typeof prev !== 'function') continue
    P[method] = function (...args) {
      const hasCb = args.some((a) => typeof a === 'function')
      try {
        return prev.apply(this, args)
      } catch (err) {
        if (!hasCb && isDeferredFilter(err)) return null
        throw err
      }
    }
  }
  const tp = api.Template && api.Template.prototype
  if (tp && typeof tp.render === 'function') {
    const prev = tp.render
    tp.render = function (...args) {
      const hasCb = args.some((a) => typeof a === 'function')
      try {
        return prev.apply(this, args)
      } catch (err) {
        if (!hasCb && isDeferredFilter(err)) return null
        throw err
      }
    }
  }
}


{
  const origCompile = api.compile
  if (typeof origCompile === 'function') {
    api.compile = function compile(src, env, path, eager) {
      const tmpl = origCompile.apply(this, arguments)
      const owner = env || (tmpl && tmpl.env)
      if (tmpl && owner) {
        if (!env && !nativeLoaders.has(owner)) nativeLoaders.set(owner, { method: 'setLoaderRoot', args: ['views'], loader: captureLoaderRoot('views') })
        templateSources.set(tmpl, { src: normalizeTemplateSource(src), env: owner, path })
      }
      return tmpl
    }
  }
  const OrigTemplate = api.Template
  if (typeof OrigTemplate === 'function') {
    api.Template = new Proxy(OrigTemplate, {
      construct(target, args, newTarget) {
        const tmpl = Reflect.construct(target, args, newTarget === api.Template ? target : newTarget)
        const env = args[1] || tmpl.env
        if (env) {
          if (!args[1] && !nativeLoaders.has(env)) nativeLoaders.set(env, { method: 'setLoaderRoot', args: ['views'], loader: captureLoaderRoot('views') })
          templateSources.set(tmpl, { src: normalizeTemplateSource(args[0]), env, path: args[2] })
        }
        return tmpl
      },
    })
  }
}


// Module-level callback rendering uses the default environment's prototype dispatch.
{
  const moduleRender = api.render
  const moduleRenderString = api.renderString
  api.render = function render(name, ctx, cb) {
    if (typeof ctx === 'function' || typeof cb === 'function' || (name && typeof name === 'object' && typeof name.render === 'function')) {
      const env = configuredDefaultEnv
      if (env) return env.render(name, ctx, cb)
    }
    return moduleRender.apply(this, arguments)
  }
  api.renderString = function renderString(src, ctx, opts, cb) {
    // Forward options ({ path }) and callbacks to the Nunjucks-compatible default
    // environment, even when configure() has not been called yet.
    if (arguments.length > 2 || [ctx, opts, cb].some((a) => typeof a === 'function')) {
      const env = configuredDefaultEnv || native.__defaultEnvironment()
      if (env) return env.renderString(src, ctx, opts, cb)
    }
    return moduleRenderString.apply(this, arguments)
  }
}


{
  const prevReset = api.reset
  if (typeof prevReset === 'function') {
    api.reset = function reset(...args) {
      configuredDefaultEnv = null
      return prevReset.apply(this, args)
    }
  }
}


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
module.exports.Loader = Loader
module.exports.FileSystemLoader = FileSystemLoader
