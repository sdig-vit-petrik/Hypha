<script setup>
import { onBeforeUnmount, onMounted, ref } from 'vue'

// The sections in page order; the rail marks the one at the middle of the view.
const sections = [
  { id: 'top', label: 'Start' },
  { id: 'purpose', label: 'What it is for' },
  { id: 'readings', label: 'Two readings' },
  { id: 'evidence', label: 'Evidence' },
  { id: 'code', label: 'Code' },
  { id: 'ports', label: 'Ports' },
  { id: 'scope', label: 'Scope' },
]
const active = ref('top')
// The last section whose top has passed the middle of the view.
function measure() {
  const middle = window.innerHeight / 2
  let current = sections[0].id
  for (const { id } of sections) {
    const el = document.getElementById(id)
    if (el && el.getBoundingClientRect().top <= middle) current = id
  }
  active.value = current
}
onMounted(() => {
  measure()
  window.addEventListener('scroll', measure, { passive: true })
  window.addEventListener('resize', measure)
})
onBeforeUnmount(() => {
  window.removeEventListener('scroll', measure)
  window.removeEventListener('resize', measure)
})
</script>

<template>
  <nav class="fixed top-1/2 right-5 z-30 hidden -translate-y-1/2 lg:block xl:right-8" aria-label="Sections on this page">
    <ol class="flex flex-col items-end gap-3" role="list">
      <li v-for="(section, i) in sections" :key="section.id">
        <a
          :href="`#${section.id}`"
          class="group flex items-center gap-3 no-underline"
          :aria-current="active === section.id ? 'true' : undefined"
        >
          <span
            class="label opacity-0 transition-opacity duration-300 group-hover:opacity-100"
            :class="active === section.id ? 'text-ink' : ''"
          >{{ section.label }}</span>
          <span class="font-mono text-[0.7rem] transition-colors duration-500" :class="active === section.id ? 'text-violet' : 'text-muted'">
            {{ String(i).padStart(2, '0') }}
          </span>
          <span
            class="h-px transition-all duration-500"
            :class="active === section.id ? 'w-8 bg-violet' : 'w-3 bg-muted'"
            aria-hidden="true"
          />
        </a>
      </li>
    </ol>
  </nav>
</template>
