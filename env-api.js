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
    o.autoescape = opts.autoescape != null ? opts.autoescape : true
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
        if ('autoescape' in opts) o.autoescape = opts.autoescape != null ? opts.autoescape : true
        if ('throwOnUndefined' in opts) o.throwOnUndefined = !!opts.throwOnUndefined
        if ('trimBlocks' in opts) o.trimBlocks = !!opts.trimBlocks
        if ('lstripBlocks' in opts) o.lstripBlocks = !!opts.lstripBlocks
        if (opts.tags) o.tags = opts.tags
      }
      return result
    }
  }

  function literal(v) {
    return '__rj_args[' + v + ']'
  }

  function builtinFilterFn(env, name) {
    const r = reg(env)
    if (!r.builtinFilters[name]) {
      r.builtinFilters[name] = function (...args) {
        const call = args.length > 1 || (args.length === 1 && name !== 'abs')
        const argSrc = args.slice(1).map((_, i) => literal(i + 1)).join(', ')
        const src = '{{ __rj_args[0] | ' + name + (call ? '(' + argSrc + ')' : '') + ' | dump | safe }}'
        const dumped = env.renderString(src, { __rj_args: args })
        if (dumped === '') return undefined
        const parsed = JSON.parse(dumped)
        if (parsed && typeof parsed === 'object' && !Array.isArray(parsed) && typeof parsed.val === 'string' && Object.keys(parsed).length === 2 && 'length' in parsed) {
          const safe = new String(parsed.val)
          safe.val = parsed.val
          return safe
        }
        return parsed
      }
    }
    return r.builtinFilters[name]
  }

  function builtinTestFn(env, name) {
    const r = reg(env)
    if (!r.builtinTests[name]) {
      r.builtinTests[name] = function (...args) {
        const argSrc = args.slice(1).map((_, i) => literal(i + 1)).join(', ')
        const src = '{{ __rj_args[0] is ' + name + (args.length > 1 ? '(' + argSrc + ')' : '') + ' }}'
        return env.renderString(src, { __rj_args: args }) === 'true'
      }
    }
    return r.builtinTests[name]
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
    if (value !== undefined) origAddGlobal.call(this, name, value)
    else {
      // Native globals cannot store undefined; null renders as an empty string, like Nunjucks.
      origAddGlobal.call(this, name, null)
    }
    reg(this).globals[name] = { value }
    return this
  }
  define(P, 'getGlobal', function getGlobal(name) {
    const r = reg(this)
    if (Object.prototype.hasOwnProperty.call(r.globals, name)) {
      const v = r.globals[name].value
      if (typeof v === 'undefined') throw new Error('global not found: ' + name)
      return v
    }
    if (name === 'range' || name === 'cycler' || name === 'joiner') return builtinGlobalFn(this, name)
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
          ext.process,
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
