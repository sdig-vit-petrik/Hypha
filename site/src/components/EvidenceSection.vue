<script setup>
import { onBeforeUnmount, onMounted, ref } from 'vue'
import SectionMark from './SectionMark.vue'
import MetricRow from './MetricRow.vue'
import VibeSticker from './VibeSticker.vue'
import { equalWork, layouts, metrics, objectMatch, repeatability, series } from '../data/autoware.js'

const chart = ref(null)
const shown = ref(false)
let observer

onMounted(() => {
  if (!('IntersectionObserver' in window)) {
    shown.value = true
    return
  }
  observer = new IntersectionObserver(
    ([entry]) => {
      if (entry.isIntersecting) {
        shown.value = true
        observer.disconnect()
      }
    },
    { rootMargin: '0px 0px -20% 0px' },
  )
  observer.observe(chart.value)
})
onBeforeUnmount(() => observer?.disconnect())

const swatch = { hypha: 'bg-moss', composable: 'bg-ink-quiet/70', multiprocess: 'bg-muted/70' }
const format = new Intl.NumberFormat('en-US')

// The margin notes of the chart, by metric name. Decoration only: the facts are in the data.
const stickers = {
  'CPU time': 'ate. left no crumbs.',
  Memory: 'lives rent-free in 101 MiB',
  'Context switches': '6–7× vs multiprocess 🤲',
  Threads: 'one thread per node, no cap',
  'Time to ready': 'up fast, lasts the whole drive 😮‍💨',
}
</script>

