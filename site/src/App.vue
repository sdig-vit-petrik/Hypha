<script setup>
import { onBeforeUnmount, onMounted } from 'vue'
import SiteHeader from './components/SiteHeader.vue'
import HeroSection from './components/HeroSection.vue'
import LidarSection from './components/LidarSection.vue'
import ReadingsSection from './components/ReadingsSection.vue'
import EvidenceSection from './components/EvidenceSection.vue'
import CodeSection from './components/CodeSection.vue'
import PortsSection from './components/PortsSection.vue'
import ScopeSection from './components/ScopeSection.vue'
import SiteColophon from './components/SiteColophon.vue'
import SectionRail from './components/SectionRail.vue'

// The easter egg: the keys 6 then 7 set .six-seven on <html> for the length of the wobble.
let last = ''
let timer
function onKey(event) {
  if (event.target.closest?.('input, textarea')) return
  if (last === '6' && event.key === '7') {
    const root = document.documentElement
    root.classList.remove('six-seven')
    void root.offsetWidth
    root.classList.add('six-seven')
    clearTimeout(timer)
    timer = setTimeout(() => root.classList.remove('six-seven'), 1900)
  }
  last = event.key
}
onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey)
  clearTimeout(timer)
})
</script>

<template>
  <div>
    <SiteHeader />
    <SectionRail />
    <main>
      <HeroSection />
      <LidarSection />
      <ReadingsSection />
      <EvidenceSection />
      <CodeSection />
      <PortsSection />
      <ScopeSection />
    </main>
    <SiteColophon />
  </div>
</template>
