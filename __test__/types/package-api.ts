
// Type fixture: compiled by typescript-and-package-exports.test.mjs when typescript is available.
// Covers CommonJS-style and ESM-style imports of the main entry and every subpath.
import runjucksDefault, {
  Environment,
  Template,
  Loader,
  FileSystemLoader,
  compile,
  configure,
  render,
  renderString,
  renderStringFromJson,
  renderStringFromJsonBuffer,
  reset,
} from '@zneep/runjucks'
import type {
  ConfigureOptions,
  NunjucksConfigureOptions,
  EnvironmentOptions,
  EnvironmentLoader,
  EnvironmentLoaders,
  LoaderSource,
  FileSystemLoaderOptions,
  CustomLoader,
  AsyncCustomLoader,
  RenderCallback,
  TemplateCallback,
  TemplateSource,
  RenderStringOptions,
  ExtensionDescriptor,
} from '@zneep/runjucks'
import * as runjucksNs from '@zneep/runjucks'
import expressDefault, { expressEngine, attachExpressView } from '@zneep/runjucks/express'
import type { ExpressEngineOptions } from '@zneep/runjucks/express'
import serializeDefault, { serializeContextForRender } from '@zneep/runjucks/serialize-context'
import fetchDefault, { fetchTemplateMap } from '@zneep/runjucks/fetch-template-map'
import jinjaDefault, { installJinjaCompat } from '@zneep/runjucks/install-jinja-compat'
import callbackDefault, {
  renderWithCallback,
  renderWithCallbackAsync,
  renderStringWithCallback,
  renderStringWithCallbackAsync,
} from '@zneep/runjucks/render-with-callback'
import pkg from '@zneep/runjucks/package.json'

declare function expectType<T>(value: T): void

// Constructors and loaders (PR #45 Environment(loaders, opts)).
const fsLoader: FileSystemLoader = new FileSystemLoader(['views', 'shared'], { noCache: true, watch: false })
const fsLoaderBool = new FileSystemLoader('views', true)
const baseLoader: Loader = new Loader()
const source: LoaderSource | null = fsLoader.getSource('a.njk')
const custom: CustomLoader = { getSource: (name: string) => ({ src: name }) }
const asyncLoader: AsyncCustomLoader = { async: true, getSource: (name, cb) => cb(null, { src: name }) }
const loaders: EnvironmentLoaders = [fsLoader, custom, asyncLoader, baseLoader]
const loaderOpts: FileSystemLoaderOptions = { noCache: false }
const oneLoader: EnvironmentLoader = fsLoaderBool
const envOptions: EnvironmentOptions = { dev: true, watch: false, noCache: true, express: {} }
const env: Environment = new Environment(loaders, envOptions)
const envDefault = new Environment()
const envNull = new Environment(null, null)

// Registration methods chain and getters exist.
const chained: Environment = env
  .addFilter('a', (x: unknown) => x)
  .addFilter('b', (x: unknown) => x, true)
  .addGlobal('g', 1)
  .addTest('t', () => true)
  .addExtension('obj', { tags: ['obj'], parse() {} })
  .addExtension('decl', ['decl'], { decl: 'enddecl' }, () => '', { autoescape: false })
  .on('load', () => {})
const emitted: boolean = env.emit('load')
const filter: (...args: any[]) => any = env.getFilter('a')
const globalValue: any = env.getGlobal('g')
const testFn: (...args: any[]) => boolean = env.getTest('t')
const extension: unknown = env.getExtension('obj')
const has: boolean = env.hasExtension('obj')
const removed: boolean | undefined = env.removeExtension('obj')
const descriptor: ExtensionDescriptor | null = null
env.express({})
const optsAutoescape: boolean | string | number | null = env.opts.autoescape
const envLoaders: EnvironmentLoader[] = env.loaders

// configure overloads.
const c1: Environment = configure()
const c2: Environment = configure('views')
const c3: Environment = configure(['a', 'b'], { autoescape: false })
const configureOpts: NunjucksConfigureOptions = { express: {}, watch: true, noCache: true }
const c4: Environment = configure(configureOpts)
const baseOpts: ConfigureOptions = { trimBlocks: true }
const fromDefault: Environment = runjucksDefault.configure()
const fromNs: Environment = runjucksNs.configure()

// Sync render return types.
const s1: string = renderString('{{ a }}', { a: 1 })
const s2: string = renderString('{{ a }}', { a: 1 }, { path: 'p.njk' })
const s3: string = render('page.njk', {})
const s4: string = env.renderString('x')
const s5: string = env.renderString('x', {}, { path: null })
const s6: string = env.render('x', {})
const tpl: Template = compile('x', env, 'x.njk', true)
const src: TemplateSource = { type: 'string', obj: 'x' }
const tpl2: Template = new Template(src, env)
const s7: string = tpl.render({})
const s8: string = tpl.render({}, null)
const rsOptions: RenderStringOptions = { path: 'p' }

// Callback overloads: parameters are contextually typed and the return is null/undefined.
const cb: RenderCallback = (err, result) => {
  const e: Error | null = err
  const r: string | undefined = result
}
const n1: null = renderString('x', (err, res) => {})
const n2: null = renderString('x', {}, (err, res) => {})
const n3: null = renderString('x', undefined, (err, res) => {})
const n4: null = renderString('x', {}, { path: 'p' }, (err, res) => {})
const n5: null = render('x', (err, res) => {})
const n6: null = render('x', {}, (err, res) => {})
const n7: null = env.renderString('x', (err, res) => {})
const n8: null = env.renderString('x', null, (err, res) => {})
const n9: null = env.renderString('x', {}, rsOptions, (err, res) => {})
const n10: null = env.render('x', (err, res) => {})
const n11: null = tpl.render((err, res) => {})
const n12: null = tpl.render({}, (err, res) => {})
const n13: null = tpl.render({}, null, (err, res) => {})
const tcb: TemplateCallback = (err, template) => {
  const t: Template | undefined = template
}
const u1: undefined = env.getTemplate('x', (err, template) => {})
const u2: undefined = env.getTemplate('x', true, (err, template) => {})
const t1: Template = env.getTemplate('x', false, null, true)

// Async and JSON entry points.
const p1: Promise<string> = env.renderStringAsync('x')
const p2: Promise<string> = env.renderTemplateAsync('x')
const p3: Promise<string> = tpl.renderAsync({})
const j1: string = renderStringFromJson('x', '{}')
const j2: string = renderStringFromJsonBuffer('x', new Uint8Array())
reset()

// Subpaths.
const engineOpts: ExpressEngineOptions = { ext: ['njk', 'html'], views: 'views' }
const e1: Environment = expressEngine({ engine() {} }, engineOpts)
const e2: Environment = attachExpressView(env, { set() {} })
expressDefault.expressEngine({ engine() {} })
const serialized: unknown = serializeContextForRender({ a: 1 })
serializeDefault.serializeContextForRender(1)
const fetched: Promise<Record<string, string>> = fetchTemplateMap([{ name: 'a', url: 'https://example.com/a' }])
fetchDefault.fetchTemplateMap([])
const uninstall: () => void = installJinjaCompat()
jinjaDefault.installJinjaCompat()
renderWithCallback(env, 'x', (err, html) => {})
renderWithCallback(runjucksNs, 'x', {}, (err, html) => {})
renderWithCallbackAsync(env, 'x', (err, html) => {})
renderStringWithCallback(env, 'x', (err, html) => {})
renderStringWithCallbackAsync(env, 'x', {}, (err, html) => {})
callbackDefault.renderWithCallback(env, 'x', () => {})
const pkgName: string = pkg.name

export {}

