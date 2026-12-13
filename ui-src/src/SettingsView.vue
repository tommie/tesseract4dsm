<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { usePolling } from './usePolling'
import { getStatus, type ModelSet, type Status } from './api'
import DurationInput from './DurationInput.vue'
import SaveBar from './SaveBar.vue'
import { useConfig } from './useConfig'
import { languageNames } from './languages'
import LabelList from './LabelList.vue'
import LanguagePicker from './LanguagePicker.vue'
import ShareStats from './ShareStats.vue'

const { config, installed, error, save } = useConfig()

const showStats = ref(false)

// Hints from comparing the sets on DS1513+ scans (Swedish, German and
// English invoices and receipts): none was clearly more accurate overall.
const modelSets: { id: ModelSet; name: string; hint: string }[] = [
  { id: 'fast', name: 'Fast', hint: 'Quickest. Kept accented letters such as ä, é and å most reliably in tests.' },
  {
    id: 'standard',
    name: 'Standard',
    hint: 'About 1.5 times slower than Fast. Read some text Fast missed, but dropped accents more often.',
  },
  {
    id: 'best',
    name: 'Best',
    hint: 'About 2.7 times slower than Fast. Read some codes and text Fast missed; occasionally dropped accents.',
  },
]
const modelName = (id: ModelSet) => modelSets.find((m) => m.id === id)?.name ?? id

// Download progress comes from the daemon's state.
const state = ref<Status['state']>(null)
async function refreshState() {
  try {
    state.value = (await getStatus()).state
  } catch {
    // Shown on the Status tab; the setting itself still works.
  }
}
usePolling(refreshState, 3000)

const languages = computed(() => (config.value?.languages ? config.value.languages.split('+') : []))

// Date labels are shown for the languages in use; others don't apply.
const labelLanguages = computed(() =>
  [...languages.value].sort((a, b) => (languageNames[a] ?? a).localeCompare(languageNames[b] ?? b)),
)

// Languages without labels yet get empty lists to edit; created here rather
// than while rendering.
watch(
  labelLanguages,
  (langs) => {
    const labels = config.value?.date_labels
    if (!labels) return
    for (const l of langs) labels[l] ??= { document: [], other: [] }
  },
  { immediate: true },
)

function labelsFor(lang: string) {
  return config.value!.date_labels[lang]!
}
</script>

<template>
  <p v-if="!config && !error" class="muted">Loading…</p>
  <form v-if="config" id="config-form" @submit.prevent="save">
    <h2>Languages</h2>
    <p class="muted">Each extra language makes OCR slower. Select only the ones your documents use.</p>
    <LanguagePicker v-model="config.languages" :installed="installed" />

    <h2>Document dates</h2>
    <p class="muted">
      The date in a document is the one after a label such as "Invoice date". Dates after other labels, like due dates,
      are never used. Only the labels of the languages found in a document apply. Separate labels with commas.
    </p>
    <table class="date-labels">
      <thead>
        <tr>
          <th>Language</th>
          <th>Labels of the document date</th>
          <th>Labels of other dates</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="l in labelLanguages" :key="l">
          <td>{{ languageNames[l] ?? l }}</td>
          <td>
            <LabelList v-model="labelsFor(l).document" :label="`${languageNames[l] ?? l} document date labels`" />
          </td>
          <td><LabelList v-model="labelsFor(l).other" :label="`${languageNames[l] ?? l} other date labels`" /></td>
        </tr>
      </tbody>
    </table>

    <h2>OCR models</h2>
    <div class="models">
      <label v-for="m in modelSets" :key="m.id" class="check model">
        <input v-model="config.models" type="radio" name="models" :value="m.id" />
        <span class="model-text">
          <strong>{{ m.name }}</strong>
          <span class="hint">{{ m.hint }}</span>
        </span>
      </label>
    </div>
    <p v-if="state?.models_download" class="muted">
      Downloading {{ modelName(state.models_download.models) }} models:
      {{ languageNames[state.models_download.language] ?? state.models_download.language }} ({{
        state.models_download.index
      }}
      of {{ state.models_download.total }}). Files are OCR'd with {{ modelName(state.models_in_use) }} models meanwhile.
    </p>
    <p v-else-if="state?.models_error" class="error">
      Downloading models failed: {{ state.models_error }}. Files are OCR'd with
      {{ modelName(state.models_in_use) }} models. Save the settings to try again.
    </p>
    <p v-else-if="state && state.models_in_use !== config.models" class="muted">
      In use: {{ modelName(state.models_in_use) }} models; save to download {{ modelName(config.models) }}.
    </p>

    <h2>Processing</h2>
    <div class="checks">
      <label class="check"><input v-model="config.rotate_pages" type="checkbox" /> Adjust page orientation</label>
      <label class="check">
        <input v-model="config.debug_logging" type="checkbox" /> Detailed logging (each page's handling and timing)
      </label>
    </div>
    <div class="fields">
      <label for="threads">Pages processed in parallel</label>
      <input id="threads" v-model.number="config.threads" type="number" min="1" max="16" />
      <label for="settle">Wait until unchanged for</label>
      <DurationInput id="settle" v-model="config.settle_seconds" label="Wait until unchanged for" />
      <label for="rescan">Rescan folders every</label>
      <DurationInput id="rescan" v-model="config.rescan_seconds" label="Rescan folders every" />
      <label for="failed">Folder for failed files</label>
      <input id="failed" v-model.trim="config.failed_folder" type="text" class="failed-folder" />
      <span></span>
      <p class="hint">
        A folder by this name inside each input folder. Renaming it leaves files in the old folder where they are.
      </p>
    </div>

    <!-- The licenses are served next to this page; Apache-2.0 asks that
         recipients get a copy, and the bundled software's notices. -->
    <h2>About</h2>
    <p class="about">
      Tesseract OCR for DSM{{ state ? ` ${state.version}` : '' }}, under the
      <a href="LICENSE.txt" target="_blank" rel="noopener">Apache License 2.0</a>.
      <a href="licenses.txt" target="_blank" rel="noopener">Third-party licenses</a> ·
      <a href="https://github.com/tommie/tesseract4dsm" target="_blank" rel="noopener">Source code</a> ·
      <a href="https://github.com/tommie/tesseract4dsm/issues" target="_blank" rel="noopener">Report a problem</a>
    </p>
    <p v-if="!showStats"><button type="button" @click="showStats = true">Share statistics</button></p>
    <ShareStats v-else />

    <SaveBar />
  </form>
  <p v-else-if="error" class="error">{{ error }}</p>
</template>

<style scoped>
.about a {
  color: var(--accent);
}

/* The language beside its row's text boxes, not at the top of the row. */
.date-labels td {
  vertical-align: middle;
}

.date-labels td:first-child {
  white-space: nowrap;
}

.models {
  display: grid;
  gap: 8px;
}

/* Name over hint; the hints start at the same place, under the names, and
   the radio sits beside the name line. */
.model {
  align-items: flex-start;
}

.model-text {
  display: grid;
  line-height: 20px;
}

.model-text .hint {
  color: var(--muted);
  font-size: 12px;
  line-height: 16px;
}

.fields .failed-folder {
  width: 200px;
}

.fields .hint {
  margin: -4px 0 0;
  color: var(--muted);
  font-size: 12px;
}

.fields input[type='number'] {
  width: 70px;
}
</style>
