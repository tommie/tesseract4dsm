<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { getStats, statsLater, statsShared } from './api'

// Shows the statistics report and opens GitHub's issue form with it filled
// in, for the user to post themselves. Nothing is sent from the
// DiskStation. Status shows this once a year (`offer`), Settings on demand.
const props = defineProps<{ offer?: boolean }>()
const emit = defineEmits<{ done: [] }>()

const report = ref<string | null>(null)
const error = ref<string | null>(null)

async function load() {
  try {
    report.value = (await getStats()).report
  } catch (e) {
    error.value = (e as Error).message
  }
}
onMounted(load)

// The issue form (.github/ISSUE_TEMPLATE/statistics.yml) is filled in
// through its field ids.
function issueUrl(text: string): string {
  const model = /^Model: (.*)$/m.exec(text)?.[1] ?? 'unknown model'
  const q = new URLSearchParams({ template: 'statistics.yml', title: `Statistics: ${model}`, report: text })
  return `https://github.com/tommie/tesseract4dsm/issues/new?${q}`
}

async function share() {
  if (!report.value) return
  // Opened before any await, so it counts as a click and isn't blocked.
  window.open(issueUrl(report.value), '_blank', 'noopener')
  try {
    await statsShared()
    emit('done')
    await load()
  } catch (e) {
    error.value = (e as Error).message
  }
}

async function later() {
  try {
    await statsLater()
    emit('done')
  } catch (e) {
    error.value = (e as Error).message
  }
}
</script>

<template>
  <div class="share">
    <p>
      <template v-if="props.offer">Would you share how tesseract4dsm runs on your DiskStation? </template>
      These numbers help find out which models it works well on. Sharing opens a GitHub issue with them filled in, for
      you to post with your GitHub account; nothing is sent from your DiskStation. The counts start over when you share.
    </p>
    <pre v-if="report" class="report">{{ report }}</pre>
    <p v-else-if="!error" class="muted">Loading…</p>
    <p v-if="error" class="error">{{ error }}</p>
    <div class="buttons">
      <button type="button" class="primary" :disabled="!report" @click="share">Share on GitHub</button>
      <button v-if="props.offer" type="button" @click="later">Not now</button>
    </div>
  </div>
</template>

<style scoped>
.share p {
  margin: 0 0 8px;
}

.report {
  margin: 0 0 8px;
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-radius: 3px;
  background: rgba(198, 212, 224, 0.15);
  font-family: Consolas, 'DejaVu Sans Mono', monospace;
  font-size: 12px;
  white-space: pre-wrap;
}

.buttons {
  display: flex;
  gap: 6px;
}
</style>
