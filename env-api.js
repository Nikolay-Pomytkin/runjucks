'use strict'

// Nunjucks 3.2.4 Environment API parity: EventEmitter interface, opts, filters/globals/tests
// getters, chaining return values, and extension object registration.

const { EventEmitter } = require('node:events')
const L = require('./env-loaders.js')

const BUILTIN_FILTERS = [
  'abs', 'batch', 'capitalize', 'center', 'default', 'dictsort', 'dump', 'escape', 'safe', 'first',
  'forceescape', 'groupby', 'indent', 'join', 'last', 'length', 'list', 'lower', 'nl2br', 'random',
  'reject', 'rejectattr', 'select', 'selectattr', 'replace', 'reverse', 'round', 'slice', 'sum',
  'sort', 'string', 'striptags', 'title', 'trim', 'truncate', 'upper', 'urlencode', 'urlize',
  'wordcount', 'float', 'int', 'd', 'e',
]
const BUILTIN_TESTS = [
  'callable', 'defined', 'divisibleby', 'escaped', 'equalto', 'eq', 'sameas', 'even', 'falsy', 'ge',
  'greaterthan', 'gt', 'le', 'lessthan', 'lt', 'lower', 'ne', 'null', 'number', 'odd', 'string',
  'truthy', 'undefined', 'upper', 'iterable', 'mapping',
]

const regs = new WeakMap()
function reg(env) {
  let r = regs.get(env)
  if (!r) {
    r = {
      filters: Object.create(null),
      asyncFilters: Object.create(null),
      globals: Object.create(null),
      tests: Object.create(null),
      extensions: Object.create(null),
      declarativeExtensions: Object.create(null),
      builtinFilters: Object.create(null),
      builtinTests: Object.create(null),
      builtinGlobals: Object.create(null),
    }
    regs.set(env, r)
  }
  return r
}

const optsMap = new WeakMap()

function define(target, name, value) {
  Object.defineProperty(target, name, { value, writable: true, configurable: true, enumerable: false })
}

