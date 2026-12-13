<script setup lang="ts">
import { ref, watch } from 'vue'
import type { Folder } from './api'
import SaveBar from './SaveBar.vue'
import { useConfig } from './useConfig'
import { canPickFolders, keepPlaceholders, pickFolder } from './folderPicker'

const pickable = canPickFolders()

async function browse(f: Folder, field: 'input' | 'output' | 'backup', title: string) {
  const old = f[field] ?? ''
  const path = await pickFolder(title, old)
  if (path) f[field] = keepPlaceholders(path, old)
}

const { config, error, save, loaded } = useConfig()

// Like Control Panel › Shared Folder: a list with a toolbar, where the
// selected row is expanded. Here it is edited in place, so there is no Edit
// dialog; changes apply with the form's Apply button.
const selected = ref<number | null>(null)
// Indexes refer to the old list after Reset.
watch(loaded, () => (selected.value = null))

function toggle(i: number) {
  selected.value = selected.value === i ? null : i
}

function create() {
  if (!config.value) return
  config.value.folders.push({
    enabled: true,
    input: '',
    output: '',
    // Deleted by default: each output contains its original byte for byte.
    original: 'delete',
    backup: '',
    name: null,
    arrival: 'mtime',
  })
  selected.value = config.value.folders.length - 1
}

function remove() {
  if (!config.value || selected.value === null) return
  config.value.folders.splice(selected.value, 1)
  selected.value = null
}
</script>

<template>
  <p v-if="!config && !error" class="muted">Loading…</p>
  <form v-if="config" id="config-form" @submit.prevent="save">
    <div class="toolbar">
      <button type="button" @click="create">Create</button>
      <button type="button" :disabled="selected === null" @click="remove">Delete</button>
    </div>

    <div class="list">
      <p v-if="!config.folders.length" class="muted empty">No folders yet.</p>
      <div v-for="(f, i) in config.folders" :key="i" class="row" :class="{ selected: selected === i }">
        <button type="button" class="summary" :aria-expanded="selected === i" @click="toggle(i)">
          <svg class="folder-icon" :class="{ off: !f.enabled }" viewBox="0 0 32 28" aria-hidden="true">
            <path d="M2 4a2 2 0 0 1 2-2h8l3 3h13a2 2 0 0 1 2 2v17a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2z" />
          </svg>
          <span class="titles">
            <span class="title">{{ f.input || 'New folder' }}</span>
            <span class="subtitle"
              >{{ f.enabled ? '' : 'Disabled · ' }}to {{ f.output || '…' }}{{ f.name ? ` as ${f.name}` : '' }}</span
            >
          </span>
          <svg class="chevron" viewBox="0 0 24 24" aria-hidden="true">
            <path :d="selected === i ? 'm6 15 6-6 6 6' : 'm6 9 6 6 6-6'" />
          </svg>
        </button>

        <div v-if="selected === i" class="editor">
          <!-- Enable comes first, as in Control Panel's forms. -->
          <label class="check enable"><input v-model="f.enabled" type="checkbox" /> Enabled</label>

          <label :for="`in-${i}`">Input</label>
          <div class="path">
            <input :id="`in-${i}`" v-model="f.input" type="text" placeholder="/volume1/documents/incoming" />
            <button v-if="pickable" type="button" @click="browse(f, 'input', 'Choose input folder')">Select</button>
          </div>

          <label :for="`out-${i}`">Output</label>
          <div class="path">
            <input :id="`out-${i}`" v-model="f.output" type="text" placeholder="/volume1/documents/$YYYY" />
            <button v-if="pickable" type="button" @click="browse(f, 'output', 'Choose output folder')">Select</button>
          </div>
          <span></span>
          <p class="hint">
            $YYYY, $YY, $MM, $DD: when the file arrived. $DOC_YYYY, $DOC_YY, $DOC_MM, $DOC_DD: the date in the document,
            or the arrival date if none is found.
          </p>

          <label :for="`name-${i}`">File name</label>
          <input
            :id="`name-${i}`"
            :value="f.name ?? ''"
            type="text"
            placeholder="Same as the original"
            @input="f.name = ($event.target as HTMLInputElement).value || null"
          />
          <span></span>
          <p class="hint">
            The date placeholders, $NAME (the original name) and $TIME (the arrival time), e.g.
            $DOC_YYYY-$DOC_MM-$DOC_DD $NAME.
          </p>

          <label :for="`arrival-${i}`">Arrival time</label>
          <select :id="`arrival-${i}`" v-model="f.arrival" class="arrival">
            <option value="mtime">When the file was last modified</option>
            <option value="created">PDF creation date, else when last modified</option>
            <option value="filename">Date and time in the file name, else when last modified</option>
          </select>

          <label :for="`orig-${i}`">Original</label>
          <div class="original">
            <select :id="`orig-${i}`" v-model="f.original">
              <option value="backup">Move to</option>
              <option value="delete">Delete</option>
            </select>
            <input
              v-if="f.original === 'backup'"
              v-model="f.backup"
              type="text"
              aria-label="Folder for originals"
              placeholder="/volume1/documents/originals"
            />
            <button
              v-if="pickable && f.original === 'backup'"
              type="button"
              @click="browse(f, 'backup', 'Choose folder for originals')"
            >
              Select
            </button>
          </div>
        </div>
      </div>
    </div>

    <p class="muted note">
      Files that cannot be processed are moved to the "{{ config.failed_folder }}" folder inside the input folder
      (Settings › Processing). The package runs as the user <span class="mono">tesseract4dsm</span>, which needs
      read/write permission on these shared folders (Control Panel › Shared Folder › Edit › Permissions › System
      internal user).
    </p>
    <SaveBar />
  </form>
  <p v-else-if="error" class="error">{{ error }}</p>
</template>

<style scoped>
/* The toolbar and list span the full width, like Control Panel's lists. */
.toolbar {
  display: flex;
  gap: 6px;
  margin: 12px 0 8px calc(-1 * var(--check-indent));
}

.list {
  margin-left: calc(-1 * var(--check-indent));
  border-top: 1px solid var(--line);
}

.empty {
  padding: 12px 16px;
  margin: 0;
}

.row {
  border-bottom: 1px solid var(--line);
}

.row.selected {
  background: rgba(5, 127, 235, 0.08);
}

.summary {
  display: flex;
  align-items: center;
  gap: 14px;
  width: 100%;
  height: auto;
  padding: 10px 16px;
  border-radius: 0;
  background: none;
  text-align: left;
}

.folder-icon {
  width: 32px;
  height: 28px;
  flex: none;
  fill: #f9b82a;
}

.folder-icon.off {
  fill: #c6d4e0;
}

.titles {
  display: grid;
  gap: 4px;
  flex: 1;
  min-width: 0;
}

.title {
  font-weight: bold;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.subtitle {
  color: var(--muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.chevron {
  width: 16px;
  height: 16px;
  flex: none;
  fill: none;
  stroke: var(--muted);
  stroke-width: 2;
}

/* Fields line up under the row's title (icon width + gap + row padding). */
.editor {
  display: grid;
  grid-template-columns: 152px 1fr;
  gap: 8px 12px;
  align-items: center;
  padding: 4px 16px 16px 62px;
}

.hint {
  margin: -4px 0 4px;
  color: var(--muted);
  font-size: 12px;
}

.arrival {
  justify-self: start;
}

.path,
.original {
  display: flex;
  gap: 6px;
}

/* Spans the row; the box hangs in the margin so "Enabled" aligns with the
   field labels. */
.enable {
  grid-column: 1 / -1;
}

.note {
  margin-top: 12px;
}
</style>
