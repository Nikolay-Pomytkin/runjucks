'use strict'

const CONSTANTS = [
  ['True', true],
  ['False', false],
  ['None', null],
]
let activeInstallations = 0
let restore = []

function environmentOverrides(env) {
  if (!env || typeof env.__jinjaGlobalNames !== 'function') return new Set()
  return new Set(env.__jinjaGlobalNames())
}

function define(target, key, value) {
  Object.defineProperty(target, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  })
}

function addConstants(context, getOverrides) {
  if (context === undefined) return context
  let value = context === null ? {} : context
  if (typeof value !== 'object') return context

  // Root toJSON hooks are called once, as they are by the native renderer.
  if (typeof value.toJSON === 'function') {
    value = value.toJSON('')
    if (value === null || typeof value !== 'object') return value
  }

  const merged = { ...value }
  // The root hook has already run; do not serialize its returned object again.
  if (context !== null && typeof context.toJSON === 'function') {
    delete merged.toJSON
  }
  let overrides
  for (const [name, constant] of CONSTANTS) {
    const present = Object.prototype.hasOwnProperty.call(merged, name)
    const current = present ? merged[name] : undefined
    if (
      present &&
      current !== undefined &&
      typeof current !== 'function' &&
      typeof current !== 'symbol'
    ) {
      continue
    }
    if (!overrides) overrides = getOverrides()
    if (overrides.has(name)) delete merged[name]
    else define(merged, name, constant)
  }
  return merged
}

function patch(target, key, factory) {
  if (!target || typeof target[key] !== 'function') return
  const descriptor = Object.getOwnPropertyDescriptor(target, key)
  const original = target[key]
  let enabled = true
  const replacement = factory(original, () => enabled)
  Object.defineProperty(target, key, {
    configurable: true,
    writable: true,
    enumerable: descriptor ? descriptor.enumerable : false,
    value: replacement,
  })
  restore.push(() => {
    enabled = false
    if (target[key] === replacement) {
      if (descriptor) Object.defineProperty(target, key, descriptor)
      else delete target[key]
    }
  })
}

function augmentJson(text, getOverrides) {
  let parsed
  try {
    parsed = JSON.parse(text)
  } catch {
    return text
  }
  if (parsed !== null && (typeof parsed !== 'object' || Array.isArray(parsed))) {
    return text
  }
  const overrides = getOverrides()
  const defaults = CONSTANTS.filter(([name]) => !overrides.has(name))
    .map(([name, value]) => JSON.stringify(name) + ':' + JSON.stringify(value))
    .join(',')

  if (parsed === null) return '{' + defaults + '}'
  if (!defaults) return text

  // Prefix defaults rather than reserializing, preserving large JSON numbers.
  // Explicit values later in the original object override these defaults.
  const start = text.indexOf('{')
  const rest = text.slice(start + 1)
  const empty = Object.keys(parsed).length === 0
  return text.slice(0, start + 1) + defaults + (empty ? '' : ',') + rest
}

function jsonWrapper(original, enabled, buffer, overridesFor) {
  return function (...args) {
    if (enabled() && args.length > 1) {
      const input = args[1]
      let text
      if (!buffer && typeof input === 'string') text = input
      else if (buffer && input instanceof Uint8Array) {
        text = Buffer.from(input.buffer, input.byteOffset, input.byteLength).toString('utf8')
      }
      if (text !== undefined) {
        const self = this
        const next = augmentJson(text, () => overridesFor(self))
        if (next !== text) args[1] = buffer ? Buffer.from(next, 'utf8') : next
      }
    }
    return original.apply(this, args)
  }
}

function defaultOverrides() {
  return new Set(require('./index.js').__defaultJinjaGlobalNames())
}

/**
 * Enable Nunjucks-compatible Jinja constants (True, False and None).
 * Array slice syntax is supported by Runjucks even without calling this function.
 *
 * Like Nunjucks, this affects rendering globally and returns a function that
 * disables this installation. Context values and registered globals take precedence.
 *
 * @returns {() => void}
 */
function installJinjaCompat() {
  if (activeInstallations === 0) {
    const native = require('./index.js')
    const api = require('./api.js')
    const proto = native.Environment.prototype

    for (const method of [
      'renderString',
      'renderTemplate',
      'renderStringAsync',
      'renderTemplateAsync',
    ]) {
      patch(proto, method, (original, enabled) => {
        return function (...args) {
          if (enabled() && args.length > 0) {
            const env = this
            args[1] = addConstants(args[1], () => environmentOverrides(env))
          }
          return original.apply(this, args)
        }
      })
    }

    patch(native.Template.prototype, 'render', (original, enabled) => {
      return function (...args) {
        if (enabled()) {
          const template = this
          args[0] = addConstants(args[0], () => environmentOverrides(template))
        }
        return original.apply(this, args)
      }
    })

    patch(proto, 'renderStringFromJson', (o, e) =>
      jsonWrapper(o, e, false, environmentOverrides),
    )
    patch(proto, 'renderStringFromJsonBuffer', (o, e) =>
      jsonWrapper(o, e, true, environmentOverrides),
    )

    for (const target of new Set([native, api])) {
      for (const method of ['render', 'renderString']) {
        patch(target, method, (original, enabled) => {
          return function (...args) {
            if (enabled() && args.length > 0) {
              args[1] = addConstants(args[1], () =>
                method === 'render' ? defaultOverrides() : new Set(),
              )
            }
            return original.apply(this, args)
          }
        })
      }

      for (const [method, buffer] of [
        ['renderStringFromJson', false],
        ['renderStringFromJsonBuffer', true],
      ]) {
        patch(target, method, (original, enabled) =>
          jsonWrapper(original, enabled, buffer, () => new Set()),
        )
      }
    }
  }

  activeInstallations++
  let installed = true
  return function uninstall() {
    if (!installed) return
    installed = false
    activeInstallations--
    if (activeInstallations === 0) {
      const callbacks = restore
      restore = []
      for (let i = callbacks.length - 1; i >= 0; i--) callbacks[i]()
    }
  }
}

module.exports = { installJinjaCompat }
