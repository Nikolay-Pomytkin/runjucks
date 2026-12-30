import type { Environment } from './index.js'

export type RenderCallback = (err: Error | null, html?: string) => void
export type RenderContext = unknown

/** Top-level Runjucks module, using the environment selected by configure(). */
export interface TopLevelRenderer {
  render(name: string, context: any): string
}
export interface TopLevelStringRenderer {
  renderString(src: string, context: any): string
}

export function renderWithCallback(
  env: Environment | TopLevelRenderer,
  name: string,
  cb: RenderCallback,
): void
export function renderWithCallback(
  env: Environment | TopLevelRenderer,
  name: string,
  ctx: RenderContext,
  cb: RenderCallback,
): void

export function renderWithCallbackAsync(
  env: Environment,
  name: string,
  cb: RenderCallback,
): void
export function renderWithCallbackAsync(
  env: Environment,
  name: string,
  ctx: RenderContext,
  cb: RenderCallback,
): void

export function renderStringWithCallback(
  env: Environment | TopLevelStringRenderer,
  src: string,
  cb: RenderCallback,
): void
export function renderStringWithCallback(
  env: Environment | TopLevelStringRenderer,
  src: string,
  ctx: RenderContext,
  cb: RenderCallback,
): void

export function renderStringWithCallbackAsync(
  env: Environment,
  src: string,
  cb: RenderCallback,
): void
export function renderStringWithCallbackAsync(
  env: Environment,
  src: string,
  ctx: RenderContext,
  cb: RenderCallback,
): void
