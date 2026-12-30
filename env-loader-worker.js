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
  return args.map((a) => (a === undefined ? { kind: 'undefined' } : { kind: 'value', value: a }))
}


function reviveWorkerSafeStrings(value, seen) {
  if (value === null || typeof value !== 'object') return value
  seen = seen || new Map()
  if (seen.has(value)) return seen.get(value)
  if (Object.prototype.hasOwnProperty.call(value, '__rj_worker_safe') && typeof value.__rj_worker_safe === 'string') {
    const SafeString = api.runtime && api.runtime.SafeString
    const safe = typeof SafeString === 'function' ? new SafeString(value.__rj_worker_safe) : value
    seen.set(value, safe)
    for (const key of Object.keys(value)) {
      if (key === '__rj_worker_safe') continue
      safe[key] = reviveWorkerSafeStrings(value[key], seen)
    }
    return safe
  }
  seen.set(value, value)
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) value[i] = reviveWorkerSafeStrings(value[i], seen)
    return value
  }
  for (const key of Object.keys(value)) value[key] = reviveWorkerSafeStrings(value[key], seen)
  return value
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
