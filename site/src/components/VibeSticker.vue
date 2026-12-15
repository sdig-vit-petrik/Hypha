<script setup>
defineProps({
  tilt: { type: Number, default: -2 },
  tone: { type: String, default: 'violet' }, // violet | moss | amber | sky
})

const tones = {
  violet: 'border-violet/75 text-violet',
  moss: 'border-moss/75 text-moss',
  amber: 'border-amber/75 text-amber',
  sky: 'border-sky/75 text-sky',
}
</script>

<template>
  <span
    class="vibe-sticker inline-block max-w-full rounded-[0.85rem] border px-3 py-[0.3rem] text-left font-mono text-[0.78rem] leading-[1.3] font-medium tracking-normal text-balance lowercase select-none"
    :class="tones[tone]"
    :style="{ rotate: `${tilt}deg` }"
  ><slot /></span>
</template>
