<script setup lang="ts">
import { ref, watch } from 'vue'

// A duration edited as number + unit, stored as seconds (the config's unit).
const seconds = defineModel<number>({ required: true })
const props = defineProps<{ id?: string; label: string }>()

const units = [
  { name: 'seconds', factor: 1 },
  { name: 'minutes', factor: 60 },
  { name: 'hours', factor: 3600 },
] as const

// Show the largest unit that represents the value exactly: 300 -> 5 minutes.
function bestFactor(s: number) {
  return [...units].reverse().find((u) => s > 0 && s % u.factor === 0)?.factor ?? 1
}

const factor = ref(bestFactor(seconds.value))
const amount = ref(seconds.value / factor.value)

watch([amount, factor], ([a, f]) => {
  seconds.value = Math.round((Number(a) || 0) * f)
})

// Follow outside changes (e.g. the config reloaded after saving).
watch(seconds, (s) => {
  if (s !== Math.round(amount.value * factor.value)) {
    factor.value = bestFactor(s)
    amount.value = s / factor.value
  }
})
</script>

<template>
  <span class="duration">
    <input :id="props.id" v-model.number="amount" type="number" min="0" step="any" :aria-label="props.label" />
    <select v-model.number="factor" :aria-label="`${props.label} unit`">
      <option v-for="u in units" :key="u.name" :value="u.factor">{{ u.name }}</option>
    </select>
  </span>
</template>

<style scoped>
.duration {
  display: inline-flex;
  gap: 6px;
}

input {
  width: 70px;
}
</style>
