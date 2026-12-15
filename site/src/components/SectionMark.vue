<script setup>
defineProps({ number: { type: String, required: true }, title: { type: String, required: true } })
</script>

<template>
  <p class="label flex items-center gap-4">
    <span class="text-violet">{{ number }}</span>
    <span class="h-px w-8 bg-muted/50" aria-hidden="true" />
    <span>{{ title }}</span>
  </p>
</template>
