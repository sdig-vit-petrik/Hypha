<script setup>
import { theme, toggleTheme } from '../theme.js'
const links = [
  { href: '#readings', text: 'Readings', wide: true },
  { href: '#evidence', text: 'Evidence' },
  { href: '#code', text: 'Code', wide: true },
  { href: 'https://github.com/sdig-vit-petrik/Hypha', text: 'Source' },
]
</script>

<template>
  <header class="fixed inset-x-0 top-0 z-40 bg-night/75 backdrop-blur-md">
    <div class="page grid-12 items-baseline py-5 md:py-6">
    <a href="#top" class="display col-span-4 text-[1.4rem] font-[640] tracking-[-0.03em] no-underline">hypha</a>
    <nav class="col-span-8 flex justify-end gap-5 sm:gap-9" aria-label="Sections">
      <a
        v-for="link in links"
        :key="link.href"
        :href="link.href"
        class="label no-underline hover:text-ink"
        :class="link.wide ? 'hidden sm:inline' : ''"
      >{{ link.text }}</a>
      <button
        type="button"
        class="label flex items-center hover:text-ink"
        :aria-label="theme === 'light' ? 'Switch to dark mode' : 'Switch to light mode'"
        :title="theme === 'light' ? 'Dark mode' : 'Light mode'"
        @click="toggleTheme"
      >
        <span
          class="block h-3.5 w-3.5 rounded-full border border-current transition-transform duration-500"
          :class="theme === 'light' ? 'rotate-180' : ''"
          style="background: linear-gradient(90deg, currentColor 50%, transparent 50%)"
          aria-hidden="true"
        />
      </button>
    </nav>
    </div>
  </header>
</template>
