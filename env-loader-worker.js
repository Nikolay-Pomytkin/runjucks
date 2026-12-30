'use strict'

// Worker-side renderer for environments that use asynchronous Nunjucks loaders.
// The worker runs the synchronous renderer and blocks (Atomics.wait) whenever it needs a
// template source or a JavaScript callback result from the main thread, which performs the
// asynchronous work and wakes the worker.

const { workerData } = require('node:worker_threads')
const api = require('./api.js')

const control = new Int32Array(workerData.control)
const data = new Uint8Array(workerData.data)
const encoder = new TextEncoder()
const decoder = new TextDecoder()

function rpc(message) {
  const bytes = encoder.encode(JSON.stringify(message))
  if (bytes.length > data.length) throw new Error('runjucks worker RPC payload too large')
  data.set(bytes, 0)
  Atomics.store(control, 1, bytes.length)
  Atomics.store(control, 0, 1)
  Atomics.notify(control, 0)
  for (;;) {
    // Use one snapshot for both the check and the wait, so a response published
    // between them cannot make this wait on the already-completed state.
    const current = Atomics.load(control, 0)
    if (current === 2) break
    Atomics.wait(control, 0, current)
  }
  const len = Atomics.load(control, 1)
  const response = JSON.parse(decoder.decode(data.subarray(0, len)))
  Atomics.store(control, 0, 0)
  return response
}

function decodeValue(envelope) {
  if (envelope && typeof envelope === 'object') {
    if (envelope.kind === 'value') return envelope.value
    if (envelope.kind === 'safe') {
      // Mimic Nunjucks SafeString shape closely enough for the native SafeString check:
      // own string val whose prototype's prototype is String.prototype.
      const proto = Object.create(String.prototype)
      const obj = Object.create(proto)
      obj.val = envelope.value
      return obj
    }
  }
  return undefined
}

function buildEnv(setup) {
  require('./index.js').__setJinjaCompat(Boolean(setup.jinjaCompat))
  const env = new (require('./index.js').Environment)(); if (setup.opts) env.configure(setup.opts)
  if (setup.randomSeed !== undefined && setup.randomSeed !== null && typeof env.setRandomSeed === 'function') env.setRandomSeed(setup.randomSeed)
  env.__setNunjucksLoaderCallback((name, parent) => {
    const res = rpc({ type: 'load', name, parent: parent == null ? null : parent })
    if (res.error) throw new Error(res.error)
    if (res.missing) return null
    const out = { src: res.src }
    if (res.path != null) out.path = res.path
    return out
  })
  for (const f of setup.filters || []) {
    env.addFilter(f.name, function (...args) {
      const res = rpc({ type: 'filter', id: f.id, args: encodeArgs(args) })
      if (res.error) throw new Error(res.error)
      return decodeValue(res.value)
    })
  }
  for (const ext of setup.extensions || []) {
    env.addExtension(ext.name, ext.tags, ext.blocks, function (...args) {
      const res = rpc({ type: 'extension', id: ext.id, args: encodeArgs(args) })
      if (res.error) throw new Error(res.error)
      return decodeValue(res.value)
    }, ext.options)
  }
  for (const t of setup.tests || []) {
    env.addTest(t.name, function (...args) {
      const res = rpc({ type: 'test', id: t.id, args: encodeArgs(args) })
      if (res.error) throw new Error(res.error)
      return decodeValue(res.value)
    })
  }
  for (const g of setup.globals || []) {
    if (g.callable) {
      env.addGlobal(g.name, function (...args) {
        const res = rpc({ type: 'global', id: g.id, args: encodeArgs(args) })
        if (res.error) throw new Error(res.error)
        return decodeValue(res.value)
      })
    } else {
      env.addGlobal(g.name, g.value)
    }
  }
  return env
}

