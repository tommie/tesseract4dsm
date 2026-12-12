<script setup lang="ts">
import { computed, ref } from 'vue'
import { languageNames } from './languages'
import { download, getJobLog, retryJob, type Job } from './api'

const props = defineProps<{ job: Job }>()

// Share of recognized words per language, largest first.
const languageSummary = computed(() => {
  const counts: Record<string, number> = {}
  for (const p of props.job.details.report?.pages ?? []) {
    for (const [l, n] of Object.entries(p.languages ?? {})) counts[l] = (counts[l] ?? 0) + n
  }
  const total = Object.values(counts).reduce((a, b) => a + b, 0)
  if (!total) return ''
  return Object.entries(counts)
    .sort((a, b) => b[1] - a[1])
    .map(([l, n]) => `${languageNames[l] ?? l} ${Math.round((100 * n) / total)} %`)
    .join(', ')
})
const emit = defineEmits<{ retried: [] }>()

const log = ref<string | null>(null)
const logShown = ref(false)
const busy = ref(false)
const error = ref<string | null>(null)
const retriedTo = ref<string | null>(null)

const canRetry = () =>
  (props.job.status === 'failed' || props.job.status === 'interrupted') &&
  !props.job.details.retried &&
  !retriedTo.value

function baseName(p: string) {
  return p.slice(p.lastIndexOf('/') + 1)
}

async function loadLog() {
  if (log.value === null) log.value = (await getJobLog(props.job.id)).log ?? ''
  return log.value
}

async function act(f: () => Promise<void>) {
  busy.value = true
  error.value = null
  try {
    await f()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    busy.value = false
  }
}

const toggleLog = () =>
  act(async () => {
    if (!logShown.value) await loadLog()
    logShown.value = !logShown.value
  })

const downloadLog = () =>
  act(async () => {
    const name = baseName(props.job.input).replace(/\.pdf$/i, '')
    download(`${name}.job-${props.job.id}.log`, await loadLog())
  })

const retry = () =>
  act(async () => {
    retriedTo.value = (await retryJob(props.job.id)).path
    emit('retried')
  })
</script>

<template>
  <dl>
    <dt>Input</dt>
    <dd class="mono">{{ job.input }}</dd>
    <template v-if="job.output">
      <dt>Output</dt>
      <dd class="mono">{{ job.output }}</dd>
    </template>
    <template v-if="job.details.original_moved_to">
      <dt>{{ job.status === 'failed' ? 'Moved to' : 'Original' }}</dt>
      <dd class="mono">{{ job.details.original_moved_to }}</dd>
    </template>
    <template v-if="job.details.arrival">
      <dt>Arrival time</dt>
      <dd>{{ job.details.arrival }}</dd>
    </template>
    <template v-if="job.details.report">
      <dt>Document date</dt>
      <dd>
        <template v-if="job.details.document_date"
          >{{ job.details.document_date.date }} ({{ job.details.document_date.reason }})</template
        >
        <span v-else class="muted">None found; the arrival date is used.</span>
      </dd>
      <template v-if="languageSummary">
        <dt>Languages</dt>
        <dd>{{ languageSummary }}</dd>
      </template>
    </template>
    <template v-if="job.details.report?.previous_ocr">
      <dt>Earlier OCR</dt>
      <dd>{{ job.details.report.previous_ocr.settings }}; {{ job.details.report.previous_ocr.action }}</dd>
    </template>
    <template v-if="job.details.warning">
      <dt>Warning</dt>
      <dd class="warn">{{ job.details.warning }}</dd>
    </template>
    <template v-if="job.details.error">
      <dt>Error</dt>
      <dd class="error">{{ job.details.error }}</dd>
    </template>
  </dl>

  <div class="actions">
    <button v-if="canRetry()" type="button" :disabled="busy" @click="retry">Retry</button>
    <template v-if="job.has_log">
      <button type="button" :disabled="busy" @click="toggleLog">{{ logShown ? 'Hide log' : 'Show log' }}</button>
      <button type="button" :disabled="busy" @click="downloadLog">Download log</button>
    </template>
    <span v-if="retriedTo" class="muted">Moved back to {{ retriedTo }}; it will be processed again.</span>
    <span v-else-if="job.details.retried" class="muted">Retried.</span>
    <span v-if="error" class="error">{{ error }}</span>
  </div>
  <pre v-if="logShown" class="log">{{ log || 'The log is empty.' }}</pre>

  <table v-if="job.details.report" class="pages">
    <thead>
      <tr>
        <th>Page</th>
        <th>Confidence</th>
        <th>Characters</th>
        <th>Note</th>
      </tr>
    </thead>
    <tbody>
      <tr v-for="p in job.details.report.pages" :key="p.page">
        <td>{{ p.page }}</td>
        <td>{{ p.confidence === null ? '' : `${p.confidence} %` }}</td>
        <td>{{ p.chars ?? '' }}</td>
        <td>
          <span v-if="p.skipped" class="muted">Not OCR'd: {{ p.skipped }}</span>
          <span v-else-if="p.rotated_to !== null">Rotated to {{ p.rotated_to }}°</span>
        </td>
      </tr>
    </tbody>
  </table>
</template>

<style scoped>
dl {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 4px 12px;
  margin: 4px 0 8px;
}

dt {
  color: var(--muted);
}

dd {
  margin: 0;
}

.warn {
  color: var(--warn);
}

.actions {
  display: flex;
  gap: 8px;
  align-items: center;
  margin: 8px 0;
}

.log {
  max-height: 300px;
  overflow: auto;
  background: #fff;
  border: 1px solid var(--line);
  padding: 8px;
  font-size: 12px;
  /* One log record per line; scroll sideways for long ones. */
  white-space: pre;
}

table.pages {
  width: auto;
}
</style>
