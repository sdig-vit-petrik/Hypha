<script setup>
// One thread with its filaments and the nodes it joins: the logo's motif, drawn once.
const filaments = [
  'M318 262 C 300 220, 312 170, 352 132',
  'M318 262 C 350 300, 342 352, 304 392',
  'M612 210 C 640 160, 700 136, 760 128',
  'M612 210 C 600 262, 628 318, 690 344',
  'M904 300 C 930 250, 980 226, 1040 232',
  'M904 300 C 900 352, 940 402, 1000 420',
]
const nodes = [
  [318, 262], [612, 210], [904, 300],
  [352, 132], [304, 392], [760, 128], [690, 344], [1040, 232], [1000, 420],
]
</script>

<template>
  <svg viewBox="0 0 1200 520" fill="none" aria-hidden="true" class="h-full w-full">
    <path
      d="M-20 330 C 120 320, 220 250, 318 262 S 500 240, 612 210 S 800 290, 904 300 S 1120 270, 1220 250"
      pathLength="1"
      stroke-dasharray="1"
      class="animate-draw stroke-moss/70"
      stroke-width="1.8"
      stroke-linecap="round"
    />
    <path
      v-for="(d, i) in filaments"
      :key="d"
      :d="d"
      pathLength="1"
      stroke-dasharray="1"
      class="animate-draw stroke-moss/45"
      :style="{ animationDelay: `${1.4 + i * 0.18}s` }"
      stroke-width="1.3"
      stroke-linecap="round"
    />
    <g
      v-for="([x, y], i) in nodes"
      :key="`${x}-${y}`"
      class="animate-rise"
      :style="{ animationDelay: `${i < 3 ? 1.0 + i * 0.5 : 2.6 + i * 0.12}s` }"
    >
      <circle :cx="x" :cy="y" :r="i < 3 ? 11 : 6" class="stroke-violet/40" stroke-width="1" />
      <circle :cx="x" :cy="y" :r="i < 3 ? 3 : 2" class="fill-violet" />
    </g>
  </svg>
</template>
