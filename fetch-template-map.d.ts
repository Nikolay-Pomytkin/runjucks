/// <reference lib="dom" />

export interface FetchTemplateMapEntry {
  name: string
  url: string | URL
}

export interface FetchTemplateMapOptions {
  /** Base URL used to resolve relative template URLs according to standard URL rules. */
  baseUrl?: string | URL
  /** Custom fetch implementation. Defaults to global fetch. */
  fetch?: typeof fetch
  /** Options forwarded to each fetch, such as headers, credentials, or an abort signal. */
  fetchOptions?: RequestInit
  /** Maximum number of simultaneous requests. Defaults to 1. */
  concurrency?: number
  /** Skip templates returning HTTP 404 or 410. Other HTTP errors still reject. */
  ignoreMissing?: boolean
}

/** Fetch remote template sources; pass the result to Environment#setTemplateMap. */
export declare function fetchTemplateMap(
  entries: Iterable<FetchTemplateMapEntry>,
  options?: FetchTemplateMapOptions | null,
): Promise<Record<string, string>>
