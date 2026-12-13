import { ref, watch } from 'vue'
import { getConfig, saveConfig, type Config } from './api'

// Shared by the Folders and Settings tabs, which edit parts of the same
// config. Module-level state keeps unsaved edits when switching tabs.
const config = ref<Config | null>(null)
const installed = ref<string[]>([])
/** Whether a config was ever saved; if not, the setup wizard is offered. */
const configured = ref(true)
/** CPU threads, for suggesting how many pages to process in parallel. */
const cpus = ref(1)
const error = ref<string | null>(null)
const saved = ref(false)
const saving = ref(false)
/** Increases on every (re)load, so views can drop state tied to the old data. */
const loaded = ref(0)

// "Saved." describes the config as saved; editing makes it stale.
watch(
  config,
  () => {
    if (!saving.value) saved.value = false
  },
  { deep: true, flush: 'sync' },
)
let loading: Promise<void> | null = null

async function load() {
  loaded.value++
  try {
    const r = await getConfig()
    config.value = r.config
    installed.value = r.languages
    configured.value = r.configured
    cpus.value = r.cpus
  } catch (e) {
    error.value = (e as Error).message
  }
}

async function save() {
  if (!config.value) return
  saving.value = true
  saved.value = false
  error.value = null
  try {
    // An empty backup field means "none" (only valid with Delete).
    const body: Config = {
      ...config.value,
      folders: config.value.folders.map((f) => ({ ...f, backup: f.backup?.trim() ? f.backup.trim() : null })),
    }
    config.value = (await saveConfig(body)).config
    saved.value = true
    configured.value = true
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    saving.value = false
  }
}

/** Discards unsaved changes by reloading the saved config. */
async function reset() {
  saved.value = false
  error.value = null
  await load()
}

export function useConfig() {
  loading ??= load()
  return { config, installed, configured, cpus, error, saved, saving, save, reset, loaded }
}
