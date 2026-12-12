import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

// The app is served from /webman/3rdparty/tesseract4dsm/ inside DSM, so all
// asset URLs must be relative.
export default defineConfig({
  base: './',
  plugins: [vue()],
  build: {
    outDir: '../target-ui',
    emptyOutDir: true,
  },
})
