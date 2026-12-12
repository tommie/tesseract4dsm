<script setup lang="ts">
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

const { config, error, save } = useConfig()

function addFolder() {
  config.value?.folders.push({
    enabled: true,
    input: '',
    output: '',
    original: 'backup',
    backup: '',
    name: null,
    arrival: 'mtime',
  })
}

function removeFolder(f: Folder) {
  if (config.value) config.value.folders = config.value.folders.filter((x) => x !== f)
}
</script>

<template>
  <p v-if="!config && !error" class="muted">Loading…</p>
  <form v-if="config" @submit.prevent="save">
    <h2>Folders</h2>
    <p class="muted">
      New PDFs in an input folder get a text layer and are written to the output folder. Use full paths such as
      /volume1/documents/incoming. Output and backup folders may contain $YYYY, $YY, $MM and $DD, which are replaced by
      the date the file arrived, e.g. /volume1/documents/$YYYY-$MM. Some scanners record the scan time only as the
      file's modification time, others in the PDF or its file name; choose per folder.
    </p>
    <p class="muted">
      For the date written in the document instead, use $DOC_YYYY, $DOC_YY, $DOC_MM and $DOC_DD; they fall back to the
      arrival date when no date is found. File names may also use $NAME (the original name) and $TIME (the arrival
      time), e.g. $DOC_YYYY-$DOC_MM-$DOC_DD $NAME.
    </p>
    <p class="muted">
      The package runs as the user <span class="mono">tesseract4dsm</span>, which needs read/write permission on these
      shared folders (Control Panel › Shared Folder › Edit › Permissions › System internal user).
    </p>
    <p v-if="!config.folders.length" class="muted">No folders yet.</p>
    <!-- One block per folder with full-width fields: paths are long, and
         table columns cut them off. -->
    <div v-for="(f, i) in config.folders" :key="i" class="folder">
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
      <label :for="`name-${i}`">File name</label>
      <input
        :id="`name-${i}`"
        :value="f.name ?? ''"
        type="text"
        placeholder="Same as the original"
        @input="f.name = ($event.target as HTMLInputElement).value || null"
      />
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
      <span></span>
      <div class="folder-actions">
        <label class="check"><input v-model="f.enabled" type="checkbox" /> Enabled</label>
        <button type="button" @click="removeFolder(f)">Remove</button>
      </div>
    </div>
    <p v-if="config.folders.length" class="muted">
      Files that cannot be processed are moved to a "failed" folder inside the input folder.
    </p>
    <button type="button" @click="addFolder">Add folder</button>
    <SaveBar />
  </form>
  <p v-else-if="error" class="error">{{ error }}</p>
</template>

<style scoped>
.folder {
  display: grid;
  grid-template-columns: 152px 1fr;
  gap: 8px 12px;
  align-items: center;
  padding: 12px 0;
  border-bottom: 1px solid var(--line);
}

.arrival {
  justify-self: start;
}

.path {
  display: flex;
  gap: 6px;
}

.original {
  display: flex;
  gap: 6px;
}

/* In the field column, the box aligns with the fields instead of hanging. */
.folder .check {
  margin-left: 0;
}

.folder-actions {
  display: flex;
  justify-content: space-between;
  align-items: center;
}
</style>
