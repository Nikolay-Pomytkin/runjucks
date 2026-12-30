/* eslint-disable */
export * from './index'
import { Environment, ConfigureOptions, Template } from './index'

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
declare class SafeString {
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


/** Error-first callback used by Nunjucks-compatible rendering methods. */
export type RenderCallback = (err: Error | null, result?: string) => void
/** Error-first callback used by Environment.getTemplate(). */
export type TemplateCallback = (err: Error | null, template?: Template) => void
/** Nunjucks template source descriptor containing template source text. */
export interface TemplateSource {
  type: 'string'
  obj: string
}
export interface RenderStringOptions {
  /** Path used for error diagnostics and relative include, extends, and import tags. */
  path?: string | null
}

/** Creates a template. Without an environment, a fresh environment is used, as in Nunjucks. */
export declare function compile(
  src: string | TemplateSource,
  env?: Environment | undefined | null,
  path?: string | undefined | null,
  eagerCompile?: boolean | undefined | null,
): Template

export declare function render(name: string | Template, context?: any): string
export declare function render(name: string | Template, callback: RenderCallback): null
export declare function render(name: string | Template, context: any, callback: RenderCallback): null

export declare function renderString(template: string, context?: any): string
export declare function renderString(template: string, callback: RenderCallback): null
export declare function renderString(template: string, context: any, callback: RenderCallback): null

declare module './index' {
  interface Environment {
    /** Loads a named template, optionally resolving a relative name against parentName. */
    getTemplate(
      name: string | Template,
      eagerCompile?: boolean | undefined | null,
      parentName?: string | undefined | null,
      ignoreMissing?: boolean | undefined | null,
    ): Template
    getTemplate(name: string | Template, callback: TemplateCallback): undefined
    getTemplate(
      name: string | Template,
      eagerCompile: boolean | undefined | null,
      callback: TemplateCallback,
    ): undefined
    getTemplate(
      name: string | Template,
      eagerCompile: boolean | undefined | null,
      parentName: string | undefined | null,
      ignoreMissing: boolean | undefined | null,
      callback: TemplateCallback,
    ): undefined

    /** Renders a named template with Nunjucks callback overloads. */
    render(name: string | Template, context?: any): string
    render(name: string | Template, callback: RenderCallback): null
    render(name: string | Template, context: any, callback: RenderCallback): null

    renderTemplate(name: string, context?: any): string

    renderString(template: string, context?: any, options?: RenderStringOptions | null): string
    renderString(template: string, callback: RenderCallback): null
    renderString(template: string, context: any, callback: RenderCallback): null
    renderString(
      template: string,
      context: any,
      options: RenderStringOptions | null | undefined,
      callback: RenderCallback,
    ): null
  }

  interface Template {
    render(context?: any): string
    render(callback: RenderCallback): null
    render(context: any, callback: RenderCallback): null
    render(context: any, parentFrame: null | undefined, callback: RenderCallback): null
  }
}