<template>
  <section id="evidence" class="snap-section bg-surface/40 py-[clamp(7rem,18vh,13rem)]">
    <div class="page grid-12 gap-y-12">
      <div v-reveal class="col-span-12">
        <SectionMark number="03" title="Evidence" />
      </div>

      <h2 v-reveal="80" class="col-span-12 text-[clamp(2.2rem,4.8vw,4.2rem)] leading-[1.02] tracking-[-0.02em] lg:col-span-8">
        Autoware, measured twice.
        <VibeSticker class="ml-2 align-middle text-base" :tilt="-3" tone="amber">receipts 🧾</VibeSticker>
      </h2>

      <div v-reveal="200" class="prose-calm col-span-12 md:col-span-7 md:col-start-6 lg:col-span-6 lg:col-start-7">
        <p>
          Twelve Autoware nodes, perception to tracks and GNSS to a fused pose, run on Hypha and
          on {{ series.ros2 }}. Both sides build the same upstream commits
          ({{ series.autoware }}), play the same recorded drive and follow the same
          {{ series.clockHz }} Hz clock.
        </p>
        <p>
          ROS 2 runs twice: once with every perception node in one container and intra-process
          transport, its strongest setup, and once with a process per node, as Hypha does.
        </p>
        <p>
          Hypha keeps every node in a process of its own, isolated from the others. It still uses
          less than ROS 2 with six nodes shared in one process.
        </p>
      </div>

      <!-- The chart -->
      <div ref="chart" v-reveal class="col-span-12 mt-10">
        <ul class="mb-6 flex flex-wrap gap-x-9 gap-y-2" role="list" aria-label="Legend">
          <li v-for="layout in layouts" :key="layout.key" class="flex items-center gap-3">
            <span class="h-1 w-6" :class="swatch[layout.key]" aria-hidden="true" />
            <span class="text-[0.95rem]" :class="layout.key === 'hypha' ? 'text-ink' : 'text-ink-quiet'">{{ layout.name }}</span>
          </li>
          <li class="label ml-auto self-center">lower is better</li>
        </ul>
        <MetricRow v-for="(metric, i) in metrics" :key="metric.name" :metric="metric" :shown="shown" :delay="i * 140" :sticker="stickers[metric.name]" />
        <p class="border-t border-line pt-6 text-[0.95rem] leading-relaxed text-ink-quiet">
          Equal work on every side: {{ equalWork.trackingFrames }} tracking frames with a median of
          {{ equalWork.tracksPerFrame }} tracks each. The fused poses of Hypha and ROS 2 agree to
          {{ equalWork.ekfAgreementMedianCm }} cm at the median and {{ equalWork.ekfAgreementP95Cm }} cm at the 95th percentile.
          Each of the about {{ format.format(objectMatch.objectsPerRun) }} tracked objects of a run was compared too:
          {{ objectMatch.hyphaVsRos2Pct }} % of Hypha's objects have a ROS 2 object within 1 m in the same frame,
          as many as between two runs of ROS 2 ({{ objectMatch.ros2VsRos2Pct }} %).
        </p>
      </div>

      <!-- The pull figure: repeatability -->
      <figure v-reveal class="col-span-12 mt-[clamp(5rem,14vh,10rem)] grid-12 gap-y-8">
        <p class="col-span-12 md:col-span-6">
          <span class="display tabular block text-[clamp(4.5rem,13vw,10.5rem)] leading-[0.9] font-[380] tracking-[-0.035em] text-moss">
            {{ repeatability.hypha.medianMm }}<span class="ml-2 text-[0.32em] tracking-normal text-ink-quiet">mm</span>
          </span>
        </p>
        <figcaption class="col-span-12 self-end md:col-span-5 md:col-start-8">
          <VibeSticker class="mb-5" :tilt="-2" tone="moss">understood the assignment</VibeSticker>
          <p class="display text-[clamp(1.4rem,2.2vw,1.85rem)] leading-[1.22] tracking-[-0.02em]">The same drive, played again, gives the same answer.</p>
          <p class="mt-5 leading-[1.65] text-ink-soft">
            The fused pose of each run, against the first run of its own setup. Median distance
            {{ repeatability.hypha.medianMm }} mm on Hypha, {{ repeatability.composable.medianMm }} mm and
            {{ repeatability.multiprocess.medianMm }} mm on ROS 2. At the 95th percentile:
            {{ repeatability.hypha.p95Mm }} mm against {{ repeatability.composable.p95Mm }} mm and
            {{ repeatability.multiprocess.p95Mm }} mm.
          </p>
        </figcaption>
      </figure>

      <!-- Method -->
      <aside v-reveal class="col-span-12 mt-[clamp(4rem,10vh,7rem)] grid-12 gap-y-6 border-t border-line pt-10" aria-labelledby="method">
        <h3 id="method" class="label col-span-12 md:col-span-3">How it was measured</h3>
        <ol class="col-span-12 list-decimal space-y-3 pl-5 text-[0.95rem] leading-relaxed text-ink-quiet marker:font-mono marker:text-muted md:col-span-7 md:col-start-5">
          <li>{{ series.host }}; {{ series.stackCpus }}. The page cache is dropped before every run.</li>
          <li>
            Busy loops on {{ series.holdCpus }} of the VM keep macOS running it on performance cores. Without them
            the stack's short bursts land on efficiency cores and every figure rises, Hypha's the most.
          </li>
          <li>
            {{ series.runs }} runs in alternating order; {{ series.invalid }} are invalid and left out of the medians
            but listed in the report. All {{ series.valid.hypha }} Hypha runs are valid. The invalid runs are ROS 2
            runs whose EKF lost its pose at the start and which then gave no tracking output. The cause is not found
            yet; the first suspect is the comparison's own node that gives the EKF its first pose, not ROS 2.
            {{ series.valid.composable }} and {{ series.valid.multiprocess }} valid ROS 2 runs remain.
          </li>
          <li>
            The stack is light: about a fifth of one core. Hypha saves on passing messages between the nodes, not on
            the algorithms. In a stack where heavy computation such as camera detection dominates, the same saving
            is a smaller share of the whole.
          </li>
          <li>ROS 2 runs Cyclone DDS without its shared-memory transport. Latency is not measured.</li>
          <li>CPU and memory cover the nodes only. The launcher, the player and the recorder are reported apart.</li>
          <li>These are numbers of a laptop, not of the target, an aarch64 Linux computer. <VibeSticker class="ml-1" :tilt="1" tone="sky">fr, we checked</VibeSticker></li>
          <li>
            Series {{ series.id }}, Hypha {{ series.hyphaCommit }}, playground {{ series.playgroundCommit }}.
            <a :href="series.url">The scripts and the report ↗</a>
          </li>
        </ol>
      </aside>

      <details class="col-span-12 md:col-span-7 md:col-start-5">
        <summary class="label cursor-pointer select-none hover:text-ink">The figures as a table</summary>
        <div class="mt-6 overflow-x-auto">
          <table class="tabular w-full min-w-[32rem] text-left text-[0.92rem]">
            <thead class="text-ink-quiet">
              <tr class="border-b border-line">
                <th scope="col" class="py-2 pr-4 font-normal">Metric</th>
                <th v-for="layout in layouts" :key="layout.key" scope="col" class="py-2 pr-4 text-right font-normal">{{ layout.name }}</th>
              </tr>
            </thead>
            <tbody class="font-mono">
              <tr v-for="metric in metrics" :key="metric.name" class="border-b border-line/60">
                <th scope="row" class="py-2 pr-4 font-normal">{{ metric.name }}</th>
                <td v-for="layout in layouts" :key="layout.key" class="py-2 pr-4 text-right" :class="layout.key === 'hypha' ? 'text-moss' : 'text-ink-soft'">
                  {{ format.format(metric.values[layout.key]) }}
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </details>
    </div>
  </section>
</template>
