<script setup>
import { vibes } from '../vibes.js'
const links = [
  { href: '#readings', text: 'Readings', wide: true },
  { href: '#evidence', text: 'Evidence' },
  { href: '#code', text: 'Code', wide: true },
  { href: 'https://github.com/sdig-vit-petrik/Hypha', text: 'Source' },
]
</script>

<template>
  <header class="page grid-12 items-baseline pt-8 md:pt-10">
    <a href="#top" class="col-span-4 text-[1.35rem] italic tracking-tight no-underline">hypha</a>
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
        class="label flex items-center gap-2 hover:text-ink"
        :aria-pressed="vibes"
        @click="vibes = !vibes"
      >
        <span
          class="relative h-3 w-6 rounded-full border border-muted transition-colors"
          :class="vibes ? 'bg-violet/30 border-violet/60' : ''"
          aria-hidden="true"
        ><span
          class="absolute top-1/2 left-0.5 h-1.5 w-1.5 -translate-y-1/2 rounded-full transition-transform"
          :class="vibes ? 'translate-x-3 bg-violet' : 'bg-muted'"
        /></span>
        vibes
      </button>
    </nav>
  </header>
</template>
