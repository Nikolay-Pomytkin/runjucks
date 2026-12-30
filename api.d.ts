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

/**
 * Nunjucks-compatible safe string: output is not autoescaped. Instances of
 * `nunjucks.runtime.SafeString` are recognized the same way in render contexts and
 * filter/global return values.
 */
export declare class SafeString {
  constructor(val: string)
  val: string
  length: number
  valueOf(): string
  toString(): string
}

/** Nunjucks `runtime` subset. */
export declare const runtime: {
  SafeString: typeof SafeString
  /** Wraps strings in a `SafeString`; returns non-strings (except functions) unchanged; wraps function results. */
  markSafe<T>(val: T): T extends string ? SafeString : T
  copySafeness(dest: unknown, target: { toString(): string }): string | SafeString
}

