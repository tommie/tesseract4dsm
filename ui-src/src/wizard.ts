import { ref } from 'vue'

/** Whether the setup wizard is shown instead of the tabs. */
export const wizardOpen = ref(false)

// DSM's UI language codes (SYNO.SDS.Session.lang) for the languages we have
// Tesseract models for. DSM has no Finnish UI.
const fromDsm: Record<string, string> = {
  enu: 'eng',
  ger: 'deu',
  fre: 'fra',
  ita: 'ita',
  spn: 'spa',
  dan: 'dan',
  nor: 'nor',
  sve: 'swe',
  nld: 'nld',
}

// Browser language subtags, for when DSM follows the browser ("def").
const fromBrowser: Record<string, string> = {
  en: 'eng',
  de: 'deu',
  fr: 'fra',
  it: 'ita',
  es: 'spa',
  da: 'dan',
  no: 'nor',
  nb: 'nor',
  nn: 'nor',
  sv: 'swe',
  nl: 'nld',
  fi: 'fin',
}

/**
 * The Tesseract language matching the user's DSM language, if we have a
 * model for it: a starting point, since scans are often in the language
 * people use DSM in.
 */
export function dsmLanguage(): string | null {
  let lang: string | undefined
  try {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    lang = (window.parent as any)?.SYNO?.SDS?.Session?.lang
  } catch {
    // Not inside DSM's desktop.
  }
  const dsm = lang ? fromDsm[lang] : undefined
  if (dsm) return dsm
  const browser = navigator.language.split('-')[0]?.toLowerCase() ?? ''
  return fromBrowser[browser] ?? null
}

/** The folders proposed for a base folder; the user can change them. */
export function proposeFolders(base: string) {
  const b = base.trim().replace(/\/+$/, '')
  return { input: `${b}/Incoming`, output: `${b}/$DOC_YYYY`, backup: `${b}/Originals` }
}
