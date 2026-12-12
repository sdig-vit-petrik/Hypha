<script setup>
import { onBeforeUnmount, onMounted, ref } from 'vue'

// One thread with its filaments and the nodes it joins: the logo's motif. Once drawn,
// messages travel on it: along the thread both ways, and out along each filament to its
// node, whose ring answers. No hub in the middle: every message goes node to node.
const thread = 'M-20 330 C 120 320, 220 250, 318 262 S 500 240, 612 210 S 800 290, 904 300 S 1120 270, 1220 250'
const filaments = [
  'M318 262 C 300 220, 312 170, 352 132',
  'M318 262 C 350 300, 342 352, 304 392',
  'M612 210 C 640 160, 700 136, 760 128',
  'M612 210 C 600 262, 628 318, 690 344',
  'M904 300 C 930 250, 980 226, 1040 232',
  'M904 300 C 900 352, 940 402, 1000 420',
]
const hubs = [[318, 262], [612, 210], [904, 300]]
const leaves = [[352, 132], [304, 392], [760, 128], [690, 344], [1040, 232], [1000, 420]]

// Messages on the thread: [seconds after the drawing, direction, colour].
const onThread = [
  [0, 'forward', 'moss'], [1.9, 'back', 'violet'], [3.1, 'forward', 'moss'], [4.6, 'back', 'sky'],
]
// Literal class names, so Tailwind sees them.
const fill = { moss: 'fill-moss', violet: 'fill-violet', sky: 'fill-sky' }
const START = 3.4 // the drawing has finished
const THREAD_S = 6.5
const FILAMENT_S = 4.2

// The SVG animations ignore CSS, so reduced motion is honoured here.
const moving = ref(false)
let query
const update = () => { moving.value = !query.matches }
onMounted(() => {
  query = matchMedia('(prefers-reduced-motion: reduce)')
  update()
  query.addEventListener('change', update)
})
onBeforeUnmount(() => query?.removeEventListener('change', update))
</script>

<template>
  <svg viewBox="0 0 1200 520" fill="none" aria-hidden="true" class="h-full w-full">
    <defs>
      <filter id="glow" x="-200%" y="-200%" width="500%" height="500%">
        <feGaussianBlur stdDeviation="4" result="b" />
        <feMerge><feMergeNode in="b" /><feMergeNode in="SourceGraphic" /></feMerge>
      </filter>
    </defs>

    <path
      id="thread"
      :d="thread"
      pathLength="1"
      stroke-dasharray="1"
      class="animate-draw stroke-moss/70"
      stroke-width="1.8"
      stroke-linecap="round"
    />
    <path
      v-for="(d, i) in filaments"
      :id="`filament-${i}`"
      :key="d"
      :d="d"
      pathLength="1"
      stroke-dasharray="1"
      class="animate-draw stroke-moss/45"
      :style="{ animationDelay: `${1.4 + i * 0.18}s` }"
      stroke-width="1.3"
      stroke-linecap="round"
    />

    <template v-if="moving">
      <!-- Messages along the thread -->
      <g v-for="([at, direction, tone], i) in onThread" :key="`t${i}`" filter="url(#glow)" opacity="0">
        <circle r="4" :class="fill[tone]" />
        <animateMotion
          :dur="`${THREAD_S}s`"
          :begin="`${START + at}s`"
          repeatCount="indefinite"
          calcMode="linear"
          keyTimes="0;1"
          :keyPoints="direction === 'forward' ? '0;1' : '1;0'"
        ><mpath href="#thread" /></animateMotion>
        <animate attributeName="opacity" values="0;1;1;0" keyTimes="0;0.06;0.94;1" :dur="`${THREAD_S}s`" :begin="`${START + at}s`" repeatCount="indefinite" />
      </g>

      <!-- Messages from a hub out to its node, one filament after another -->
      <g v-for="(d, i) in filaments" :key="`f${i}`" filter="url(#glow)" opacity="0">
        <circle r="3.3" class="fill-violet" />
        <animateMotion
          :dur="`${FILAMENT_S}s`"
          :begin="`${START + 0.5 + i * 0.7}s`"
          repeatCount="indefinite"
          calcMode="linear"
          keyTimes="0;0.35;1"
          keyPoints="0;1;1"
        ><mpath :href="`#filament-${i}`" /></animateMotion>
        <animate attributeName="opacity" values="0;1;1;0;0" keyTimes="0;0.04;0.33;0.36;1" :dur="`${FILAMENT_S}s`" :begin="`${START + 0.5 + i * 0.7}s`" repeatCount="indefinite" />
      </g>

      <!-- Each node's ring answers when its message lands -->
      <circle v-for="([x, y], i) in leaves" :key="`r${i}`" :cx="x" :cy="y" r="6" class="stroke-violet" stroke-width="1" opacity="0">
        <animate attributeName="r" values="6;6;16;16" keyTimes="0;0.35;0.55;1" :dur="`${FILAMENT_S}s`" :begin="`${START + 0.5 + i * 0.7}s`" repeatCount="indefinite" />
        <animate attributeName="opacity" values="0;0.8;0;0" keyTimes="0;0.35;0.55;1" :dur="`${FILAMENT_S}s`" :begin="`${START + 0.5 + i * 0.7}s`" repeatCount="indefinite" />
      </circle>
    </template>

    <g
      v-for="([x, y], i) in [...hubs, ...leaves]"
      :key="`${x}-${y}`"
      class="animate-rise"
      :style="{ animationDelay: `${i < 3 ? 1.0 + i * 0.5 : 2.6 + i * 0.12}s` }"
    >
      <circle :cx="x" :cy="y" :r="i < 3 ? 11 : 6" class="stroke-violet/40" stroke-width="1" />
      <circle :cx="x" :cy="y" :r="i < 3 ? 3 : 2" class="fill-violet" />
    </g>
  </svg>
</template>
