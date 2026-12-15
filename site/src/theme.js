import { ref, watch } from 'vue'

// Light or dark: index.html sets the first value before paint (stored choice, else the
// system's); this follows the system until the reader picks one, then keeps the pick.
const KEY = 'hypha-theme'
const root = document.documentElement
const system = matchMedia('(prefers-color-scheme: light)')

export const theme = ref(root.dataset.theme === 'light' ? 'light' : 'dark')

system.addEventListener('change', (event) => {
  if (!localStorage.getItem(KEY)) theme.value = event.matches ? 'light' : 'dark'
})

watch(theme, (value) => {
  root.dataset.theme = value
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', value === 'light' ? '#f5f2ec' : '#0f0c17')
})

export function toggleTheme() {
  theme.value = theme.value === 'light' ? 'dark' : 'light'
  localStorage.setItem(KEY, theme.value)
}