function encodeArgs(args) {
  function special(v) {
    if (v === null || typeof v !== 'object') return null
    const proto = Object.getPrototypeOf(v)
    if (hasOwn(v, 'val') && typeof v.val === 'string' && proto && Object.getPrototypeOf(proto) === String.prototype) return 'safe'
    if (v instanceof Date) return 'date'
    if (v instanceof RegExp) return 'regexp'
    if (v instanceof String) return 'string'
    if (v instanceof Number) return 'number'
    if (v instanceof Boolean) return 'boolean'
    return null
  }
  function hasOwn(v, k) { return Object.prototype.hasOwnProperty.call(v, k) }
  function containsSpecial(v, seen) {
    if (typeof v === 'symbol') return true
    if (v === null || typeof v !== 'object') return false
    if (seen.has(v)) return false
    seen.add(v)
    if (special(v)) return true
    const found = Object.keys(v).some((k) => containsSpecial(v[k], seen))
    seen.delete(v)
    return found
  }
  function pack(v, ancestors, key = '', skipHook = false) {
    if (typeof v === 'symbol') return { t: 'symbol', description: v.description }
    if (v === null || typeof v !== 'object') return { t: 'primitive', v }
    if (ancestors.has(v)) throw new TypeError('Converting circular structure to JSON')
    ancestors.add(v)
    const kind = special(v)
    let node
    if (!kind && !skipHook && typeof v.toJSON === 'function') {
      ancestors.delete(v)
      const replaced = v.toJSON(key)
      // JSON serialization does not invoke toJSON again on the replacement.
      return pack(replaced, ancestors, key, true)
    }
    if (Array.isArray(v)) {
      node = { t: 'array', items: v.map((item, i) => pack(item, ancestors, String(i))) }
    } else {
      node = { t: kind || 'object', props: [] }
      if (kind === 'safe') node.v = v.val
      else if (kind === 'date') node.v = Number.isNaN(v.getTime()) ? null : v.getTime()
      else if (kind === 'regexp') { node.source = v.source; node.flags = v.flags }
      else if (kind === 'string') node.v = String.prototype.valueOf.call(v)
      else if (kind === 'number') {
        const n = Number.prototype.valueOf.call(v)
        node.v = Number.isFinite(n) ? n : String(n)
        node.nonfinite = !Number.isFinite(n)
      } else if (kind === 'boolean') node.v = Boolean.prototype.valueOf.call(v)
      for (const k of Object.keys(v)) {
        if (kind === 'safe' && k === 'val') continue
        if (kind === 'string' && /^(0|[1-9][0-9]*)$/.test(k) && Number(k) < v.length) continue
        const child = v[k]
        if (child === undefined || typeof child === 'function') continue
        node.props.push([k, pack(child, ancestors, k)])
      }
    }
    ancestors.delete(v)
    return node
  }
  return args.map((a) => {
    if (a === undefined) return { kind: 'undefined' }
    if (containsSpecial(a, new Set())) return { kind: 'exotic', value: pack(a, new Set()) }
    return { kind: 'value', value: a }
  })
}


function contextRpc(type, id, key) {
  const res = rpc({ type, id, key })
  if (res.error) throw new Error(res.error)
  const value = require('node:v8').deserialize(Buffer.from(res.serialized, 'base64'))
  return reviveWorkerSafeStrings(value)
}

function workerOwns(value, key) {
  return Object.prototype.hasOwnProperty.call(value, key)
}

function workerEncoding(value) {
  if (value !== null && typeof value === 'object' && !Array.isArray(value) &&
      workerOwns(value, '__rj_worker_encoded')) return value.__rj_worker_encoded
  return null
}

