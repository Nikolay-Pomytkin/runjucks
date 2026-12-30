
/**
 * Package surface audit: CommonJS + ESM entry points (main and every subpath),
 * runtime exports vs. TypeScript declarations, published files vs. runtime requires,
 * and an optional TypeScript typecheck of the declaration fixtures.
 */
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import { createRequire } from 'node:module'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const require = createRequire(path.join(root, 'package.json'))
const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'))

const PUBLIC_MAIN_EXPORTS = [
  'Environment',
  'Template',
  'Loader',
  'FileSystemLoader',
  'compile',
  'configure',
  'render',
  'renderString',
  'renderStringFromJson',
  'renderStringFromJsonBuffer',
  'reset',
]

function subpathSpecifier(subpath) {
  return subpath === '.' ? pkg.name : pkg.name + subpath.slice(1)
}

function exportEntries() {
  return Object.entries(pkg.exports).filter(([subpath]) => subpath !== './package.json')
}

test('package entry points agree: main/types and exports["."]', () => {
  assert.equal(pkg.main, 'api.js')
  assert.equal(pkg.types, 'api.d.ts')
  assert.equal(pkg.exports['.'].default, './' + pkg.main)
  assert.equal(pkg.exports['.'].types, './' + pkg.types)
  assert.equal(require.resolve(pkg.name), path.join(root, pkg.main))
})

