<script setup lang="ts">
import { computed } from 'vue'
import DurationInput from './DurationInput.vue'
import SaveBar from './SaveBar.vue'
import { useConfig } from './useConfig'

const { config, installed, error, save } = useConfig()

// Order matters to Tesseract only marginally, but keep the user's order.
const languages = computed<string[]>({
  get: () => (config.value?.languages ? config.value.languages.split('+') : []),
  set: (v) => {
    if (config.value) config.value.languages = v.join('+')
  },
})

function toggleLanguage(lang: string, on: boolean) {
  languages.value = on ? [...languages.value, lang] : languages.value.filter((l) => l !== lang)
}

// Languages not in use, by name. Used ones keep the order they were added in.
const available = computed(() =>
  installed.value
    .filter((l) => !languages.value.includes(l))
    .sort((a, b) => (languageNames[a] ?? a).localeCompare(languageNames[b] ?? b)),
)

// Language codes are what Tesseract uses; names make the list readable.
const languageNames: Record<string, string> = {
  dan: 'Danish',
  deu: 'German',
  eng: 'English',
  fin: 'Finnish',
  fra: 'French',
  ita: 'Italian',
  nld: 'Dutch',
  nor: 'Norwegian',
  pol: 'Polish',
  por: 'Portuguese',
  spa: 'Spanish',
  swe: 'Swedish',
}
</script>

<template>
  <p v-if="!config && !error" class="muted">Loading…</p>
  <form v-if="config" @submit.prevent="save">
    <h2>Languages</h2>
    <p class="muted">Each extra language makes OCR slower. Select only the ones your documents use.</p>
    <div class="tags">
      <span class="tags-label">Used</span>
      <div class="tag-list">
        <button
          v-for="l in languages"
          :key="l"
          type="button"
          class="tag used"
          :aria-label="`Remove ${languageNames[l] ?? l}`"
          @click="toggleLanguage(l, false)"
        >
          {{ languageNames[l] ?? l }} <span aria-hidden="true">×</span>
        </button>
        <span v-if="!languages.length" class="error">Choose at least one language.</span>
      </div>
      <span class="tags-label">Available</span>
      <div class="tag-list">
        <button
          v-for="l in available"
          :key="l"
          type="button"
          class="tag"
          :aria-label="`Add ${languageNames[l] ?? l}`"
          @click="toggleLanguage(l, true)"
        >
          {{ languageNames[l] ?? l }}
        </button>
        <span v-if="!available.length" class="muted">All installed languages are used.</span>
      </div>
    </div>

    <h2>Processing</h2>
    <div class="fields">
      <label class="check"><input v-model="config.rotate_pages" type="checkbox" /> Adjust page orientation</label>
      <label for="threads">Pages processed in parallel</label>
      <input id="threads" v-model.number="config.threads" type="number" min="1" max="16" />
      <label for="settle">Wait until unchanged for</label>
      <DurationInput id="settle" v-model="config.settle_seconds" label="Wait until unchanged for" />
      <label for="rescan">Rescan folders every</label>
      <DurationInput id="rescan" v-model="config.rescan_seconds" label="Rescan folders every" />
      <label class="check">
        <input v-model="config.debug_logging" type="checkbox" /> Detailed logging (each page's handling and timing)
      </label>
    </div>

    <SaveBar />
  </form>
  <p v-else-if="error" class="error">{{ error }}</p>
</template>

<style scoped>
.tags {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 10px 12px;
  align-items: baseline;
}

.tags-label {
  color: var(--muted);
}

.tag-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.tag {
  padding: 3px 10px;
  border-radius: 12px;
}

.tag.used {
  background: #e6f3fd;
  border-color: var(--accent);
  color: var(--accent);
}

.fields .check {
  grid-column: 1 / -1;
  display: flex;
  align-items: center;
  gap: 6px;
}

.fields .check input {
  margin: 0;
}

.fields {
  display: grid;
  grid-template-columns: max-content max-content;
  gap: 8px 16px;
  align-items: center;
}

.fields input[type='number'] {
  width: 70px;
}

</style>
