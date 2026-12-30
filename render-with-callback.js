'use strict'

/**
 * Normalize Nunjucks-style omitted contexts and callbacks passed instead of a context.
 * @param {unknown} ctx
 * @param {unknown} cb
 */
function normalizeArgs(ctx, cb) {
  if (typeof ctx === 'function') {
    cb = ctx
    ctx = {}
  }
  if (typeof cb !== 'function') {
    throw new TypeError('cb must be a function')
  }
  return {
    ctx: ctx == null ? {} : ctx,
    /** @type {(err: unknown, html?: string | null) => void} */
    cb: /** @type {any} */ (cb),
  }
}

/**
 * @param {any} env
 * @param {boolean} inline
 * @param {boolean} async
 */
function methodName(env, inline, async) {
  if (inline) return async ? 'renderStringAsync' : 'renderString'
  if (
    !async &&
    env != null &&
    typeof env.renderTemplate !== 'function' &&
    typeof env.render === 'function'
  ) {
    // The package's top-level module exposes render(name, context).
    return 'render'
  }
  return async ? 'renderTemplateAsync' : 'renderTemplate'
}

/**
 * @param {any} env
 * @param {string} source
 * @param {unknown} context
 * @param {unknown} callback
 * @param {boolean} inline
 */
function syncRender(env, source, context, callback, inline) {
  const { ctx, cb } = normalizeArgs(context, callback)
  let html
  try {
    html = env[methodName(env, inline, false)](source, ctx)
  } catch (err) {
    cb(err)
    return
  }
  cb(null, html)
}

/**
 * @param {any} env
 * @param {string} source
 * @param {unknown} context
 * @param {unknown} callback
 * @param {boolean} inline
 */
function asyncRender(env, source, context, callback, inline) {
  const { ctx, cb } = normalizeArgs(context, callback)
  let result
  try {
    result = env[methodName(env, inline, true)](source, ctx)
  } catch (err) {
    Promise.resolve().then(() => cb(err))
    return
  }
  Promise.resolve(result).then(
    (html) => cb(null, html),
    (err) => cb(err),
  )
}

/**
 * Invoke Nunjucks-style (err, html) callbacks for a named template synchronously.
 * Pass the callback as the third argument to omit the context.
 * @param {any} env
 * @param {string} name
 * @param {unknown} ctx
 * @param {(err: Error | null, html?: string) => void} [cb]
 */
function renderWithCallback(env, name, ctx, cb) {
  syncRender(env, name, ctx, cb, false)
}

/**
 * Render a named template and deliver the result asynchronously.
 * @param {any} env
 * @param {string} name
 * @param {unknown} ctx
 * @param {(err: Error | null, html?: string) => void} [cb]
 */
function renderWithCallbackAsync(env, name, ctx, cb) {
  asyncRender(env, name, ctx, cb, false)
}

/**
 * Render an inline template source and invoke a synchronous (err, html) callback.
 * @param {any} env
 * @param {string} src
 * @param {unknown} ctx
 * @param {(err: Error | null, html?: string) => void} [cb]
 */
function renderStringWithCallback(env, src, ctx, cb) {
  syncRender(env, src, ctx, cb, true)
}

/**
 * Render an inline template source asynchronously with an (err, html) callback.
 * @param {any} env
 * @param {string} src
 * @param {unknown} ctx
 * @param {(err: Error | null, html?: string) => void} [cb]
 */
function renderStringWithCallbackAsync(env, src, ctx, cb) {
  asyncRender(env, src, ctx, cb, true)
}

module.exports = {
  renderWithCallback,
  renderWithCallbackAsync,
  renderStringWithCallback,
  renderStringWithCallbackAsync,
}
