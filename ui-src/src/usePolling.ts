import { onMounted, onUnmounted } from 'vue'

/**
 * Calls `fn` now and then every `ms` after it finishes, while the component
 * is mounted. Unlike setInterval, requests never overlap, so a slow
 * response can't arrive after (and overwrite) a newer one.
 */
export function usePolling(fn: () => Promise<void>, ms: number) {
  let timer: ReturnType<typeof setTimeout> | undefined
  let active = true
  async function tick() {
    await fn()
    if (active) timer = setTimeout(tick, ms)
  }
  onMounted(tick)
  onUnmounted(() => {
    active = false
    clearTimeout(timer)
  })
}
