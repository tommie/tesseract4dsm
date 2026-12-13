<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { makeFolder } from './api'
import LanguagePicker from './LanguagePicker.vue'
import { canPickFolders, pickFolder } from './folderPicker'
import { useConfig } from './useConfig'
import { dsmLanguage, proposeFolders, wizardOpen } from './wizard'

// The settings that matter most on a fresh install, one step at a time:
// languages, how many pages to process at once, and optionally a first
// folder. Finishing saves them like Apply does; cancelling discards them.
const { config, installed, configured, cpus, error, save, reset } = useConfig()

const steps = ['Languages', 'Speed', 'Folder'] as const
const step = ref(0)
const busy = ref(false)

onMounted(() => {
  // On a fresh install, start with English plus the language DSM is used in.
  if (!configured.value && config.value) {
    const dsm = dsmLanguage()
    const langs = ['eng', ...(dsm && dsm !== 'eng' ? [dsm] : [])].filter((l) => installed.value.includes(l))
    if (langs.length) config.value.languages = langs.join('+')
  }
})

const suggestedThreads = computed(() => Math.min(16, Math.max(1, cpus.value - 1)))

// The folder step: a base folder, and the proposed folders inside it, which
// the user can change before finishing.
const base = ref('')
const folder = ref({ input: '', output: '', backup: '' })
// Originals are deleted by default: each output contains its original
// byte for byte, so keeping them only doubles the space used.
const original = ref<'delete' | 'backup'>('delete')
watch(base, (b) => {
  folder.value = b.trim() ? proposeFolders(b) : { input: '', output: '', backup: '' }
})
const pickable = canPickFolders()
async function chooseBase() {
  const path = await pickFolder('Choose a base folder', base.value)
  if (path) base.value = path
}

const canContinue = computed(() => step.value !== 0 || !!config.value?.languages)

async function finish(withFolder: boolean) {
  if (!config.value) return
  busy.value = true
  error.value = null
  try {
    if (withFolder && folder.value.input.trim()) {
      const f = folder.value
      // The input folder must exist to be saved; the others are created
      // when first used.
      await makeFolder(f.input.trim())
      config.value.folders.push({
        enabled: true,
        input: f.input.trim(),
        output: f.output.trim(),
        original: original.value,
        backup: original.value === 'backup' ? f.backup.trim() : null,
        name: null,
        arrival: 'mtime',
      })
    }
    await save()
    if (!error.value) wizardOpen.value = false
    else if (withFolder) config.value.folders.pop()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    busy.value = false
  }
}

async function cancel() {
  await reset()
  wizardOpen.value = false
}
</script>

<template>
  <div v-if="config" class="wizard">
    <h1>Set up Tesseract OCR</h1>
    <ol class="steps">
      <li v-for="(s, i) in steps" :key="s" :class="{ current: i === step, done: i < step }">{{ s }}</li>
    </ol>

    <section v-if="step === 0">
      <h2>Which languages are your documents in?</h2>
      <p class="muted">
        Tesseract reads each word with these languages. Each extra language makes OCR slower, so choose only the ones
        your documents use. The first one is tried first.
      </p>
      <LanguagePicker v-model="config.languages" :installed="installed" />
    </section>

    <section v-else-if="step === 1">
      <h2>How many pages at once?</h2>
      <p class="muted">
        This DiskStation has {{ cpus }} CPU thread{{ cpus === 1 ? '' : 's' }}. Processing {{ suggestedThreads }} page{{
          suggestedThreads === 1 ? '' : 's'
        }}
        at once leaves one for file sharing and DSM. Each page in progress needs about 130 MB of memory.
      </p>
      <div class="fields">
        <label for="wizard-threads">Pages processed in parallel</label>
        <input id="wizard-threads" v-model.number="config.threads" type="number" min="1" max="16" />
      </div>
    </section>

    <section v-else>
      <h2>Add a folder to watch?</h2>
      <p class="muted">
        Choose a folder, e.g. a shared folder for scans, and folders inside it are proposed: scans dropped into the
        input folder get their text layer and go to the output folder. You can change them, add more folders later under
        Folders, or skip this.
      </p>
      <div class="fields wide">
        <label for="wizard-base">Base folder</label>
        <div class="path">
          <input id="wizard-base" v-model.lazy="base" type="text" placeholder="/volume1/scans" />
          <button v-if="pickable" type="button" @click="chooseBase">Select</button>
        </div>
        <template v-if="base.trim()">
          <label for="wizard-in">Input</label>
          <input id="wizard-in" v-model="folder.input" type="text" />
          <label for="wizard-out">Output</label>
          <input id="wizard-out" v-model="folder.output" type="text" />
          <span></span>
          <p class="hint">$DOC_YYYY is the year of the document's date, or when it arrived if none is found.</p>
          <label for="wizard-orig">Original</label>
          <div class="path">
            <select id="wizard-orig" v-model="original">
              <option value="delete">Delete</option>
              <option value="backup">Move to</option>
            </select>
            <input v-if="original === 'backup'" v-model="folder.backup" type="text" aria-label="Folder for originals" />
          </div>
          <span></span>
          <p class="hint">
            Each output starts with the original file unchanged, so the original can be recovered from it.
          </p>
        </template>
      </div>
      <p class="muted note">
        The package runs as the user <span class="mono">tesseract4dsm</span>, which needs read/write permission on the
        shared folder (Control Panel › Shared Folder › Edit › Permissions › System internal user).
      </p>
    </section>

    <Teleport to="#footer" defer>
      <div class="footer">
        <span v-if="error" class="error">{{ error }}</span>
        <button class="pill" type="button" :disabled="busy" @click="cancel">Cancel</button>
        <span class="spacer"></span>
        <button v-if="step > 0" class="pill" type="button" :disabled="busy" @click="step--">Back</button>
        <button
          v-if="step < steps.length - 1"
          class="pill primary"
          type="button"
          :disabled="!canContinue"
          @click="step++"
        >
          Next
        </button>
        <template v-else>
          <button class="pill" type="button" :disabled="busy" @click="finish(false)">Skip</button>
          <button class="pill primary" type="button" :disabled="busy || !base.trim()" @click="finish(true)">
            Finish
          </button>
        </template>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
.wizard {
  max-width: 760px;
}

h1 {
  font-size: 18px;
  font-weight: normal;
  margin: 16px 0 20px;
}

/* Step names in a row, the current one in the accent color. */
.steps {
  display: flex;
  gap: 24px;
  list-style: none;
  padding: 0 0 8px;
  margin: 0 0 8px;
  border-bottom: 1px solid var(--line);
  counter-reset: step;
}

.steps li {
  color: var(--muted);
  counter-increment: step;
}

.steps li::before {
  content: counter(step) '. ';
}

.steps li.current {
  color: var(--accent);
  font-weight: bold;
}

.steps li.done {
  color: var(--text);
}

h2 {
  border-bottom: none;
}

.fields input[type='number'] {
  width: 70px;
}

.fields.wide {
  grid-template-columns: 152px 1fr;
}

.path {
  display: flex;
  gap: 6px;
}

.hint {
  margin: -4px 0 4px;
  color: var(--muted);
  font-size: 12px;
}

.note {
  margin-top: 16px;
}

.footer {
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 0 16px;
  padding: 10px 0;
  border-top: 1px solid var(--line);
}

.spacer {
  flex: 1;
}
</style>
