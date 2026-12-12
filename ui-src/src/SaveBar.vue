<script setup lang="ts">
import { useConfig } from './useConfig'

const { error, saved, saving, reset } = useConfig()
</script>

<template>
  <!-- DSM forms end with Reset and Apply at the bottom right, outside the
       scrolling content. Apply submits the form by its id. -->
  <Teleport to="#footer" defer>
    <div class="footer">
      <span v-if="error" class="error">{{ error }}</span>
      <span v-else-if="saved" class="muted">Saved.</span>
      <button class="pill" type="button" :disabled="saving" @click="reset">Reset</button>
      <button class="pill primary" type="submit" form="config-form" :disabled="saving">Apply</button>
    </div>
  </Teleport>
</template>

<style scoped>
.footer {
  display: flex;
  justify-content: flex-end;
  align-items: center;
  gap: 10px;
  margin: 0 16px;
  padding: 10px 0;
  border-top: 1px solid var(--line);
}
</style>
