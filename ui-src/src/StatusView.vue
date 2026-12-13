<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { usePolling } from './usePolling'
import { clearHistory, getOlderJobs, getStats, getStatus, type Job, type Status } from './api'
import ShareStats from './ShareStats.vue'
import JobDetail from './JobDetail.vue'
import StatusIcon from './StatusIcon.vue'

const status = ref<Status | null>(null)
const loadError = ref<string | null>(null)
const expanded = ref<number | null>(null)
const showAllWaiting = ref(false)

// Matches the API's page size (JOBS_PAGE in src/cgi.rs).
const JOBS_PAGE = 50

// The waiting list can be long after pointing a folder at a backlog.
const WAITING_SHOWN = 10

const current = computed(() => status.value?.jobs.find((j) => j.status === 'running') ?? null)
// The newest page comes with each poll; older pages are loaded on demand
// and kept, without duplicates where the pages meet.
const older = ref<Job[]>([])
const moreLoading = ref(false)
const noMore = ref(false)
const finished = computed(() => {
  const page = status.value?.jobs.filter((j) => j.status !== 'running') ?? []
  const oldest = page.length ? page[page.length - 1]!.id : Infinity
  return [...page, ...older.value.filter((j) => j.id < oldest)]
})

async function showMore() {
  const last = finished.value[finished.value.length - 1]
  if (!last) return
  moreLoading.value = true
  try {
    const { jobs } = await getOlderJobs(last.id)
    older.value = [...older.value, ...jobs]
    noMore.value = jobs.length < JOBS_PAGE
  } catch (e) {
    loadError.value = (e as Error).message
  } finally {
    moreLoading.value = false
  }
}

const confirmingClear = ref(false)
async function clear() {
  confirmingClear.value = false
  try {
    await clearHistory()
    older.value = []
    noMore.value = false
    await refresh()
  } catch (e) {
    loadError.value = (e as Error).message
  }
}
const waiting = computed(() => {
  const all = status.value?.state?.pending ?? []
  return showAllWaiting.value ? all : all.slice(0, WAITING_SHOWN)
})

function progress(j: Job) {
  const { pages_done: done, pages_total: total } = j.details
  return total ? (done ?? 0) / total : 0
}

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
usePolling(refresh, 3000)

// Once a year, until shared or declined, Status offers to share statistics.
const offerStats = ref(false)
onMounted(async () => {
  try {
    offerStats.value = (await getStats()).offer
  } catch {
    // Not worth an error on Status; Settings › About shows it.
  }
})

// Why nothing will be processed, when that's by choice rather than a fault.
const idleReason = computed(() => {
  const st = status.value
  if (!st?.running || !st.state) return null
  if (!st.state.folders.length) return 'No folders are set up yet. Add one under Folders.'
  if (!st.state.folders.some((f) => f.enabled !== false)) return 'All folders are disabled. Enable one under Folders.'
  return null
})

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
    <div v-if="idleReason" class="notice" role="status">
      <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
        <circle cx="12" cy="12" r="10" />
        <path d="M12 16v-5M12 8h.01" />
      </svg>
      <span>{{ idleReason }}</span>
    </div>
    <div v-if="offerStats" class="notice">
      <ShareStats offer @done="offerStats = false" />
    </div>

    <template v-if="current">
      <h2>Processing</h2>
      <div class="current">
        <StatusIcon status="running" />
        <span class="name" :title="current.input">{{ baseName(current.input) }}</span>
        <span v-if="current.details.pages_total !== undefined" class="muted">
          page {{ current.details.pages_done ?? 0 }} of {{ current.details.pages_total }}
        </span>
        <span v-else class="muted">reading</span>
        <span class="muted">since {{ new Date(current.started_at * 1000).toLocaleTimeString() }}</span>
      </div>
      <div
        class="bar"
        role="progressbar"
        :aria-valuenow="Math.round(progress(current) * 100)"
        aria-valuemin="0"
        aria-valuemax="100"
      >
        <div :style="{ width: `${progress(current) * 100}%` }"></div>
      </div>
    </template>

    <template v-if="status.state?.pending.length">
      <h2>Waiting ({{ status.state.pending.length }})</h2>
      <table>
        <tbody>
          <tr v-for="p in waiting" :key="p.path">
            <td :title="p.path">{{ baseName(p.path) }}</td>
            <td class="muted">{{ p.settled ? 'Queued' : 'Still being written' }}</td>
          </tr>
        </tbody>
      </table>
      <button
        v-if="status.state.pending.length > WAITING_SHOWN"
        type="button"
        class="more"
        @click="showAllWaiting = !showAllWaiting"
      >
        {{ showAllWaiting ? 'Show fewer' : `Show all ${status.state.pending.length}` }}
      </button>
    </template>

    <h2>Recent files</h2>
    <div v-if="finished.length" class="history-actions">
      <template v-if="confirmingClear">
        <span>Remove all finished files from this list, with their logs?</span>
        <button type="button" class="danger" @click="clear">Clear</button>
        <button type="button" @click="confirmingClear = false">Cancel</button>
      </template>
      <button v-else type="button" @click="confirmingClear = true">Clear history</button>
    </div>
    <p v-if="!finished.length" class="muted">No files processed yet.</p>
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
        <template v-for="j in finished" :key="j.id">
          <tr class="job" @click="expanded = expanded === j.id ? null : j.id">
            <td :title="j.input">{{ baseName(j.input) }}</td>
            <td>
              <span class="result"
                ><StatusIcon :status="j.status === 'done' && j.details.warning ? 'interrupted' : j.status" />{{
                  j.status === 'interrupted' && j.details.stopped ? 'Stopped' : statusLabel[j.status]
                }}</span
              >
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
    <button
      v-if="finished.length >= JOBS_PAGE && !noMore"
      type="button"
      class="more"
      :disabled="moreLoading"
      @click="showMore"
    >
      Show older files
    </button>
  </template>
</template>

<style scoped>
.result {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.current {
  display: flex;
  gap: 10px;
  align-items: center;
}

.current .name {
  font-weight: bold;
}

.bar {
  height: 4px;
  margin-top: 8px;
  background: var(--line);
  border-radius: 2px;
  overflow: hidden;
}

.bar > div {
  height: 100%;
  background: var(--accent);
  transition: width 0.3s;
}

.history-actions {
  display: flex;
  gap: 8px;
  align-items: center;
  margin-bottom: 8px;
}

.danger {
  background: var(--error);
  color: #fff;
}

.more {
  margin-top: 8px;
}

/* Information, not a fault: like .alert, in the accent color. */
.notice {
  display: flex;
  gap: 8px;
  align-items: flex-start;
  margin: 16px 0;
  padding: 10px 12px;
  border: 1px solid rgba(5, 127, 235, 0.25);
  border-left: 3px solid var(--accent);
  border-radius: 3px;
  background: rgba(5, 127, 235, 0.06);
}

.notice svg {
  flex: none;
  margin-top: 1px;
  fill: none;
  stroke: var(--accent);
  stroke-width: 2;
  stroke-linecap: round;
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