test('every exports target exists, lists types first, and is published', () => {
  for (const [subpath, entry] of Object.entries(pkg.exports)) {
    if (typeof entry === 'string') {
      assert.ok(fs.existsSync(path.join(root, entry)), entry)
      continue
    }
    assert.equal(Object.keys(entry)[0], 'types', subpath + ': "types" must be the first condition')
    for (const target of Object.values(entry)) {
      assert.ok(fs.existsSync(path.join(root, target)), subpath + ' -> ' + target)
      assert.ok(pkg.files.includes(target.replace(/^\.\//, '')), target + ' missing from package.json files')
    }
  }
})

test('CommonJS: require() loads the main entry and every subpath with default and named access', () => {
  const main = require(pkg.name)
  for (const name of PUBLIC_MAIN_EXPORTS) {
    assert.ok(name in main, 'missing runtime export ' + name)
  }
  assert.equal(typeof main.Environment, 'function')
  assert.equal(main.renderString('{{ a }}', { a: 'cjs' }), 'cjs')

  const expected = {
    './express': ['expressEngine', 'attachExpressView'],
    './serialize-context': ['serializeContextForRender'],
    './fetch-template-map': ['fetchTemplateMap'],
    './install-jinja-compat': ['installJinjaCompat'],
    './render-with-callback': [
      'renderWithCallback',
      'renderWithCallbackAsync',
      'renderStringWithCallback',
      'renderStringWithCallbackAsync',
    ],
  }
  for (const [subpath] of exportEntries()) {
    if (subpath === '.') continue
    const mod = require(subpathSpecifier(subpath))
    assert.ok(expected[subpath], 'unexpected subpath ' + subpath)
    for (const name of expected[subpath]) {
      assert.equal(typeof mod[name], 'function', subpath + ' ' + name)
    }
    assert.deepEqual(Object.keys(mod).sort(), [...expected[subpath]].sort(), subpath + ' export names')
  }
  const { serializeContextForRender } = require(pkg.name + '/serialize-context')
  assert.deepEqual(serializeContextForRender(new Map([['a', 1]])), { a: 1 })
})

test('ESM: namespace, default, and named imports work for the main entry and every subpath', async () => {
  const ns = await import(pkg.name)
  for (const name of PUBLIC_MAIN_EXPORTS) {
    assert.ok(name in ns, 'missing ESM export ' + name)
  }
  assert.equal(ns.default.Environment, ns.Environment)
  assert.equal(ns.default.configure, ns.configure)
  assert.equal(ns.renderString('{{ a }}', { a: 'esm' }), 'esm')

  const named = await import(pkg.name)
  const { Environment, configure, renderString, Loader, FileSystemLoader, Template } = named
  for (const value of [Environment, configure, renderString, Loader, FileSystemLoader, Template]) {
    assert.equal(typeof value, 'function')
  }
  const env = configure({ autoescape: false })
  assert.ok(env instanceof Environment)
  assert.equal(renderString('hi {{ n }}', { n: 1 }), 'hi 1')
  assert.ok(new FileSystemLoader('.') instanceof Loader)

  const relative = await import(pathToFileURL(path.join(root, 'index.js')).href)
  assert.equal(typeof relative.Environment, 'function')
  const relativeApi = await import(pathToFileURL(path.join(root, 'api.js')).href)
  assert.equal(relativeApi.Environment, ns.Environment)

  for (const [subpath, entry] of exportEntries()) {
    if (subpath === '.') continue
    const mod = await import(subpathSpecifier(subpath))
    const cjs = require(subpathSpecifier(subpath))
    for (const key of Object.keys(cjs)) {
      assert.equal(mod[key], cjs[key], subpath + ' ESM named export ' + key)
      assert.equal(mod.default[key], cjs[key], subpath + ' ESM default export ' + key)
    }
    assert.equal(typeof entry.default, 'string')
  }
  const { installJinjaCompat } = await import(pkg.name + '/install-jinja-compat')
  const uninstall = installJinjaCompat()
  try {
    assert.equal(renderString('{{ True }}', {}), 'true')
  } finally {
    uninstall()
  }
})

test('top-level renderString forwards { path } options, with and without a callback', async () => {
  const os = await import('node:os')
  const api = require(pkg.name)
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'runjucks-top-opts-'))
  try {
    fs.mkdirSync(path.join(dir, 'sub'))
    fs.writeFileSync(path.join(dir, 'sub', 'part.njk'), 'SUB')
    fs.writeFileSync(path.join(dir, 'part.njk'), 'ROOT')
    api.reset()
    api.configure(dir)
    const src = '{% include "./part.njk" %}'
    const opts = { path: path.join(dir, 'sub', 'x.njk') }
    assert.equal(api.renderString(src, {}), 'ROOT')
    assert.equal(api.renderString(src, {}, opts), 'SUB')
    const viaCallback = await new Promise((resolve) => {
      api.renderString(src, {}, opts, (err, html) => resolve(err ? err : html))
    })
    assert.equal(viaCallback, 'SUB')
  } finally {
    api.reset()
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

function declaredNames(dts) {
  const names = new Set()
  const re = /^export\s+(?:declare\s+)?(?:abstract\s+)?(class|function|const|let|var|interface|type|namespace|enum)\s+([A-Za-z_$][\w$]*)/gm
  let m
  while ((m = re.exec(dts))) names.add(m[2])
  const star = /export\s+\*\s+from\s+['"]\.\/([\w.-]+)['"]/g
  while ((m = star.exec(dts))) {
    const target = path.join(root, m[1] + '.d.ts')
    for (const n of declaredNames(fs.readFileSync(target, 'utf8'))) names.add(n)
  }
  return names
}

test('every runtime export of the main entry and subpaths is declared in its .d.ts', () => {
  for (const [subpath, entry] of exportEntries()) {
    const runtime = require(path.join(root, entry.default))
    const declared = declaredNames(fs.readFileSync(path.join(root, entry.types), 'utf8'))
    for (const key of Object.keys(runtime)) {
      // Internal hooks (double underscore prefix) are intentionally undeclared.
      if (key.startsWith('__')) continue
      assert.ok(declared.has(key), subpath + ': runtime export "' + key + '" is missing from ' + entry.types)
    }
  }
  const mainDeclared = declaredNames(fs.readFileSync(path.join(root, pkg.types), 'utf8'))
  for (const name of PUBLIC_MAIN_EXPORTS) assert.ok(mainDeclared.has(name), name + ' declared')
})

test('Environment, Template, and loader members used by the declarations exist at runtime', () => {
  const api = require(pkg.name)
  const env = new api.Environment()
  for (const name of [
    'render', 'renderString', 'renderTemplate', 'renderStringAsync', 'renderTemplateAsync',
    'getTemplate', 'addFilter', 'getFilter', 'addTest', 'getTest', 'addGlobal', 'getGlobal',
    'addExtension', 'getExtension', 'hasExtension', 'removeExtension', 'configure',
    'invalidateCache', 'express', 'on', 'emit', 'setTemplateMap', 'setLoaderRoot',
    'setLoaderCallback', 'addAsyncFilter', 'addAsyncGlobal',
  ]) {
    assert.equal(typeof env[name], 'function', 'env.' + name)
  }
  assert.equal(typeof env.opts, 'object')
  assert.ok(Array.isArray(env.loaders))
  const tpl = api.compile('x')
  for (const name of ['render', 'renderAsync', 'compile']) assert.equal(typeof tpl[name], 'function', 'template.' + name)
  assert.ok('env' in tpl && 'path' in tpl)
  const loader = new api.FileSystemLoader('.')
  for (const name of ['getSource', 'resolve', 'isRelative', 'on', 'emit']) {
    assert.equal(typeof loader[name], 'function', 'loader.' + name)
  }
})

function localRequires(file) {
  const src = fs.readFileSync(path.join(root, file), 'utf8')
  const out = []
  const re = /require\(\s*['"](\.\/[^'"]+)['"]\s*\)/g
  let m
  while ((m = re.exec(src))) out.push(m[1])
  return out
}

test('npm pack ships every runtime file reachable from the published entry points', () => {
  const published = new Set(pkg.files)
  const queue = pkg.files.filter((f) => f.endsWith('.js'))
  const seen = new Set()
  while (queue.length) {
    const file = queue.pop()
    if (seen.has(file)) continue
    seen.add(file)
    assert.ok(fs.existsSync(path.join(root, file)), file + ' exists')
    for (const spec of localRequires(file)) {
      // Native addon binaries are shipped through optional platform packages.
      if (spec.endsWith('.node')) continue
      const resolved = path.posix.normalize(path.posix.join(path.posix.dirname(file), spec))
      const candidates = [resolved, resolved + '.js']
      const found = candidates.find((c) => fs.existsSync(path.join(root, c)))
      // Optional platform fallbacks (e.g. ./runjucks.wasi.cjs) are referenced but not shipped.
      if (!found) continue
      assert.ok(found, file + ' requires missing ' + spec)
      assert.ok(published.has(found), found + ' is required by ' + file + ' but missing from package.json files')
      if (found.endsWith('.js')) queue.push(found)
    }
  }

  const packed = spawnSync('npm', ['pack', '--dry-run', '--json', '--ignore-scripts'], {
    cwd: root,
    encoding: 'utf8',
  })
  assert.equal(packed.status, 0, packed.stderr)
  const [info] = JSON.parse(packed.stdout)
  const shipped = new Set(info.files.map((f) => f.path))
  for (const file of published) assert.ok(shipped.has(file), file + ' not in npm pack output')
  for (const file of seen) assert.ok(shipped.has(file), file + ' reachable at runtime but not packed')
  for (const dts of fs.readdirSync(root).filter((f) => f.endsWith('.d.ts'))) {
    assert.ok(shipped.has(dts), dts + ' not packed')
  }
})

function findTypeScript() {
  const candidates = [
    path.join(root, 'node_modules', 'typescript', 'lib', 'typescript.js'),
  ]
  if (process.env.RUNJUCKS_TYPESCRIPT) candidates.unshift(process.env.RUNJUCKS_TYPESCRIPT)
  return candidates.find((c) => fs.existsSync(c)) || null
}

test('TypeScript declaration fixtures typecheck (skipped when typescript is not installed)', (t) => {
  const tsPath = findTypeScript()
  if (!tsPath) {
    t.skip('typescript is not installed; declaration fixtures not typechecked')
    return
  }
  const fixtures = path.join(root, '__test__', 'types')
  const sources = fs.readdirSync(fixtures).filter((f) => f.endsWith('.ts')).map((f) => path.join(fixtures, f))
  assert.ok(sources.length > 0)
  const modes = [
    ['node16', 'node16'],
    ['nodenext', 'nodenext'],
    ['bundler', 'esnext'],
  ]
  for (const [resolution, moduleKind] of modes) {
    const result = spawnSync(
      process.execPath,
      [
        path.join(path.dirname(tsPath), '..', 'bin', 'tsc'),
        '--noEmit', '--strict', '--target', 'es2022',
        '--module', moduleKind, '--moduleResolution', resolution,
        '--resolveJsonModule',
        ...sources,
      ],
      { cwd: fixtures, encoding: 'utf8' },
    )
    assert.equal(result.status, 0, resolution + ':\n' + result.stdout + result.stderr)
  }
})

