<script setup>
import VibeSticker from './VibeSticker.vue'
</script>

<template>
  <footer class="bg-surface/40" style="scroll-snap-align: end">
    <div class="page grid-12 gap-y-12 py-[clamp(6rem,14vh,10rem)]">
      <div v-reveal class="col-span-12 md:col-span-6">
        <p class="label">Start</p>
        <pre class="mt-5 overflow-x-auto font-mono text-[0.86rem] leading-[1.9] text-ink-soft"><span class="text-muted">$</span> git clone https://github.com/sdig-vit-petrik/Hypha.git
<span class="text-muted">$</span> cd Hypha &amp;&amp; ./install.sh</pre>
        <p class="mt-6 text-[0.95rem] text-ink-quiet">Ubuntu 26.04 on amd64 or arm64. macOS 14.4 or later for development.</p>
      </div>

      <nav class="col-span-6 md:col-span-2 md:col-start-8" aria-label="Links">
        <p class="label">Read</p>
        <ul class="mt-5 space-y-2" role="list">
          <li><a href="https://github.com/sdig-vit-petrik/Hypha">Repository</a></li>
          <li><a href="https://github.com/sdig-vit-petrik/Hypha/blob/develop/docs/getting-started.md">Getting started</a></li>
          <li><a href="https://github.com/sdig-vit-petrik/Hypha/blob/develop/docs/architecture.md">Architecture</a></li>
          <li><a href="https://github.com/sdig-vit-petrik/Hypha-playground">Playground</a></li>
        </ul>
      </nav>

      <div class="col-span-6 md:col-span-3 md:col-start-10">
        <p class="label">Licence</p>
        <p class="mt-5 text-ink-soft">Apache 2.0 <VibeSticker class="ml-1 align-middle" :tilt="-3" tone="amber">always use protection 🍆</VibeSticker></p>
        <p class="mt-8"><VibeSticker :tilt="3">made with shared memory, not shared trauma</VibeSticker></p>
        <p class="label mt-6 text-muted">psst: type 67</p>
      </div>

      <p class="col-span-12 mt-10 text-[clamp(3.5rem,14vw,12rem)] display leading-[0.8] font-[320] tracking-[-0.035em] text-raised select-none" aria-hidden="true">
        hypha
      </p>
    </div>
  </footer>
</template>
