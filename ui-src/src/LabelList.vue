<script setup lang="ts">
import { ref, watch } from 'vue'

// A list of labels edited as comma-separated text. The text is kept as
// typed (spaces, trailing comma) and only parsed into the list.
const labels = defineModel<string[]>({ required: true })
defineProps<{ id?: string; label: string }>()

const text = ref(labels.value.join(', '))
watch(text, (t) => {
  labels.value = t
    .split(',')
    .map((s) => s.trim())
    .filter((s) => s.length > 0)
})
</script>

<template>
  <input :id="id" v-model="text" type="text" :aria-label="label" />
</template>
