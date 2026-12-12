<script setup lang="ts">
import { useConfig } from './useConfig'

const { error, saved, saving } = useConfig()
</script>

<template>
  <div class="actions">
    <button class="primary" type="submit" :disabled="saving">Save</button>
    <span v-if="saved" class="muted">Saved.</span>
    <span v-if="error" class="error">{{ error }}</span>
  </div>
</template>

<style scoped>
.actions {
  margin-top: 24px;
  display: flex;
  gap: 12px;
  align-items: center;
}
</style>
