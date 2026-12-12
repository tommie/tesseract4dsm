<script setup lang="ts">
import type { Job } from './api'

// Inline single-stroke icons (Lucide-style geometry) so rows can be scanned
// by shape and colour; the text label next to it stays for screen readers.
defineProps<{ status: Job['status'] }>()
</script>

<template>
  <svg
    class="icon"
    :class="status"
    viewBox="0 0 24 24"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    stroke-width="2"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <template v-if="status === 'done'">
      <circle cx="12" cy="12" r="10" />
      <path d="m8 12 3 3 5-6" />
    </template>
    <template v-else-if="status === 'failed'">
      <circle cx="12" cy="12" r="10" />
      <path d="m15 9-6 6M9 9l6 6" />
    </template>
    <template v-else-if="status === 'interrupted'">
      <path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z" />
      <path d="M12 9v4M12 17h.01" />
    </template>
    <!-- Running: the only animated state, since work is actually in progress. -->
    <path v-else d="M21 12a9 9 0 1 1-6.2-8.6" />
  </svg>
</template>

<style scoped>
.icon {
  flex: none;
}

.done {
  color: #2b8a3e;
}

.failed {
  color: var(--error);
}

.interrupted {
  color: var(--warn);
}

.running {
  color: var(--accent);
  animation: spin 1s linear infinite;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}

@media (prefers-reduced-motion: reduce) {
  .running {
    animation: none;
  }
}
</style>
