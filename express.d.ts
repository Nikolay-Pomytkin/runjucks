import type { Environment, ConfigureOptions } from './index.js'

/** Minimal Express application interface; Express is an optional peer integration. */
export interface ExpressApplication {
  get(setting: string): any
  set(setting: string, value: any): any
  engine(ext: string, callback: ExpressEngineCallback): any
}

export type ExpressEngineCallback = (
  filePath: string,
  options: Record<string, any>,
  callback: (err: Error | null, html?: string) => void,
) => void

export interface ExpressEngineOptions {
  /** Fixed template root(s). If omitted, follows the app's current `views` setting. */
  views?: string | readonly string[]
  /** Extension or extensions to register, with or without a leading dot. Defaults to `njk`. */
  ext?: string | readonly string[]
  /** Options applied to the environment created for this engine. */
  configure?: ConfigureOptions
  /** Invalidate the parse cache when view caching is disabled. Defaults to true. */
  invalidateOnViewCacheOff?: boolean
}

/** Register a new Runjucks environment as an Express view engine and return that environment. */
export declare function expressEngine(
  app: Pick<ExpressApplication, 'engine'> & Partial<Pick<ExpressApplication, 'get' | 'set'>>,
  opts?: ExpressEngineOptions | null,
): Environment

/** Install a Nunjucks-style Express view on an existing environment, equivalent to env.express(app). */
export declare function attachExpressView(
  env: Environment,
  app: Pick<ExpressApplication, 'set'> & Partial<Pick<ExpressApplication, 'get'>>,
): Environment

declare const expressModule: { expressEngine: typeof expressEngine; attachExpressView: typeof attachExpressView }
export default expressModule
