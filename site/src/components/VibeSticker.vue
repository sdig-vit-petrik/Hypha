<script setup>
import { vibes } from '../vibes.js'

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
  <Transition
    enter-active-class="transition duration-500 ease-out"
    enter-from-class="opacity-0 scale-90"
    leave-active-class="transition duration-300 ease-in"
    leave-to-class="opacity-0 scale-90"
  >
    <span
      v-if="vibes"
      class="inline-block rounded-full border px-3 py-1 font-mono text-[0.74rem] leading-none whitespace-nowrap lowercase select-none"
      :class="tones[tone]"
      :style="{ rotate: `${tilt}deg` }"
    ><slot /></span>
  </Transition>
</template>
