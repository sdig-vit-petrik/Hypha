<script setup>
import SectionMark from './SectionMark.vue'
import VibeSticker from './VibeSticker.vue'

const readings = [
  {
    id: 'decide',
    audience: 'If you decide',
    sticker: 'tl;dr for the meeting',
    lede: 'Fewer moving parts, and the evidence to show for it.',
    points: [
      ['One host, one bus.', 'Nodes share memory directly. Nothing runs between them that can fail on its own.', 'monogamous king 💍'],
      ['Measured, not promised.', 'Autoware runs on Hypha and on ROS 2 from the same upstream code. The numbers below come with the scripts that made them.'],
      ['Real software, ported.', 'More than thirty ROS packages run on Hypha with their upstream tests: perception, localization, navigation and sensor drivers.'],
      ['Evidence beside the code.', 'Requirements, a safety manual and traceability from each requirement to its tests live in the repository.'],
    ],
  },
  {
    id: 'build',
    audience: 'If you build',
    sticker: 'pov: you read the source first',
    lede: 'Plain C++23, a short step function and tests that repeat.',
    points: [
      ['Your messages.', 'Types are generated from ROS 1 .msg and .srv files. A porting guide covers the rest.'],
      ['Cycle nodes.', 'A step runs at a rate or on a trigger. A stale or silent input shows in the step, not in a log later.'],
      ['Record, replay, compare.', 'Replay a recorded run into one node in lockstep. The outputs repeat, so a replay is a regression test.'],
      ['Rust core, C++ SDK.', 'The runtime is Rust, shipped as one shared library behind a C ABI. Your nodes are plain C++23. Rust is needed only to build Hypha itself.', 'boundaries are healthy'],
      ['Tools.', 'hypha topic, top, record, play and launch. Bridges to ROS 1 and Foxglove.'],
    ],
  },
]
</script>

<template>
  <section id="readings" class="snap-section page grid-12 content-center gap-y-14 py-[clamp(7rem,18vh,13rem)]">
    <div v-reveal class="col-span-12">
      <SectionMark number="02" title="Two readings" />
    </div>

    <article
      v-for="(reading, index) in readings"
      v-reveal="120 + index * 180"
      :key="reading.id"
      class="col-span-12 md:col-span-6"
      :class="index === 0 ? 'lg:col-span-5' : 'md:border-l md:border-line md:pl-[clamp(1.5rem,4vw,4rem)] lg:col-span-6 lg:col-start-7'"
      :aria-labelledby="`reading-${reading.id}`"
    >
      <div class="flex flex-wrap items-center gap-x-5 gap-y-3">
        <h2 :id="`reading-${reading.id}`" class="label text-moss">{{ reading.audience }}</h2>
        <VibeSticker :tilt="index === 0 ? -2 : 2" :tone="index === 0 ? 'amber' : 'sky'">{{ reading.sticker }}</VibeSticker>
      </div>
      <p class="display mt-6 text-[clamp(1.6rem,2.6vw,2.2rem)] leading-[1.18] tracking-[-0.02em]">{{ reading.lede }}</p>
      <dl class="mt-12 space-y-8">
        <div v-for="[term, text, sticker] in reading.points" :key="term" class="grid gap-1 sm:grid-cols-[11rem_1fr] sm:gap-6">
          <dt class="font-semibold text-ink">{{ term }}</dt>
          <dd class="leading-[1.65] text-ink-soft">
            {{ text }}
            <VibeSticker v-if="sticker" class="ml-1 align-middle" :tilt="-2" tone="moss">{{ sticker }}</VibeSticker>
          </dd>
        </div>
      </dl>
    </article>
  </section>
</template>
