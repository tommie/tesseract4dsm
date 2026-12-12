<script setup lang="ts">
import { nextTick, onMounted, ref } from 'vue'
import { download, getPackageLog } from './api'

const log = ref<string | null>(null)
const truncated = ref(false)
const error = ref<string | null>(null)
const busy = ref(false)
const pre = ref<HTMLPreElement | null>(null)

async function refresh() {
  busy.value = true
  error.value = null
  try {
    const r = await getPackageLog(false)
    log.value = r.log
    truncated.value = r.truncated
    // The newest lines are what you're usually after.
    await nextTick()
    pre.value?.scrollTo(0, pre.value.scrollHeight)
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    busy.value = false
  }
}

async function downloadFull() {
  busy.value = true
  error.value = null
  try {
    download('tesseract4dsm.log', (await getPackageLog(true)).log)
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    busy.value = false
  }
}

onMounted(refresh)
</script>

<template>
  <div class="actions">
    <button type="button" :disabled="busy" @click="refresh">Refresh</button>
    <button type="button" :disabled="busy" @click="downloadFull">Download full log</button>
    <span v-if="truncated" class="muted">Showing the most recent part.</span>
    <span v-if="error" class="error">{{ error }}</span>
  </div>
  <pre v-if="log !== null" ref="pre" class="log">{{ log || 'The log is empty.' }}</pre>
</template>

<style scoped>
.actions {
  display: flex;
  gap: 8px;
  align-items: center;
  margin: 16px 0 8px;
}

.log {
  /* Fill the window below the tabs and buttons, without page scrolling. */
  height: calc(100vh - 140px);
  box-sizing: border-box;
  overflow: auto;
  margin: 0;
  padding: 8px;
  border: 1px solid var(--line);
  font-size: 12px;
  /* One log record per line; scroll sideways for long ones. */
  white-space: pre;
}
</style>
