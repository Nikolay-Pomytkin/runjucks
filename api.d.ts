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

    /** Nunjucks `new Environment(loaders?, opts?)`. */
    loaders: EnvironmentLoader[]
    opts: {
      dev: boolean
      autoescape: boolean | string | number | null
      throwOnUndefined: boolean
      trimBlocks: boolean
      lstripBlocks: boolean
      tags?: unknown
    }
    addFilter(name: string, func: unknown, async?: boolean): this
    getFilter(name: string): (...args: any[]) => any
    addGlobal(name: string, value: unknown): this
    getGlobal(name: string): any
    addTest(name: string, func: unknown): this
    getTest(name: string): (...args: any[]) => boolean
    /** Nunjucks-style addExtension(name, extension) with an extension object (tags, parse). */
    addExtension(name: string, extension: unknown): this
    /**
     * Runjucks declarative extension form: tags, optional blocks map (opening tag -> end tag),
     * and process(context, args, body). Returns this environment.
     */
    addExtension(
      extensionName: string,
      tags: Array<string>,
      blocks: Record<string, string> | undefined | null,
      process: unknown,
      options?: unknown | undefined | null,
    ): this
    /**
     * Nunjucks object-style extensions return the registered extension object, or undefined
     * when missing. Declarative registrations return an introspection descriptor, or null.
     */
    getExtension(name: string): any
    /** Returns undefined for Nunjucks object-style extensions; otherwise true if it existed. */
    removeExtension(name: string): boolean | undefined
    on(event: string, listener: (...args: any[]) => void): this
    emit(event: string, ...args: any[]): boolean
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


/** Source descriptor returned by Nunjucks-style loaders. */
export interface LoaderSource {
  src: string
  path?: string
  noCache?: boolean
}

/** Nunjucks `Loader` base class: relative resolution helpers and `update` / `load` events. */
export declare class Loader {
  resolve(from: string, to: string): string
  isRelative(filename: string): boolean
  on(event: string, listener: (...args: any[]) => void): this
  emit(event: string, ...args: any[]): boolean
  cache?: Record<string, unknown>
}

export interface FileSystemLoaderOptions {
  noCache?: boolean
  watch?: boolean
}

/** Nunjucks `FileSystemLoader`. */
export declare class FileSystemLoader extends Loader {
  constructor(searchPaths?: string | string[] | null, opts?: FileSystemLoaderOptions | boolean | null)
  searchPaths: string[]
  noCache: boolean
  getSource(name: string): LoaderSource | null
}

/** Synchronous Nunjucks-style loader. */
export interface CustomLoader {
  async?: boolean
  getSource(name: string): LoaderSource | string | null | undefined
  isRelative?(filename: string): boolean
  resolve?(from: string, to: string): string
  on?(event: string, listener: (...args: any[]) => void): unknown
  cache?: Record<string, unknown>
}

/** Asynchronous Nunjucks-style loader (`async: true`, callback-style `getSource`). */
export interface AsyncCustomLoader {
  async: true
  getSource(name: string, callback: (err: Error | null, res?: LoaderSource | null) => void): void
  isRelative?(filename: string): boolean
  resolve?(from: string, to: string): string
  on?(event: string, listener: (...args: any[]) => void): unknown
  cache?: Record<string, unknown>
}

export type EnvironmentLoader = Loader | CustomLoader | AsyncCustomLoader
export type EnvironmentLoaders = EnvironmentLoader | EnvironmentLoader[] | null | undefined

export interface EnvironmentOptions extends NunjucksConfigureOptions {
  dev?: boolean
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

// Callback overloads come before the context?: any overload so callback parameters get
// contextual types (any would otherwise match a callback first).
export declare function render(name: string | Template, callback: RenderCallback): null
export declare function render(name: string | Template, context: any, callback: RenderCallback): null
export declare function render(name: string | Template, context?: any): string

export declare function renderString(template: string, callback: RenderCallback): null
export declare function renderString(template: string, context: any, callback: RenderCallback): null
export declare function renderString(
  template: string,
  context: any,
  options: RenderStringOptions | null | undefined,
  callback: RenderCallback,
): null
export declare function renderString(
  template: string,
  context?: any,
  options?: RenderStringOptions | null,
): string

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
    render(name: string | Template, callback: RenderCallback): null
    render(name: string | Template, context: any, callback: RenderCallback): null
    render(name: string | Template, context?: any): string

    renderTemplate(name: string, context?: any): string

    renderString(template: string, callback: RenderCallback): null
    renderString(template: string, context: any, callback: RenderCallback): null
    renderString(
      template: string,
      context: any,
      options: RenderStringOptions | null | undefined,
      callback: RenderCallback,
    ): null
    renderString(template: string, context?: any, options?: RenderStringOptions | null): string
  }

  interface Template {
    render(callback: RenderCallback): null
    render(context: any, callback: RenderCallback): null
    render(context: any, parentFrame: null | undefined, callback: RenderCallback): null
    render(context?: any): string
    render(context: any, parentFrame: null | undefined): string
  }
}
