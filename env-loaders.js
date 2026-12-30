'use strict'

// Nunjucks 3.2.4 compatible Environment loaders and Environment API methods.
//
// new Environment(loaders, opts) accepts the same loader arguments as Nunjucks: null/undefined
// (a FileSystemLoader searching "views"), a single loader, or an array of loaders. Loaders are
// consulted in order, template sources are cached per loader unless noCache is set, loaders that
// extend Loader invalidate their cache with emit('update', name), and relative ./ ../ references
// follow each loader's isRelative / resolve.

const fs = require('node:fs')
const path = require('node:path')
const { EventEmitter } = require('node:events')

const DEFERRED = Symbol('runjucks.asyncLoaderDeferred')

class Loader extends EventEmitter {
  resolve(from, to) {
    return path.resolve(path.dirname(from), to)
  }

  isRelative(filename) {
    return filename.indexOf('./') === 0 || filename.indexOf('../') === 0
  }
}

class FileSystemLoader extends Loader {
  constructor(searchPaths, opts) {
    super()
    if (typeof opts === 'boolean') {
      console.log(
        '[nunjucks] Warning: you passed a boolean as the second ' +
          'argument to FileSystemLoader, but it now takes an options ' +
          'object. See http://mozilla.github.io/nunjucks/api.html#filesystemloader',
      )
    }
    opts = opts || {}
    this.pathsToNames = {}
    this.noCache = !!opts.noCache
    if (searchPaths) {
      searchPaths = Array.isArray(searchPaths) ? searchPaths : [searchPaths]
      this.searchPaths = searchPaths.map(path.normalize)
    } else {
      this.searchPaths = ['.']
    }
    if (opts.watch) {
      let chokidar
      try {
        chokidar = require('chokidar')
      } catch {
        throw new Error('watch requires chokidar to be installed')
      }
      const paths = this.searchPaths.filter(fs.existsSync)
      const watcher = chokidar.watch(paths)
      watcher.on('all', (event, fullname) => {
        fullname = path.resolve(fullname)
        if (event === 'change' && fullname in this.pathsToNames) {
          this.emit('update', this.pathsToNames[fullname], fullname)
        }
      })
      watcher.on('error', (error) => {
        console.log('Watcher error: ' + error)
      })
    }
  }

  getSource(name) {
    let fullpath = null
    let realpath = null
    const paths = this.searchPaths
    const outside = (root, target) => {
      const rel = path.relative(root, target)
      return rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel)
    }
    for (let i = 0; i < paths.length; i++) {
      const basePath = path.resolve(paths[i])
      const p = path.resolve(paths[i], name)
      // Only allow the current directory and anything underneath it to be searched.
      if (outside(basePath, p) || !fs.existsSync(p)) continue
      let realBase, real
      try {
        realBase = fs.realpathSync(basePath)
        real = fs.realpathSync(p)
      } catch {
        continue
      }
      // Symbolic links must not lead outside the canonical search root either.
      if (outside(realBase, real)) continue
      fullpath = p
      realpath = real
      break
    }
    if (!fullpath) {
      return null
    }
    this.pathsToNames[fullpath] = name
    const source = {
      src: fs.readFileSync(realpath, 'utf-8'),
      path: fullpath,
      noCache: this.noCache,
    }
    this.emit('load', name, source)
    return source
  }
}

function resolveTemplate(loader, parentName, filename) {
  const isRelative = loader.isRelative && parentName ? loader.isRelative(filename) : false
  return isRelative && loader.resolve ? loader.resolve(parentName, filename) : filename
}

function deferredError() {
  const err = new Error('async loader did not complete synchronously')
  err[DEFERRED] = true
  return err
}

function isDeferred(err) {
  return Boolean(
    err &&
      (err[DEFERRED] ||
        (typeof err.message === 'string' &&
          err.message.includes('async loader did not complete synchronously'))),
  )
}

/** Per-environment loader state. */
const states = new WeakMap()

function getState(env) {
  let s = states.get(env)
  if (!s) {
    s = { loaders: [], managed: false }
    states.set(env, s)
  }
  return s
}

function initLoaders(env, loaders) {
  for (const loader of loaders) {
    loader.cache = {}
    if (typeof loader.on === 'function') {
      loader.on('update', (name, fullname) => {
        loader.cache[name] = null
        env.emit('update', name, fullname, loader)
      })
      loader.on('load', (name, source) => {
        env.emit('load', name, source, loader)
      })
    }
  }
}

/**
 * Nunjucks Environment.getTemplate lookup, synchronous portion.
 * Returns { src, path } or throws. Throws a deferred error when an async loader has not
 * completed synchronously. Returns null when missing.
 */
function lookupSync(state, name, parentName) {
  const loaders = state.loaders
  for (let i = 0; i < loaders.length; i++) {
    const loader = loaders[i]
    const hit = loader.cache[resolveTemplate(loader, parentName, name)]
    if (hit) return hit
  }
  let current = name
  let found
  for (let i = 0; i < loaders.length; i++) {
    const loader = loaders[i]
    current = resolveTemplate(loader, parentName, current)
    let src
    if (loader.async) {
      let called = false
      let cbErr
      let cbSrc
      loader.getSource(current, (err, res) => {
        called = true
        cbErr = err
        cbSrc = res
      })
      if (!called) throw deferredError()
      if (cbErr) throw cbErr
      src = cbSrc
    } else {
      src = loader.getSource(current)
    }
    if (src) {
      src.loader = loader
      found = src
      found.resolvedName = current
      break
    }
  }
  if (!found) return { missing: true, resolvedName: current }
  if (!found.noCache) {
    found.loader.cache[current] = found
  }
  return found
}

/** Asynchronous lookup used by callback APIs when a loader is async. */
function lookupAsync(state, name, parentName, cb) {
  const loaders = state.loaders
  for (let i = 0; i < loaders.length; i++) {
    const loader = loaders[i]
    const hit = loader.cache[resolveTemplate(loader, parentName, name)]
    if (hit) {
      cb(null, hit)
      return
    }
  }
  let current = name
  let i = -1
  const next = () => {
    i++
    if (i >= loaders.length) {
      finish(null, { missing: true, resolvedName: current })
      return
    }
    const loader = loaders[i]
    const handle = (err, src) => {
      if (err) finish(err)
      else if (src) {
        src.loader = loader
        src.resolvedName = current
        finish(null, src)
      } else next()
    }
    current = resolveTemplate(loader, parentName, current)
    try {
      if (loader.async) loader.getSource(current, handle)
      else handle(null, loader.getSource(current))
    } catch (err) {
      finish(err)
    }
  }
  const finish = (err, info) => {
    if (err) {
      cb(err)
      return
    }
    if (info && !info.missing && !info.noCache) info.loader.cache[current] = info
    cb(null, info)
  }
  next()
}

function sourceText(src) {
  if (typeof src === 'string') return src
  if (src instanceof String) return String(src)
  if (src && typeof src === 'object' && src.type === 'string' && typeof src.obj === 'string') return src.obj
  throw new Error('src must be a string or an object describing the source')
}

function sourceResult(info) {
  if (!info) return null
  const out = { src: sourceText(info.src) }
  if (typeof info.path === 'string' && info.path !== '') out.path = info.path
  if (typeof info.resolvedName === 'string') out.resolvedName = info.resolvedName
  return out
}

module.exports = {
  Loader,
  FileSystemLoader,
  DEFERRED,
  isDeferred,
  states,
  getState,
  initLoaders,
  lookupSync,
  lookupAsync,
  resolveTemplate,
  sourceResult,
  sourceText,
}
