'use strict'

/**
 * Fetch remote template sources and return a name → source map for {@link Environment#setTemplateMap}
 * or for use with {@link Environment#setLoaderCallback}.
 *
 * Runjucks has no built-in HTTP(S) loader in the native layer (render stays synchronous). Load sources
 * with fetch, then register them on the environment — same pattern as Nunjucks “WebLoader” in the
 * browser, adapted for Node.
 *
 * @param {{ name: string, url: string | URL }[]} entries - Template logical names and URLs to fetch.
 * @param {object} [options] - Optional URL resolution, fetch, and concurrency settings.
 * @returns {Promise<Record<string, string>>}
 */
async function fetchTemplateMap(entries, options = {}) {
  if (entries == null || typeof entries[Symbol.iterator] !== 'function') {
    throw new TypeError('fetchTemplateMap: entries must be an iterable of { name, url }')
  }
  if (options == null) options = {}
  if (typeof options !== 'object' || Array.isArray(options)) {
    throw new TypeError('fetchTemplateMap: options must be an object')
  }
  const concurrency = options.concurrency ?? 1
  if (!Number.isInteger(concurrency) || concurrency < 1) {
    throw new TypeError('fetchTemplateMap: concurrency must be a positive integer')
  }
  if (options.fetch != null && typeof options.fetch !== 'function') {
    throw new TypeError('fetchTemplateMap: options.fetch must be a function')
  }
  const requestInit = options.fetchOptions ?? {}
  if (typeof requestInit !== 'object' || Array.isArray(requestInit)) {
    throw new TypeError('fetchTemplateMap: options.fetchOptions must be an object')
  }

  const baseUrl = options.baseUrl != null ? new URL(options.baseUrl) : undefined

  // Validate the complete input before issuing requests.
  const requests = []
  for (const row of entries) {
    const name = row?.name
    const url = row?.url
    if (typeof name !== 'string' || (typeof url !== 'string' && !(url instanceof URL))) {
      throw new TypeError('fetchTemplateMap: each entry needs { name: string, url: string }')
    }
    let target = url instanceof URL ? url.href : url
    if (baseUrl) target = new URL(target, baseUrl).href
    requests.push({ name, target })
  }

  const out = {}
  if (requests.length === 0) return out

  const results = new Array(requests.length)
  const controller = new AbortController()
  const externalSignal = requestInit.signal
  const onExternalAbort = () => controller.abort(externalSignal.reason)
  if (externalSignal) {
    if (externalSignal.aborted) onExternalAbort()
    else externalSignal.addEventListener('abort', onExternalAbort, { once: true })
  }

  let next = 0
  let failed = false
  let failure

  function discardBody(res) {
    try {
      const cancelled = res.body?.cancel?.()
      if (cancelled && typeof cancelled.catch === 'function') cancelled.catch(() => {})
    } catch {
      // Preserve the HTTP error if releasing the response body fails.
    }
  }

  async function worker() {
    while (!failed && next < requests.length) {
      const index = next++
      const { name, target } = requests[index]
      try {
        controller.signal.throwIfAborted()
        const init = { ...requestInit, signal: controller.signal }
        const res = options.fetch != null
          ? await options.fetch(target, init)
          : await fetch(target, init)
        if (!res.ok) {
          discardBody(res)
          if (options.ignoreMissing && (res.status === 404 || res.status === 410)) {
            results[index] = { name, missing: true }
            continue
          }
          const status = res.statusText ? res.status + ' ' + res.statusText : String(res.status)
          const error = new Error('fetchTemplateMap: ' + target + ' failed with HTTP ' + status)
          error.status = res.status
          error.url = target
          throw error
        }
        const text = await res.text()
        if (typeof text !== 'string') {
          throw new TypeError('fetchTemplateMap: ' + target + ' did not return text')
        }
        results[index] = { name, text }
      } catch (error) {
        if (!failed) {
          failed = true
          failure = error
          controller.abort(error)
        }
        return
      }
    }
  }

  try {
    await Promise.all(
      Array.from({ length: Math.min(concurrency, requests.length) }, () => worker()),
    )
  } finally {
    if (externalSignal) externalSignal.removeEventListener('abort', onExternalAbort)
  }
  if (failed) throw failure

  for (const result of results) {
    if (result.missing) {
      delete out[result.name]
    } else {
      // Define an own data property so names such as "__proto__" remain normal template keys.
      Object.defineProperty(out, result.name, {
        value: result.text,
        enumerable: true,
        writable: true,
        configurable: true,
      })
    }
  }
  return out
}

module.exports = { fetchTemplateMap }
