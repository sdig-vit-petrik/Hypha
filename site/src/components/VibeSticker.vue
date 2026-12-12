<script setup>
defineProps({
  tilt: { type: Number, default: -2 },
  tone: { type: String, default: 'violet' }, // violet | moss | amber | sky
})

const tones = {
  violet: 'border-violet/50 text-violet',
  moss: 'border-moss/50 text-moss',
  amber: 'border-amber/50 text-amber',
  sky: 'border-sky/50 text-sky',
}
</script>

<template>
  <span
    class="vibe-sticker inline-block max-w-full rounded-[0.85rem] border px-3 py-[0.3rem] text-left font-mono text-[0.74rem] leading-[1.3] font-normal tracking-normal text-balance lowercase select-none"
    :class="tones[tone]"
    :style="{ rotate: `${tilt}deg` }"
  ><slot /></span>
</template>
