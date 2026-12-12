<script setup>
import SiteHeader from './components/SiteHeader.vue'
import HeroSection from './components/HeroSection.vue'
import ReadingsSection from './components/ReadingsSection.vue'
import EvidenceSection from './components/EvidenceSection.vue'
import CodeSection from './components/CodeSection.vue'
import PortsSection from './components/PortsSection.vue'
import ScopeSection from './components/ScopeSection.vue'
import SiteColophon from './components/SiteColophon.vue'
</script>

<template>
  <div id="top">
    <SiteHeader />
    <main>
      <HeroSection />
      <ReadingsSection />
      <EvidenceSection />
      <CodeSection />
      <PortsSection />
      <ScopeSection />
    </main>
    <SiteColophon />
  </div>
</template>
