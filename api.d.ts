/* eslint-disable */
export * from './index'
import { Environment, ConfigureOptions } from './index'

export interface NunjucksConfigureOptions extends ConfigureOptions {
  /** Express app to register this environment on (Nunjucks `opts.express`); calls `env.express(app)`. */
  express?: unknown
  /** Accepted for Nunjucks compatibility. Filesystem templates are re-read on every render. */
  noCache?: boolean
  /** Accepted for Nunjucks compatibility (no filesystem watcher is installed). */
  watch?: boolean
}

/**
 * Nunjucks-style `configure(templatesPath?, opts?)`. `templatesPath` may be a directory or an
 * array of directories searched in order. A plain object first argument is treated as `opts`.
 */
export declare function configure(
  templatesPath?: string | string[] | NunjucksConfigureOptions | null,
  opts?: NunjucksConfigureOptions | null,
): Environment

declare module './index' {
  interface Environment {
    /** Nunjucks `Environment.express(app)`: render Express views with this environment. */
    express(app: unknown): Environment
  }
}
