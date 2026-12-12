<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { getStatus, type Job, type Status } from './api'
import JobDetail from './JobDetail.vue'
import StatusIcon from './StatusIcon.vue'

const status = ref<Status | null>(null)
const loadError = ref<string | null>(null)
const expanded = ref<number | null>(null)

async function refresh() {
  try {
    status.value = await getStatus()
    loadError.value = null
  } catch (e) {
    loadError.value = (e as Error).message
  }
}

// Polling is enough here: the page is only open while someone looks at it,
// and a job's progress changes every ~10-40 s (one page).
let timer: ReturnType<typeof setInterval> | undefined
onMounted(() => {
  refresh()
  timer = setInterval(refresh, 3000)
})
onUnmounted(() => clearInterval(timer))

const problems = computed(() => {
  const s = status.value
  if (!s) return []
  const out: string[] = []
  if (!s.running)
    out.push(
      'The OCR service is not running. It restarts by itself within a minute; if it doesn’t, see the Log tab or restart the package in Package Center.',
    )
  if (s.state?.engine_error) out.push(`OCR is unavailable: ${s.state.engine_error}`)
  for (const f of s.state?.folders ?? []) {
    if (f.error) out.push(`Cannot watch ${f.input}: ${f.error}`)
  }
  return out
})

function baseName(p: string | null | undefined) {
  return p ? p.slice(p.lastIndexOf('/') + 1) : ''
}

function when(ts: number) {
  return new Date(ts * 1000).toLocaleString()
}

function duration(j: Job) {
  if (!j.finished_at) return ''
  const s = j.finished_at - j.started_at
  return s < 60 ? `${s} s` : `${Math.floor(s / 60)} min ${s % 60} s`
}

function pages(j: Job) {
  const r = j.details.report
  if (j.status === 'running') {
    const { pages_done: done, pages_total: total } = j.details
    return total === undefined ? '' : `${done ?? 0} of ${total}`
  }
  if (!r) return ''
  const ocr = r.pages.filter((p) => p.skipped === null).length
  return ocr === r.pages.length ? `${ocr}` : `${ocr} of ${r.pages.length}`
}

const statusLabel: Record<Job['status'], string> = {
  running: 'Processing',
  done: 'Done',
  failed: 'Failed',
  interrupted: 'Interrupted',
}
</script>

<template>
  <p v-if="loadError" class="error">{{ loadError }}</p>
  <template v-if="status">
    <div v-for="p in problems" :key="p" class="alert" role="alert">
      <StatusIcon status="failed" />
      <span>{{ p }}</span>
    </div>
    <p v-if="status.running && status.state && !status.state.folders.length" class="muted">
      No folders are set up yet. Add one under Folders.
    </p>

    <template v-if="status.state?.pending.length">
      <h2>Waiting</h2>
      <table>
        <tbody>
          <tr v-for="p in status.state.pending" :key="p.path">
            <td :title="p.path">{{ baseName(p.path) }}</td>
            <td class="muted">{{ p.settled ? 'Queued' : 'Still being written' }}</td>
          </tr>
        </tbody>
      </table>
    </template>

    <h2>Recent files</h2>
    <p v-if="!status.jobs.length" class="muted">No files processed yet.</p>
    <table v-else>
      <thead>
        <tr>
          <th>File</th>
          <th>Result</th>
          <th>Pages OCR'd</th>
          <th>Started</th>
          <th>Took</th>
        </tr>
      </thead>
      <tbody>
        <template v-for="j in status.jobs" :key="j.id">
          <tr class="job" @click="expanded = expanded === j.id ? null : j.id">
            <td :title="j.input">{{ baseName(j.input) }}</td>
            <td>
              <span class="result"><StatusIcon :status="j.status" />{{ statusLabel[j.status] }}</span>
            </td>
            <td>{{ pages(j) }}</td>
            <td>{{ when(j.started_at) }}</td>
            <td>{{ duration(j) }}</td>
          </tr>
          <tr v-if="expanded === j.id" class="detail">
            <td colspan="5">
              <JobDetail :job="j" @retried="refresh" />
            </td>
          </tr>
        </template>
      </tbody>
    </table>
  </template>
</template>

<style scoped>
.result {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.alert {
  display: flex;
  gap: 8px;
  align-items: flex-start;
  margin: 16px 0;
  padding: 10px 12px;
  border: 1px solid #f1c4c2;
  border-left: 3px solid var(--error);
  border-radius: 3px;
  background: #fdf3f2;
}

.alert :deep(svg) {
  margin-top: 1px;
}

tr.job {
  cursor: pointer;
}

tr.job:hover {
  background: #f5f7f9;
}

tr.detail > td {
  background: #fafbfc;
}
</style>