function reviveWorkerSafeStrings(value, seen) {
  if (value === null || typeof value !== 'object') return value
  seen = seen || new Map()
  if (seen.has(value)) return seen.get(value)

  function copyProperties(source, target, skip) {
    const keys = Array.isArray(source) ? source.map((_, i) => String(i)) : Object.keys(source)
    for (const key of keys) {
      if (skip && skip(key)) continue
      const child = source[key]
      const info = workerEncoding(child)
      if (info && info.kind === 'getter') {
        Object.defineProperty(target, key, {
          enumerable: true,
          configurable: true,
          get() { return contextRpc('context-property', info.id) },
        })
      } else {
        const revived = reviveWorkerSafeStrings(child, seen)
        if (key === '__proto__') {
          Object.defineProperty(target, key, { value: revived, writable: true, enumerable: true, configurable: true })
        } else {
          target[key] = revived
        }
      }
    }
    return target
  }

  // Preserve the existing revival behavior for ordinary values in place.
  function revive(value, literal = false) {
    if (value === null || typeof value !== 'object') return value
    if (seen.has(value)) return seen.get(value)
    const info = literal ? null : workerEncoding(value)
    if (info) {
      if (info.kind === 'symbol') {
        const sym = info.registered ? Symbol.for(info.globalKey)
          : info.description === undefined ? Symbol() : Symbol(info.description)
        seen.set(value, sym)
        return sym
      }
      let target
      const source = info.value
      if (info.regexp) {
        target = new RegExp(info.regexp.source, info.regexp.flags)
        seen.set(value, target)
        copyProperties(source, target)
      } else if (info.date) {
        target = new Date(info.date.getTime())
        seen.set(value, target)
        copyProperties(source, target)
      } else if (workerOwns(info, 'safe')) {
        const SafeString = api.runtime && api.runtime.SafeString
        target = new SafeString(info.safe)
        seen.set(value, target)
        copyProperties(source, target)
      } else if (info.boxed) {
        const b = info.boxed
        const C = b.type === 'string' ? String : b.type === 'number' ? Number : Boolean
        target = new C(b.value)
        seen.set(value, target)
        copyProperties(source, target)
        const override = (name, result) => Object.defineProperty(target, name, {
          configurable: true, writable: true, value() { return result },
        })
        if (workerOwns(b, 'stringConversion')) override('toString', b.stringConversion)
        if (workerOwns(b, 'numberConversion')) override('valueOf', b.numberConversion)
        if (workerOwns(b, 'booleanDisplay')) override('valueOf', b.booleanDisplay)
      } else {
        target = revive(source, Boolean(info.literal))
        seen.set(value, target)
      }
      if (info.hook !== undefined) {
        const descriptor = { configurable: true, enumerable: info.enumerableHook }
        if (info.hookThrew) {
          descriptor.get = () => {
            contextRpc('context-tojson-lookup', info.hook)
            return function toJSON(key) { return contextRpc('context-tojson', info.hook, key) }
          }
        } else {
          descriptor.writable = true
          descriptor.value = function toJSON(key) { return contextRpc('context-tojson', info.hook, key) }
        }
        Object.defineProperty(target, 'toJSON', descriptor)
      } else if (info.disabledDate) {
        Object.defineProperty(target, 'toJSON', {
          configurable: true,
          writable: true,
          enumerable: info.enumerableHook,
          value: revive(info.disabledValue),
        })
      }
      if (info.inherited) {
        const parent = Object.create(Object.getPrototypeOf(target))
        copyProperties(info.inherited, parent)
        Object.setPrototypeOf(target, parent)
      }
      if (info.keyOrder && !(target instanceof String)) {
        const saved = info.keyOrder.filter((key) => workerOwns(target, key)).map((key) => [key, Object.getOwnPropertyDescriptor(target, key)])
        for (const [key, descriptor] of saved) {
          if (descriptor.configurable) delete target[key]
        }
        for (const [key, descriptor] of saved) {
          if (descriptor.configurable) Object.defineProperty(target, key, descriptor)
        }
      }
      return target
    }
    if (!literal && workerOwns(value, '__rj_worker_safe') && typeof value.__rj_worker_safe === 'string') {
      const SafeString = api.runtime && api.runtime.SafeString
      const safe = typeof SafeString === 'function' ? new SafeString(value.__rj_worker_safe) : value
      seen.set(value, safe)
      copyProperties(value, safe, (key) => key === '__rj_worker_safe')
      return safe
    }
    seen.set(value, value)
    return copyProperties(value, value)
  }
  return revive(value)
}

const port = workerData.port
port.on('message', async (msg) => {
  if (msg.type === 'render') {
    let result
    try {
      const env = buildEnv(msg.setup)
      const ctx = reviveWorkerSafeStrings(msg.context == null ? {} : msg.context)
      // Callback rendering uses the async renderer, so async-only tags
      // (asyncEach, asyncAll, ifAsync) keep working inside the worker.
      let html
      if (msg.kind === 'string') {
        if (msg.path) {
          const tmpl = api.compile(msg.source, env, msg.path)
          html = await tmpl.renderAsync(ctx)
        } else {
          html = await env.renderStringAsync(msg.source, ctx)
        }
      } else {
        html = await env.renderTemplateAsync(msg.source, ctx)
      }
      result = { ok: true, html }
    } catch (err) {
      result = { ok: false, error: err && err.message ? err.message : String(err) }
    }
    const bytes = encoder.encode(JSON.stringify(result))
    data.set(bytes, 0)
    Atomics.store(control, 1, bytes.length)
    Atomics.store(control, 0, 3)
    Atomics.notify(control, 0)
  }
})
