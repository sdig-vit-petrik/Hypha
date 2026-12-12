<script setup>
import { computed } from 'vue'
import { layouts } from '../data/autoware.js'
import VibeSticker from './VibeSticker.vue'

const props = defineProps({
  metric: { type: Object, required: true },
  shown: { type: Boolean, default: false },
  delay: { type: Number, default: 0 },
  sticker: { type: String, default: '' },
})

const format = new Intl.NumberFormat('en-US')
const max = computed(() => Math.max(...Object.values(props.metric.values)))
const rows = computed(() =>
  layouts.map((layout) => {
    const value = props.metric.values[layout.key]
    return {
      ...layout,
      share: value / max.value,
      text: format.format(Number(value.toFixed(props.metric.digits))),
    }
  }),
)
</script>

<template>
  <div class="grid-12 gap-y-4 border-t border-line py-9">
    <div class="col-span-12 md:col-span-3">
      <h3 class="text-[1.25rem]">{{ metric.name }}</h3>
      <p class="mt-1 text-[0.92rem] leading-snug text-ink-quiet">{{ metric.unit }}</p>
    </div>

    <ul class="col-span-12 space-y-3 md:col-span-9 md:col-start-4 lg:col-span-6 lg:col-start-5" role="list">
      <li v-for="(row, i) in rows" :key="row.key" class="grid grid-cols-[1fr_4.5rem] items-center gap-4">
        <span class="sr-only">{{ row.name }}:</span>
        <span class="relative block h-[3px] bg-raised/60" aria-hidden="true">
          <span
            class="absolute inset-y-0 left-0 origin-left transition-transform duration-[1400ms] ease-[cubic-bezier(0.22,1,0.36,1)]"
            :class="row.key === 'hypha' ? 'bg-moss' : i === 1 ? 'bg-ink-quiet/70' : 'bg-muted/70'"
            :style="{
              width: `${row.share * 100}%`,
              transform: `scaleX(${shown ? 1 : 0})`,
              transitionDelay: `${delay + i * 90}ms`,
            }"
          />
        </span>
        <span
          class="tabular text-right font-mono text-[0.9rem]"
          :class="row.key === 'hypha' ? 'text-moss' : 'text-ink-quiet'"
        >{{ row.text }}</span>
      </li>
    </ul>

    <p class="col-span-12 self-center display text-[1.05rem] text-ink-soft md:col-span-9 md:col-start-4 lg:col-span-2 lg:col-start-11 lg:text-right">
      {{ metric.verdict }}
      <span v-if="sticker" class="mt-3 block">
        <VibeSticker :tilt="delay % 280 ? 2 : -3">{{ sticker }}</VibeSticker>
      </span>
    </p>
  </div>
</template>