function install(P, helpers) {
  for (const name of Object.getOwnPropertyNames(EventEmitter.prototype)) {
    if (name === 'constructor') continue
    if (typeof EventEmitter.prototype[name] !== 'function') continue
    if (Object.prototype.hasOwnProperty.call(P, name)) continue
    define(P, name, EventEmitter.prototype[name])
  }

  function markUnmanaged(env) {
    const s = L.states.get(env)
    if (s && s.managed) {
      s.managed = false
      s.loaders = []
      env.loaders = s.loaders
    }
  }
  helpers.markUnmanaged = markUnmanaged

  for (const method of ['setLoaderRoot', 'setTemplateMap', 'setLoaderCallback']) {
    const orig = P[method]
    if (typeof orig !== 'function') continue
    P[method] = function (...args) {
      const result = orig.apply(this, args)
      markUnmanaged(this)
      return result
    }
  }

  Object.defineProperty(P, 'opts', {
    configurable: true,
    enumerable: true,
    get() {
      let o = optsMap.get(this)
      if (!o) {
        o = { dev: false, autoescape: true, throwOnUndefined: false, trimBlocks: false, lstripBlocks: false }
        optsMap.set(this, o)
      }
      return o
    },
    set(v) {
      optsMap.set(this, v)
    },
  })
  helpers.recordOpts = (env, opts) => {
    const o = env.opts
    opts = opts || {}
    o.dev = !!opts.dev
    o.autoescape = opts.autoescape !== undefined ? opts.autoescape : true
    o.throwOnUndefined = !!opts.throwOnUndefined
    o.trimBlocks = !!opts.trimBlocks
    o.lstripBlocks = !!opts.lstripBlocks
    if (opts.tags) o.tags = opts.tags
  }

  const origConfigure = P.configure
  if (typeof origConfigure === 'function') {
    P.configure = function (opts) {
      const result = origConfigure.call(this, opts)
      if (opts && typeof opts === 'object') {
        const o = this.opts
        if ('dev' in opts) o.dev = !!opts.dev
        if ('autoescape' in opts) o.autoescape = opts.autoescape !== undefined ? opts.autoescape : true
        if ('throwOnUndefined' in opts) o.throwOnUndefined = !!opts.throwOnUndefined
        if ('trimBlocks' in opts) o.trimBlocks = !!opts.trimBlocks
        if ('lstripBlocks' in opts) o.lstripBlocks = !!opts.lstripBlocks
        if (opts.tags) o.tags = opts.tags
      }
      return result
    }
  }

  // Nunjucks SafeString shape: own string 'val' whose prototype's prototype is String.prototype.
  const safeStringProto = Object.create(String.prototype)
  Object.defineProperty(safeStringProto, 'valueOf', {
    value: function valueOf() {
      return this.val
    },
    writable: true,
    configurable: true,
  })
  Object.defineProperty(safeStringProto, 'toString', {
    value: function toString() {
      return this.val
    },
    writable: true,
    configurable: true,
  })
  // Globals are stored through JSON conversion too; hand SafeStrings over as the
  // internal safe marker while the registry keeps the original value.
  function safeGlobalValue(value) {
    if (value === null || typeof value !== 'object') return value
    const isSafe = (v) => {
      if (!v || typeof v !== 'object' || Array.isArray(v)) return false
      if (!Object.prototype.hasOwnProperty.call(v, 'val') || typeof v.val !== 'string') return false
      const proto = Object.getPrototypeOf(v)
      return proto != null && Object.getPrototypeOf(proto) === String.prototype
    }
    const walk = (v, seen) => {
      if (v === null || typeof v !== 'object') return v
      if (isSafe(v)) return { __runjucks_safe: v.val }
      if (typeof v.toJSON === 'function') return v
      if (seen.has(v)) return v
      seen.add(v)
      let out
      if (Array.isArray(v)) out = v.map((el) => walk(el, seen))
      else {
        out = {}
        for (const key of Object.keys(v)) out[key] = walk(v[key], seen)
      }
      seen.delete(v)
      return out
    }
    return walk(value, new Set())
  }

  function makeSafeString(val) {
    const out = Object.create(safeStringProto)
    out.val = String(val)
    return out
  }

  function literal(v) {
    return '__rj_args[' + v + ']'
  }

  // Builtins are evaluated in a private environment so later overrides of the same
  // name do not capture calls through a previously retrieved builtin.
  let builtinEvalEnv = null
  function encodeGetterArg(v) {
    // Native context conversion preserves undefined, including array elements.
    // A literal { __runjucks_undefined: true } is an ordinary user object.
    return v
  }

  function builtinFilterFn(env, name) {
    const r = reg(env)
    if (!r.builtinFilters[name]) {
      r.builtinFilters[name] = function (...args) {
        const call = args.length > 1 || (args.length === 1 && name !== 'abs')
        const argSrc = args.slice(1).map((_, i) => literal(i + 1)).join(', ')
        // Evaluate once and carry the actual safe-value discriminator beside the JSON.
        // Ordinary objects may have the same serialized shape as a SafeString.
        const src = '{% set __rj_result = __rj_args[0] | ' + name + (call ? '(' + argSrc + ')' : '') + ' %}' +
          '{{ __rj_result is escaped }}:{{ __rj_result | dump | safe }}'
        if (!builtinEvalEnv) builtinEvalEnv = new (require('./index.js').Environment)()
        const dumped = builtinEvalEnv.renderString(src, { __rj_args: args.map(encodeGetterArg) })
        const sep = dumped.indexOf(':')
        if (sep < 0 || sep === dumped.length - 1) return undefined
        const parsed = JSON.parse(dumped.slice(sep + 1))
        if (dumped.slice(0, sep) === 'true') {
          return makeSafeString(parsed.val)
        }
        return parsed
      }
    }
    return r.builtinFilters[name]
  }

  // Built-in tests operate on the original JavaScript operands (Nunjucks semantics),
  // so undefined, functions, and SafeStrings are not altered by context conversion.
  const BUILTIN_TEST_FNS = {
    callable: (value) => typeof value === 'function',
    defined: (value) => value !== undefined,
    divisibleby: (one, two) => one % two === 0,
    escaped: (value) => isSafeStringLike(value),
    equalto: (one, two) => one === two,
    even: (value) => value % 2 === 0,
    falsy: (value) => !value,
    ge: (one, two) => one >= two,
    greaterthan: (one, two) => one > two,
    le: (one, two) => one <= two,
    lessthan: (one, two) => one < two,
    lower: (value) => value.toLowerCase() === value,
    ne: (one, two) => one !== two,
    null: (value) => value === null,
    number: (value) => typeof value === 'number',
    odd: (value) => value % 2 === 1,
    string: (value) => typeof value === 'string',
    truthy: (value) => !!value,
    undefined: (value) => value === undefined,
    upper: (value) => value.toUpperCase() === value,
    iterable: (value) => !!value[Symbol.iterator],
    mapping: (value) => {
      const bool = value !== null && value !== undefined && typeof value === 'object' && !Array.isArray(value)
      return bool && !(value instanceof Set)
    },
  }
  BUILTIN_TEST_FNS.eq = BUILTIN_TEST_FNS.equalto
  BUILTIN_TEST_FNS.sameas = BUILTIN_TEST_FNS.equalto
  BUILTIN_TEST_FNS.gt = BUILTIN_TEST_FNS.greaterthan
  BUILTIN_TEST_FNS.lt = BUILTIN_TEST_FNS.lessthan

  function isSafeStringLike(value) {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return false
    if (!Object.prototype.hasOwnProperty.call(value, 'val') || typeof value.val !== 'string') return false
    const proto = Object.getPrototypeOf(value)
    return proto != null && Object.getPrototypeOf(proto) === String.prototype
  }

  function builtinTestFn(env, name) {
    const r = reg(env)
    if (!r.builtinTests[name]) {
      r.builtinTests[name] = BUILTIN_TEST_FNS[name] || function () {
        return false
      }
    }
    return r.builtinTests[name]
  }

  // Nunjucks globals.cycler / globals.joiner return stateful JS objects.
  function nunjucksCycler(...items) {
    let index = -1
    return {
      current: null,
      reset() {
        index = -1
        this.current = null
      },
      next() {
        index++
        if (index >= items.length) index = 0
        this.current = items[index]
        return this.current
      },
    }
  }

  function nunjucksJoiner(sep) {
    sep = sep || ','
    let first = true
    return function () {
      const val = first ? '' : sep
      first = false
      return val
    }
  }

  function builtinGlobalFn(env, name) {
    const r = reg(env)
    if (!r.builtinGlobals[name]) {
      r.builtinGlobals[name] = function (...args) {
        const argSrc = args.map((_, i) => literal(i)).join(', ')
        return JSON.parse(env.renderString('{{ ' + name + '(' + argSrc + ') | dump | safe }}', { __rj_args: args }))
      }
    }
    return r.builtinGlobals[name]
  }

  const origAddFilter = P.addFilter
  const origAddAsyncFilter = P.addAsyncFilter
  if (typeof origAddAsyncFilter === 'function') {
    P.addAsyncFilter = function (name, func) {
      const result = origAddAsyncFilter.call(this, name, func)
      reg(this).filters[name] = func
      // addAsyncFilter registrations return promises; they are not callback-style.
      if (reg(this).asyncFilters) delete reg(this).asyncFilters[name]
      return result
    }
  }
  const origAddAsyncGlobal = P.addAsyncGlobal
  if (typeof origAddAsyncGlobal === 'function') {
    P.addAsyncGlobal = function (name, value) {
      const result = origAddAsyncGlobal.call(this, name, value)
      reg(this).globals[name] = { value }
      return result
    }
  }
  P.addFilter = function (name, func, async) {
    if (async) {
      // Nunjucks async filters use the callback style (input, ...args, callback).
      let syncDone = false
      const wrapped = function (input, ...args) {
        let called = false
        let cbErr
        let cbRes
        func.call(this, input, ...args, (err, res) => {
          called = true
          cbErr = err
          cbRes = res
        })
        if (cbErr) throw cbErr
        if (!called) {
          const err = new Error('async filter did not complete synchronously')
          err.__rjAsyncDeferred = true
          throw err
        }
        syncDone = true
        return cbRes
      }
      origAddFilter.call(this, name, wrapped)
    } else {
      origAddFilter.call(this, name, func)
    }
    reg(this).filters[name] = func
    if (async) reg(this).asyncFilters[name] = true
    else delete reg(this).asyncFilters[name]
    return this
  }

  define(P, 'getFilter', function getFilter(name) {
    const r = reg(this)
    if (r.filters[name]) return r.filters[name]
    if (BUILTIN_FILTERS.includes(name)) return builtinFilterFn(this, name)
    throw new Error('filter not found: ' + name)
  })

  const origAddGlobal = P.addGlobal
  P.addGlobal = function (name, value) {
    const box = { value }
    if (value !== undefined) {
      const converted = typeof value === 'function' ? value : safeGlobalValue(value)
      origAddGlobal.call(this, name, converted)
      if (typeof value !== 'function') {
        try {
          // Native registration copies the value. Keep the original object for
          // getGlobal(), but transfer the same registration-time value to workers.
          box.snapshot = structuredClone(converted)
        } catch {
          // Preserve the previous transfer behavior for values that cannot be cloned.
        }
      }
    }
    else {
      // Native globals cannot store undefined; null renders as an empty string, like Nunjucks.
      origAddGlobal.call(this, name, null)
    }
    reg(this).globals[name] = box
    return this
  }
  define(P, 'getGlobal', function getGlobal(name) {
    const r = reg(this)
    if (Object.prototype.hasOwnProperty.call(r.globals, name)) {
      const v = r.globals[name].value
      if (typeof v === 'undefined') throw new Error('global not found: ' + name)
      return v
    }
    if (name === 'range') return builtinGlobalFn(this, name)
    if (name === 'cycler') return nunjucksCycler
    if (name === 'joiner') return nunjucksJoiner
    throw new Error('global not found: ' + name)
  })

  const origAddTest = P.addTest
  P.addTest = function (name, func) {
    origAddTest.call(this, name, func)
    reg(this).tests[name] = func
    return this
  }
  define(P, 'getTest', function getTest(name) {
    const r = reg(this)
    if (r.tests[name]) return r.tests[name]
    if (BUILTIN_TESTS.includes(name)) return builtinTestFn(this, name)
    throw new Error('test not found: ' + name)
  })

  const origAddExtension = P.addExtension
  const origGetExtension = P.getExtension
  const origRemoveExtension = P.removeExtension
  P.addExtension = function (name, ext, blocks, process, options) {
    if (arguments.length < 3 && ext && typeof ext === 'object' && !Array.isArray(ext)) {
      ext.__name = name
      reg(this).extensions[name] = ext
      reg(this).sawObjectExtension = true
      const tags = Array.isArray(ext.tags) ? ext.tags : []
      if (typeof ext.process === 'function' && tags.length) {
        origAddExtension.call(
          this,
          name,
          tags,
          ext.blocks || null,
          ext.process.bind(ext),
          ext.autoescape === false ? { autoescape: false } : undefined,
        )
      }
      return this
    }
    origAddExtension.call(this, name, ext, blocks, process, options)
    reg(this).declarativeExtensions[name] = { tags: ext, blocks, process, options }
    delete reg(this).extensions[name]
    return this
  }
  P.getExtension = function (name) {
    const r = reg(this)
    if (Object.prototype.hasOwnProperty.call(r.extensions, name)) return r.extensions[name]
    const d = origGetExtension.call(this, name)
    // Nunjucks returns undefined for unknown extensions; declarative lookups keep null.
    if (d === null && !this.hasExtension(name) && r.sawObjectExtension) return undefined
    return d
  }
  P.removeExtension = function (name) {
    const r = reg(this)
    const objectStyle = Object.prototype.hasOwnProperty.call(r.extensions, name)
    delete r.extensions[name]
    delete r.declarativeExtensions[name]
    const existed = origRemoveExtension.call(this, name)
    // Nunjucks removeExtension returns undefined; declarative registrations keep the boolean.
    return objectStyle || r.sawObjectExtension ? undefined : existed
  }

  const origInvalidate = P.invalidateCache
  P.invalidateCache = function () {
    const s = L.states.get(this)
    if (s && s.managed) {
      for (const loader of s.loaders) if (loader) loader.cache = {}
    }
    return origInvalidate.call(this)
  }
}

module.exports = { install, regs, reg }
