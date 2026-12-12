<script setup>
import { onBeforeUnmount, onMounted, ref } from 'vue'
import SectionMark from './SectionMark.vue'
import VibeSticker from './VibeSticker.vue'
import { TURN_S, createScene } from '../lidar/scene.js'

// The chain each cloud goes through: the perception of the Autoware stack measured below.
const stages = [
  { name: 'Lidar driver', note: 'one cloud per turn' },
  { name: 'Crop box', note: 'drops the car itself' },
  { name: 'Ground filter', note: 'removes the road' },
  { name: 'Clustering', note: 'finds the objects' },
  { name: 'Tracker', note: 'follows them, with ids' },
]
const STAGE_S = 0.16 // the walk down the chain, slowed down to be seen

const canvas = ref(null)
const activeStage = ref(-1)
const turn = ref(0)
const lastCloud = ref(0)
const trackCount = ref(0)

const scene = createScene()
const failed = ref(false)
let view
let angle = 0
let now = 0
let cloudPoints = 0
let cloudAt = -10
let last = 0
let frame = 0
let visible = false
let reduced = false
let resizer
let watcher
let themeWatch

function readColors() {
  const css = getComputedStyle(document.documentElement)
  const get = (name) => css.getPropertyValue(name).trim()
  return {
    ink: get('--color-ink'), quiet: get('--color-ink-quiet'), muted: get('--color-muted'),
    moss: get('--color-moss'), violet: get('--color-violet'), sky: get('--color-sky'), night: get('--color-night'),
    dark: document.documentElement.dataset.theme !== 'light',
  }
}

// One simulation step: move the world, sweep the beam, close a cloud at each full turn.
function advance(dt) {
  now += dt
  scene.step(dt)
  const next = angle + (dt / TURN_S) * Math.PI * 2
  cloudPoints += scene.sweep(angle, next, now)
  angle = next
  if (angle >= Math.PI * 2) {
    angle -= Math.PI * 2
    cloudAt = now
    turn.value++
    lastCloud.value = cloudPoints
    trackCount.value = scene.tracks(now).length
    cloudPoints = 0
  }
  const k = Math.floor((now - cloudAt) / STAGE_S)
  activeStage.value = k >= 0 && k < stages.length ? k : -1
}

const draw = () => view?.render(now, angle)

function resize() {
  const rect = canvas.value.getBoundingClientRect()
  view?.resize(rect.width, rect.height)
  draw()
}

function loop(t) {
  frame = 0
  if (!visible || document.hidden) return
  const dt = last ? Math.min((t - last) / 1000, 0.05) : 1 / 60
  last = t
  advance(dt)
  draw()
  frame = requestAnimationFrame(loop)
}
function start() {
  if (reduced || frame || !view) return
  last = 0
  frame = requestAnimationFrame(loop)
}

onMounted(async () => {
  reduced = matchMedia('(prefers-reduced-motion: reduce)').matches
  // One full turn ahead of time, so the first frame already shows a scene.
  for (let i = 0; i < 80; i++) advance(1 / 60)
  try {
    const { createView } = await import('../lidar/view.js')
    view = createView(canvas.value, scene)
  } catch {
    failed.value = true
    return
  }
  view.setColors(readColors())
  resizer = new ResizeObserver(resize)
  resizer.observe(canvas.value)
  watcher = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting
    if (visible) start()
  })
  watcher.observe(canvas.value)
  document.addEventListener('visibilitychange', start)
  themeWatch = new MutationObserver(() => { view.setColors(readColors()); draw() })
  themeWatch.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })
})
onBeforeUnmount(() => {
  cancelAnimationFrame(frame)
  resizer?.disconnect()
  watcher?.disconnect()
  themeWatch?.disconnect()
  document.removeEventListener('visibilitychange', start)
  view?.dispose()
})

const format = new Intl.NumberFormat('en-US')
</script>

<template>
  <section id="purpose" class="snap-section page grid-12 content-center gap-y-10 py-[clamp(6rem,14vh,10rem)]">
    <div v-reveal class="col-span-12">
      <SectionMark number="01" title="What it is for" />
    </div>

    <figure v-reveal="80" class="relative col-span-12 lg:col-span-8">
      <canvas
        ref="canvas"
        class="block aspect-[4/3] max-h-[72svh] w-full rounded-[1.25rem] border border-line bg-surface/40"
        role="img"
        aria-label="A car driving down a street, seen from behind and above. Its lidar sweeps around it; the returns light up the road in rings and outline buildings, trees, cars and people, and each car and person the tracker follows gets a box."
      />
      <p v-if="failed" class="absolute inset-0 grid place-items-center p-8 text-center text-ink-quiet">This browser has no WebGL, so the animation is off.</p>
      <figcaption class="mt-4 flex flex-wrap items-center justify-between gap-3">
        <span class="label tabular">turn {{ format.format(turn) }} · {{ format.format(lastCloud) }} points · {{ trackCount }} tracks</span>
        <span class="text-[0.85rem] text-ink-quiet">An illustration, slowed down. Not a recording.</span>
      </figcaption>
      <span class="absolute -top-3 right-6"><VibeSticker :tilt="4" tone="moss">pov: you're a point cloud</VibeSticker></span>
    </figure>

    <div v-reveal="220" class="col-span-12 self-center lg:col-span-4">
      <h2 class="text-[clamp(1.9rem,3vw,2.6rem)] leading-[1.08] tracking-[-0.02em]">
        Sensors in, decisions out.
        <VibeSticker class="ml-1 align-middle text-base" :tilt="3" tone="amber">in. out. no third wheel 😏</VibeSticker>
      </h2>
      <p class="prose-calm mt-6">
        A lidar spins and turns each revolution into a cloud of points. Hypha hands the cloud from
        node to node in shared memory, without a copy and without a broker in between.
      </p>
      <ol class="mt-8 space-y-1" role="list" aria-label="The chain each cloud goes through">
        <li v-for="(stage, i) in stages" :key="stage.name" class="flex items-center gap-4 py-1.5">
          <span
            class="h-2.5 w-2.5 shrink-0 rounded-full border transition-all duration-200"
            :class="activeStage === i ? 'scale-125 border-moss bg-moss' : 'border-muted bg-transparent'"
            aria-hidden="true"
          />
          <span class="font-medium transition-colors duration-200" :class="activeStage === i ? 'text-moss' : 'text-ink'">{{ stage.name }}</span>
          <span class="text-[0.9rem] text-ink-quiet">{{ stage.note }}</span>
        </li>
      </ol>
      <p class="mt-6"><VibeSticker :tilt="-2" tone="sky">no copies were harmed</VibeSticker></p>
    </div>
  </section>
</template>
