<script setup>
import MyceliumThread from './MyceliumThread.vue'
import VibeSticker from './VibeSticker.vue'
</script>

<template>
  <section id="top" class="snap-section relative flex flex-col overflow-hidden pt-16" aria-labelledby="hero-title">
    <div class="pointer-events-none absolute inset-x-0 top-[18%] h-[46%] opacity-90 md:left-[22%]">
      <MyceliumThread />
    </div>

    <div class="page grid-12 relative w-full mt-[12vh] gap-y-3">
      <p class="label col-span-12 md:col-span-5">Shared-memory middleware · C++23 · one host</p>
      <p class="col-span-12 md:col-span-4 md:col-start-9 md:text-right">
        <VibeSticker :tilt="3">roscore? we don't know her</VibeSticker>
      </p>
    </div>

    <div class="page grid-12 relative w-full mt-auto gap-y-10 pb-[10vh]">
      <h1
        id="hero-title"
        class="animate-rise col-span-12 text-[clamp(2.7rem,7vw,6.4rem)] leading-[1.02] font-[480] tracking-[-0.022em] lg:col-span-10"
      >
        A quiet data plane<br />
        <em class="font-[340] text-ink-quiet not-italic">for robots.</em>
        <VibeSticker class="ml-3 align-middle" :tilt="-4" tone="moss">it's giving zero-copy ✨</VibeSticker>
      </h1>

      <div
        class="animate-rise col-span-12 md:col-span-6 md:col-start-6 lg:col-span-5 lg:col-start-7"
        style="animation-delay: 0.25s"
      >
        <p class="prose-calm">
          Hypha replaces the local ROS data plane of a robot. Nodes on one host share memory
          directly. There is no master, no broker and no discovery to keep alive. Every input
          has a freshness rule.
        </p>
        <p class="mt-5"><VibeSticker :tilt="-2" tone="amber">no master. no safe word needed 😏</VibeSticker></p>
        <p class="mt-8 flex flex-wrap gap-x-8 gap-y-3 text-[1.05rem]">
          <a href="#evidence">Read the measurements ↓</a>
          <a href="https://github.com/sdig-vit-petrik/Hypha">The source on GitHub ↗</a>
        </p>
      </div>
    </div>
  </section>
</template>
