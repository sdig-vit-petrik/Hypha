import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'

// GitHub Pages serves the project site under /<repository>/.
export default defineConfig({
  base: '/Hypha/',
  plugins: [vue(), tailwindcss()],
})
