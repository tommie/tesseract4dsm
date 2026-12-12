<script setup lang="ts">
import { ref } from 'vue'
import StatusView from './StatusView.vue'
import FoldersView from './FoldersView.vue'
import SettingsView from './SettingsView.vue'
import LogView from './LogView.vue'

const tab = ref<'status' | 'folders' | 'settings' | 'log'>('status')
</script>

<template>
  <nav>
    <button :class="{ active: tab === 'status' }" @click="tab = 'status'">Status</button>
    <button :class="{ active: tab === 'folders' }" @click="tab = 'folders'">Folders</button>
    <button :class="{ active: tab === 'settings' }" @click="tab = 'settings'">Settings</button>
    <button :class="{ active: tab === 'log' }" @click="tab = 'log'">Log</button>
  </nav>
  <main>
    <StatusView v-if="tab === 'status'" />
    <FoldersView v-else-if="tab === 'folders'" />
    <SettingsView v-else-if="tab === 'settings'" />
    <LogView v-else />
  </main>
</template>

<style scoped>
nav {
  display: flex;
  border-bottom: 1px solid var(--line);
  padding: 0 16px;
}

nav button {
  border: none;
  border-bottom: 2px solid transparent;
  border-radius: 0;
  background: none;
  padding: 10px 14px;
}

nav button.active {
  border-bottom-color: var(--accent);
  color: var(--accent);
}

main {
  padding: 4px 16px 16px;
}
</style>
