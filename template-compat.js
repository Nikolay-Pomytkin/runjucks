'use strict'

// Nunjucks-compatible argument overloads shared by api.js and index.js.
const installed = Symbol.for('runjucks.templateApiCompat')

function install(native) {
  if (!native || !native.Environment || !native.Template || native[installed]) return

  const Environment = native.Environment
  const Template = native.Template
  const ep = Environment.prototype
  const tp = Template.prototype

  const templateRender = tp.render
  const templateRenderAsync = tp.renderAsync
  const nativeGetTemplate = ep.getTemplate
  const nativeEnvRenderString = ep.renderString
  const nativeRenderTemplate = ep.renderTemplate
  const nativeRenderTemplateAsync = ep.renderTemplateAsync
  const envDescriptor = Object.getOwnPropertyDescriptor(tp, 'env')
  const environments = new WeakMap()

  function define(target, name, value) {
    Object.defineProperty(target, name, {
      value,
      writable: true,
      enumerable: true,
      configurable: true,
    })
  }

  function callbackError(cb, err) {
    process.nextTick(() => cb(err))
  }

  function runCallback(cb, run) {
    let result
    try {
      result = run()
    } catch (err) {
      callbackError(cb, err)
      return null
    }
    Promise.resolve(result).then(
      (html) => process.nextTick(() => cb(null, html)),
      (err) => callbackError(cb, err),
    )
    return null
  }

  function remember(tmpl, env) {
    if (env) environments.set(tmpl, env)
    return tmpl
  }

  function sourceString(src) {
    if (typeof src === 'string') return src
    const tag = Object.prototype.toString.call(src)
    if (tag === '[object String]') return String(src)
    if (tag === '[object Object]') {
      if (src.type === 'string') {
        if (typeof src.obj !== 'string') {
          throw new Error('src must be a string or an object describing the source')
        }
        return src.obj
      }
      if (src.type === 'code') {
        throw new Error("Precompiled template objects of type 'code' are not supported by Runjucks")
      }
      throw new Error(
        'Unexpected template object type ' + src.type + "; expected 'code', or 'string'",
      )
    }
    return src
  }

  function normalizeTemplateArgs(src, env, path, eagerCompile) {
    return [
      sourceString(src),
      env || undefined,
      path,
      eagerCompile == null ? eagerCompile : Boolean(eagerCompile),
    ]
  }

  const CompatTemplate = new Proxy(Template, {
    construct(target, args, newTarget) {
      const normalized = normalizeTemplateArgs(args[0], args[1], args[2], args[3])
      const tmpl = Reflect.construct(
        target,
        normalized,
        newTarget === CompatTemplate ? target : newTarget,
      )
      return remember(tmpl, normalized[1])
    },
  })

  function compile(src, env, path, eagerCompile) {
    const args = normalizeTemplateArgs(src, env, path, eagerCompile)
    return remember(new Template(args[0], args[1], args[2], args[3]), args[1])
  }

  function templateEnv() {
    let env = environments.get(this)
    if (!env) {
      env = envDescriptor.get.call(this)
      environments.set(this, env)
    }
    return env
  }

  function render(context, parentFrame, callbackArg) {
    if (arguments.length <= 1 && typeof context !== 'function') {
      return templateRender.call(this, context)
    }
    let cb
    if (typeof context === 'function') {
      cb = context
      context = {}
    } else if (typeof parentFrame === 'function') {
      cb = parentFrame
    } else if (typeof callbackArg === 'function') {
      cb = callbackArg
    }
    if (cb) {
      return runCallback(cb, () => templateRenderAsync.call(this, context == null ? {} : context))
    }
    return templateRender.call(this, context)
  }

  function isMissingError(err) {
    if (!err || typeof err.message !== 'string') return false
    return (
      err.message.startsWith('template not found: ') ||
      err.message.startsWith('no template loader configured (')
    )
  }

  function getTemplate(name, eagerCompile, parentName, ignoreMissing, cb) {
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

    let tmpl
    try {
      if (name instanceof Template) {
        tmpl = name
        if (eagerCompile) tmpl.compile()
      } else {
        if (
          name &&
          typeof name === 'object' &&
          name.raw &&
          Object.prototype.toString.call(name) === '[object Object]'
        ) {
          name = name.raw
        }
        if (typeof name !== 'string') {
          throw new Error('template names must be a string: ' + name)
        }
        tmpl = nativeGetTemplate.call(
          this,
          name,
          eagerCompile == null ? eagerCompile : Boolean(eagerCompile),
          parentName || undefined,
          Boolean(ignoreMissing),
        )
        remember(tmpl, this)
      }
    } catch (err) {
      if (typeof cb === 'function' && isMissingError(err)) {
        cb(err)
        return undefined
      }
      throw err
    }
    if (typeof cb === 'function') {
      cb(null, tmpl)
      return undefined
    }
    return tmpl
  }

  function environmentRender(name, ctx, cb) {
    if (typeof ctx === 'function') {
      cb = ctx
      ctx = {}
    }
    if (typeof cb === 'function') {
      return runCallback(cb, () =>
        name instanceof Template
          ? templateRenderAsync.call(name, ctx == null ? {} : ctx)
          : nativeRenderTemplateAsync.call(this, name, ctx == null ? {} : ctx),
      )
    }
    if (name instanceof Template) return render.call(name, ctx)
    return nativeRenderTemplate.call(this, name, ctx)
  }

  function environmentRenderString(src, ctx, opts, cb) {
    if (arguments.length <= 2 && typeof ctx !== 'function') {
      return nativeEnvRenderString.call(this, src, ctx)
    }
    if (typeof opts === 'function') {
      cb = opts
      opts = undefined
    }
    if (typeof ctx === 'function') {
      cb = ctx
      ctx = {}
    }
    const path = opts ? opts.path : undefined
    if (typeof cb === 'function') {
      return runCallback(cb, () => {
        const tmpl = compile(src, this, path)
        return templateRenderAsync.call(tmpl, ctx == null ? {} : ctx)
      })
    }
    if (path) {
      return templateRender.call(compile(src, this, path), ctx)
    }
    return nativeEnvRenderString.call(this, src, ctx)
  }

  define(tp, 'render', render)
  define(ep, 'getTemplate', getTemplate)
  define(ep, 'render', environmentRender)
  define(ep, 'renderString', environmentRenderString)
  if (envDescriptor && envDescriptor.get) {
    Object.defineProperty(tp, 'env', {
      configurable: true,
      enumerable: true,
      get: templateEnv,
    })
  }

  const nativeRender = native.render
  const nativeConfigure = native.configure
  const nativeReset = native.reset
  let defaultEnv = null

  function getDefaultEnv() {
    if (!defaultEnv) defaultEnv = native.__defaultEnvironment()
    return defaultEnv
  }

  function moduleRender(name, ctx, cb) {
    if (typeof cb === 'function' || typeof ctx === 'function' || name instanceof Template) {
      return environmentRender.call(getDefaultEnv(), name, ctx, cb)
    }
    return nativeRender(name, ctx)
  }

  function moduleRenderString(src, ctx, cb) {
    if (typeof cb === 'function' || typeof ctx === 'function') {
      return environmentRenderString.call(getDefaultEnv(), src, ctx, cb)
    }
    return nativeEnvRenderString.call(getDefaultEnv(), src, ctx)
  }

  function configure(opts) {
    const env = nativeConfigure(opts)
    defaultEnv = env
    return env
  }

  function reset() {
    nativeReset()
    defaultEnv = null
  }

  native.Template = CompatTemplate
  native.JsTemplate = CompatTemplate
  native.compile = compile
  native.render = moduleRender
  native.renderString = moduleRenderString
  native.configure = configure
  native.reset = reset
  Object.defineProperty(native, installed, { value: true })
}

module.exports = { install }
