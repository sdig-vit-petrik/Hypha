<script setup>
import SectionMark from './SectionMark.vue'
import VibeSticker from './VibeSticker.vue'

const outOfScope = [
  'More than one host. Network code runs only in the bridge processes.',
  'The full ROS graph API.',
  'Actions and lifecycle nodes.',
]
</script>

<template>
  <section id="scope" class="snap-section page grid-12 content-center gap-y-10 py-[clamp(7rem,18vh,13rem)]">
    <div v-reveal class="col-span-12 md:col-span-4">
      <SectionMark number="06" title="What it is not" />
    </div>
    <div v-reveal="160" class="col-span-12 md:col-span-6 md:col-start-7">
      <p class="display text-[clamp(1.6rem,2.6vw,2.2rem)] leading-[1.18] tracking-[-0.02em]">
        Small on purpose.
        <VibeSticker class="ml-2 align-middle text-base" :tilt="-2" tone="moss">boundaries are healthy</VibeSticker>
      </p>
      <p class="mt-4"><VibeSticker :tilt="1" tone="amber">small but it performs — that's what she said 💀</VibeSticker></p>
      <ul class="mt-8 space-y-4 text-[1.05rem] leading-[1.6] text-ink-soft" role="list">
        <li v-for="item in outOfScope" :key="item" class="flex gap-4">
          <span class="mt-[0.8em] h-px w-5 shrink-0 bg-muted" aria-hidden="true" />
          <span>{{ item }}</span>
        </li>
      </ul>
    </div>
  </section>
</template>
