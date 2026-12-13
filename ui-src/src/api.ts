// Types mirror the Rust structs in src/config.rs, src/db.rs and src/daemon.rs.

export interface Folder {
  enabled: boolean
  input: string
  output: string
  original: 'backup' | 'delete'
  backup: string | null
  name: string | null
  arrival: 'mtime' | 'created' | 'filename'
}

export interface DateLabels {
  document: string[]
  other: string[]
}

export type ModelSet = 'fast' | 'standard' | 'best'

export interface Config {
  languages: string
  models: ModelSet
  rotate_pages: boolean
  threads: number
  settle_seconds: number
  rescan_seconds: number
  debug_logging: boolean
  date_labels: Record<string, DateLabels>
  failed_folder: string
  folders: Folder[]
}

export interface PageReport {
  page: number
  skipped: string | null
  confidence: number | null
  chars: number | null
  rotated_to: number | null
  languages?: Record<string, number>
}

export interface Job {
  id: number
  input: string
  output: string | null
  status: 'running' | 'done' | 'failed' | 'interrupted'
  started_at: number
  finished_at: number | null
  details: {
    size?: number
    pages_total?: number
    pages_done?: number
    error?: string
    report?: { pages: PageReport[]; seconds: number; previous_ocr?: { settings: string; action: string } | null }
    original_moved_to?: string
    retried?: boolean
    document_date?: { date: string; reason: string } | null
    arrival?: string | null
    stopped?: boolean | null
    warning?: string | null
  }
  has_log: boolean
}

export interface Status {
  running: boolean
  state: {
    version: string
    engine_error: string | null
    folders: { input: string; enabled: boolean; error: string | null }[]
    pending: { path: string; settled: boolean }[]
    models_in_use: ModelSet
    models_download: { models: ModelSet; language: string; index: number; total: number } | null
    models_error: string | null
  } | null
  jobs: Job[]
  counts: Record<string, number>
}

const API = 'api.cgi'

// DSM rejects authenticated requests without the session's CSRF token. The
// UI runs in an iframe inside DSM's desktop, which holds the token.
function synoToken(): string | undefined {
  try {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    return (window.parent as any).SYNO?.SDS?.Session?.SynoToken
  } catch {
    return undefined
  }
}

async function call<T>(method: 'GET' | 'POST', action: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {}
  const token = synoToken()
  if (token) headers['X-SYNO-TOKEN'] = token
  // The API requires JSON for every POST (a guard against cross-site forms).
  if (method === 'POST') headers['Content-Type'] = 'application/json'
  const res = await fetch(`${API}?action=${action}`, {
    method,
    headers,
    body: method === 'POST' ? JSON.stringify(body ?? {}) : undefined,
    credentials: 'same-origin',
  })
  const text = await res.text()
  let data: unknown
  try {
    data = JSON.parse(text)
  } catch {
    throw new Error(`Unexpected response (HTTP ${res.status}): ${text.slice(0, 200)}`)
  }
  if (!res.ok) {
    const err = (data as { error?: string }).error
    throw new Error(err ?? `HTTP ${res.status}`)
  }
  return data as T
}

export const getStatus = () => call<Status>('GET', 'status')
export const getConfig = () =>
  call<{ config: Config; languages: string[]; configured: boolean; cpus: number }>('GET', 'config')
export const saveConfig = (config: Config) => call<{ config: Config }>('POST', 'config', config)
export const getOlderJobs = (before: number) => call<{ jobs: Job[] }>('GET', `jobs&before=${before}`)
export const clearHistory = () => call<{ deleted: number }>('POST', 'clear')
export const getJobLog = (id: number) => call<{ log: string | null }>('GET', `joblog&id=${id}`)
export const getPackageLog = (full: boolean) =>
  call<{ log: string; truncated: boolean }>('GET', full ? 'log&full=1' : 'log')
/** Creates one folder inside an existing one (the setup wizard's input folder). */
export const makeFolder = (path: string) => call<{ path: string }>('POST', 'mkdir', { path })
export const getStats = () => call<{ report: string; offer: boolean }>('GET', 'stats')
/** The report was taken to GitHub: start the counters over. */
export const statsShared = () => call<object>('POST', 'stats-shared')
/** Declined for now: Status offers again in a year. */
export const statsLater = () => call<object>('POST', 'stats-later')
export const retryJob = (id: number) => call<{ path: string }>('POST', `retry&id=${id}`)

// Saves text as a file. Works from DSM's iframe, unlike a plain link to the
// API, which would lack the CSRF header.
export function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }))
  const a = document.createElement('a')
  a.href = url
  a.download = name
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}
