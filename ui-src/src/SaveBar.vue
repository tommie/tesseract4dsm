<script setup lang="ts">
import { useConfig } from './useConfig'

const { error, saved, saving, reset } = useConfig()
</script>

<template>
  <!-- DSM forms end with Reset and Apply at the bottom right. -->
  <div class="footer">
    <span v-if="error" class="error">{{ error }}</span>
    <span v-else-if="saved" class="muted">Saved.</span>
    <button class="pill" type="button" :disabled="saving" @click="reset">Reset</button>
    <button class="pill primary" type="submit" :disabled="saving">Apply</button>
  </div>
</template>

<style scoped>
.footer {
  position: sticky;
  bottom: 0;
  display: flex;
  justify-content: flex-end;
  align-items: center;
  gap: 10px;
  margin-top: 24px;
  padding: 10px 0;
  border-top: 1px solid var(--line);
  background: var(--bg);
}
</style>
