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
  <!-- Only the content scrolls; forms put their Reset/Apply bar in the
       footer (see SaveBar), so it never covers content, as in DSM. -->
  <main>
    <StatusView v-if="tab === 'status'" />
    <FoldersView v-else-if="tab === 'folders'" />
    <SettingsView v-else-if="tab === 'settings'" />
    <LogView v-else />
  </main>
  <footer id="footer"></footer>
</template>

<style scoped>
/* DSM's tab strip: small bold labels, the active one blue and underlined. */
nav {
  display: flex;
  gap: 8px;
  border-bottom: 1px solid var(--line);
  padding: 4px 16px 0;
}

nav button {
  height: auto;
  border: none;
  border-bottom: 2px solid transparent;
  border-radius: 0;
  background: none;
  padding: 0 8px;
  font-size: 12px;
  font-weight: bold;
  line-height: 30px;
}

nav button.active {
  border-bottom-color: var(--accent);
  color: var(--accent);
}

main {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 0 16px 16px;
}

footer:empty {
  display: none;
}
</style>
