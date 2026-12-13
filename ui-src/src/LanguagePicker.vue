<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { languageNames } from './languages'

// Tesseract's language list ("swe+eng") as two tag lists: the used
// languages, removed by clicking and reordered by dragging (or Alt+arrow
// keys), and the other installed ones, added by clicking. Used by Settings
// and the setup wizard.
const model = defineModel<string>({ required: true })
const props = defineProps<{ installed: string[] }>()

const byName = (a: string, b: string) => (languageNames[a] ?? a).localeCompare(languageNames[b] ?? b)

// In the user's order: Tesseract tries the first language first.
const used = computed(() => (model.value ? model.value.split('+') : []))

function toggle(lang: string, on: boolean) {
  const next = on ? [...used.value, lang] : used.value.filter((l) => l !== lang)
  model.value = next.join('+')
}

function move(from: number, to: number) {
  const next = [...used.value]
  const [lang] = next.splice(from, 1)
  if (lang === undefined) return
  next.splice(to > from ? to - 1 : to, 0, lang)
  model.value = next.join('+')
}

// Dragging: `dropAt` is the index the tag would be inserted before, shown
// as a bar; dropping on the right half of a tag inserts after it.
const dragged = ref<number | null>(null)
const dropAt = ref<number | null>(null)

function onDragStart(e: DragEvent, i: number) {
  dragged.value = i
  // Firefox only starts a drag that carries data.
  e.dataTransfer?.setData('text/plain', used.value[i] ?? '')
  if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move'
}

function onDragOver(e: DragEvent, i: number) {
  if (dragged.value === null) return
  e.preventDefault()
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect()
  dropAt.value = e.clientX > r.left + r.width / 2 ? i + 1 : i
}

function onDrop() {
  if (dragged.value !== null && dropAt.value !== null) move(dragged.value, dropAt.value)
  dragged.value = dropAt.value = null
}

const usedList = ref<HTMLElement | null>(null)

// Alt+Left/Right moves the focused tag, keeping focus on it.
async function onKey(e: KeyboardEvent, i: number) {
  const to = e.key === 'ArrowLeft' ? i - 1 : e.key === 'ArrowRight' ? i + 2 : null
  if (!e.altKey || to === null || to < 0 || to > used.value.length) return
  e.preventDefault()
  move(i, to)
  await nextTick()
  const at = e.key === 'ArrowLeft' ? i - 1 : i + 1
  usedList.value?.querySelectorAll<HTMLElement>('.tag.used')[at]?.focus()
}

// Languages not in use, by name. Used ones keep the order they were added in.
const available = computed(() => props.installed.filter((l) => !used.value.includes(l)).sort(byName))
</script>

<template>
  <div class="tags">
    <span class="tags-label">Used</span>
    <div ref="usedList" class="tag-list" @dragleave.self="dropAt = null">
      <button
        v-for="(l, i) in used"
        :key="l"
        type="button"
        class="tag used"
        :class="{
          dragging: dragged === i,
          'drop-before': dropAt === i,
          'drop-after': dropAt === i + 1 && i === used.length - 1,
        }"
        draggable="true"
        :aria-label="`Remove ${languageNames[l] ?? l}; Alt+arrow keys move it`"
        @click="toggle(l, false)"
        @keydown="onKey($event, i)"
        @dragstart="onDragStart($event, i)"
        @dragend="dragged = dropAt = null"
        @dragover="onDragOver($event, i)"
        @drop.prevent="onDrop"
      >
        {{ languageNames[l] ?? l }} <span aria-hidden="true">×</span>
      </button>
      <span v-if="!used.length" class="error">Choose at least one language.</span>
    </div>
    <p v-if="used.length > 1" class="hint">The first is tried first. Drag to change the order.</p>
    <span class="tags-label">Available</span>
    <div class="tag-list">
      <button
        v-for="l in available"
        :key="l"
        type="button"
        class="tag"
        :aria-label="`Add ${languageNames[l] ?? l}`"
        @click="toggle(l, true)"
      >
        {{ languageNames[l] ?? l }}
      </button>
      <span v-if="!available.length" class="muted">All installed languages are used.</span>
    </div>
  </div>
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
  border-radius: 100px;
}

.tag.used {
  position: relative;
  background: rgba(5, 127, 235, 0.12);
  color: var(--accent);
  cursor: grab;
}

.tag.dragging {
  opacity: 0.4;
}

/* Where a dragged tag would land: a bar in the gap before or after a tag. */
.tag.drop-before::before,
.tag.drop-after::after {
  content: '';
  position: absolute;
  top: 2px;
  bottom: 2px;
  width: 2px;
  background: var(--accent);
}

.tag.drop-before::before {
  left: -4px;
}

.tag.drop-after::after {
  right: -4px;
}

.hint {
  grid-column: 2;
  margin: -6px 0 0;
  color: var(--muted);
  font-size: 12px;
}
</style>
