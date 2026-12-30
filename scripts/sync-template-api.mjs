// Reapply public compatibility hooks and declarations after NAPI regenerates its bindings.
import { readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')

function update(file, fn) {
  const path = join(root, file)
  const before = readFileSync(path, 'utf8')
  const after = fn(before)
  if (before !== after) writeFileSync(path, after)
}

update('index.js', (s) => {
  const hook = "require('./template-compat.js').install(nativeBinding)"
  if (s.includes(hook)) return s
  const marker = 'module.exports = nativeBinding'
  if (!s.includes(marker)) throw new Error('Cannot find generated binding exports in index.js')
  return s.replace(marker, hook + '\n\n' + marker)
})

const api = readFileSync(join(root, 'api.d.ts'), 'utf8')
const publicStart = api.indexOf('/** Error-first callback used by Nunjucks-compatible rendering methods. */')
if (publicStart < 0) throw new Error('Cannot find compatibility declarations in api.d.ts')
const publicTypes = api.slice(publicStart)

function extract(name) {
  const re = new RegExp('^export declare function ' + name + '\\([\\s\\S]*?\\n(?=\\n|export declare |/\\*\\*|declare module)', 'gm')
  const matches = publicTypes.match(re)
  if (!matches) throw new Error('Cannot find ' + name + ' declaration')
  return matches.map((m) => m.trimEnd()).join('\n')
}

update('index.d.ts', (s) => {
  const start = '// BEGIN Nunjucks compatibility declarations'
  const end = '// END Nunjucks compatibility declarations'
  const a = s.indexOf(start)
  if (a >= 0) {
    const b = s.indexOf(end, a)
    if (b < 0) throw new Error('Unterminated compatibility declarations in index.d.ts')
    s = s.slice(0, a).trimEnd() + '\n' + s.slice(b + end.length).trimStart()
  }

  for (const name of ['compile', 'render', 'renderString']) {
    const lines = s.split('\n')
    const indices = []
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].startsWith('export declare function ' + name + '(')) {
        let j = i
        while (j < lines.length && !/(?::\s*(?:string|null|undefined|Template)(?:\s*\|\s*\w+)*\s*)$/.test(lines[j])) j++
        indices.push([i, j])
        i = j
      }
    }
    if (indices.length === 0) throw new Error('Cannot find generated ' + name + ' declaration')
    const replacement = extract(name)
    for (let k = indices.length - 1; k >= 0; k--) {
      const [i, j] = indices[k]
      lines.splice(i, j - i + 1, ...(k === 0 ? replacement.split('\n') : []))
    }
    s = lines.join('\n')
  }

  const firstFunction = publicTypes.indexOf('/** Creates a template.')
  const types = publicTypes.slice(0, firstFunction).trimEnd()
  const augment = publicTypes.slice(publicTypes.indexOf("declare module './index'"))
  const body = augment
    .replace(/^declare module '\.\/index' \{\n/, '')
    .replace(/\n\}\s*$/, '\n')
  const interfaces = body
    .replace(/^  interface (Environment|Template) \{/gm, 'export interface $1 {')
    .split('\n')
    .map((line) => line.startsWith('  ') ? line.slice(2) : line)
    .join('\n')

  // Nunjucks `new Environment(loaders?, opts?)`.
  s = s.replace(
    'export declare class Environment {\n  constructor()',
    'export declare class Environment {\n  constructor(loaders?: import("./api").EnvironmentLoaders, opts?: import("./api").EnvironmentOptions | null)',
  )

  return s.trimEnd() + '\n\n' + start + '\n' + types + '\n\n' + interfaces.trimEnd() + '\n' + end + '\n'
})
