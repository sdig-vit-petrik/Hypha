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
    class="vibe-sticker inline-block rounded-full border px-3 py-1 font-mono font-normal tracking-normal text-[0.74rem] leading-none whitespace-nowrap lowercase select-none"
    :class="tones[tone]"
    :style="{ rotate: `${tilt}deg` }"
  ><slot /></span>
</template>
