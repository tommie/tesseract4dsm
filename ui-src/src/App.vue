<script setup lang="ts">
import { ref, watch } from 'vue'
import SetupWizard from './SetupWizard.vue'
import { useConfig } from './useConfig'
import { wizardOpen } from './wizard'
import StatusView from './StatusView.vue'
import FoldersView from './FoldersView.vue'
import SettingsView from './SettingsView.vue'
import LogView from './LogView.vue'

const tab = ref<'status' | 'folders' | 'settings' | 'log'>('status')

// A fresh install (no config saved yet) starts with the setup wizard.
const { config, configured } = useConfig()
const stopOffering = watch(config, (c) => {
  if (!c) return
  if (!configured.value) wizardOpen.value = true
  stopOffering()
})
</script>

<template>
  <main v-if="wizardOpen">
    <SetupWizard />
  </main>
  <template v-else>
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
  </template>
  <footer id="footer"></footer>
</template>

<style scoped>
/* DSM's tab strip: small bold labels, the active one blue with a caret in
   the strip's line below it (values measured in Control Panel). */
nav {
  display: flex;
  gap: 8px;
  border-bottom: 1px solid var(--line);
  padding: 4px 16px 0;
}

nav button {
  position: relative;
  height: auto;
  border: none;
  border-radius: 0;
  background: none;
  padding: 0 8px;
  font-size: 12px;
  font-weight: bold;
  line-height: 30px;
}

nav button.active {
  color: var(--accent);
}

/* A square turned 45° with only its top and left borders drawn makes a
   "^"; centred on the strip's line, its fill hides the line between them. */
nav button.active::before {
  content: '';
  position: absolute;
  left: calc(50% - 4.5px);
  bottom: -5px;
  width: 9px;
  height: 9px;
  box-sizing: border-box;
  border-top: 1px solid var(--line);
  border-left: 1px solid var(--line);
  background: var(--bg);
  transform: rotate(45deg);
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
