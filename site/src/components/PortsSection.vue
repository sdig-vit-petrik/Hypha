<script setup>
import SectionMark from './SectionMark.vue'
import VibeSticker from './VibeSticker.vue'

// The ports of the playground (Hypha-playground/ports), by what they do.
const groups = [
  {
    name: 'Autoware perception',
    ports: ['crop_box_filter', 'ground_filter', 'euclidean_cluster', 'shape_estimation', 'multi_object_tracker',
      'probabilistic_occupancy_grid_map', 'image_projection_based_fusion', 'yolox', 'voxel_downsample',
      'concatenate_and_time_sync', 'detected_object_feature_remover', 'image_transport_decompressor'],
  },
  {
    name: 'Autoware localization',
    ports: ['ekf_localizer', 'gnss_poser', 'gyro_odometer', 'map_projection_loader'],
  },
  {
    name: 'Navigation',
    ports: ['move_base', 'amcl', 'map_server', 'robot_localization', 'robot_state_publisher', 'twist_mux', 'imu_filter_madgwick'],
  },
  {
    name: 'Drivers',
    ports: ['velodyne_driver', 'hesai_lidar', 'livox_hap', 'arena_camera', 'applanix_driver', 'nmea_comms', 'image_proc'],
  },
  {
    name: 'Aerial and tooling',
    ports: ['mrs_controllers', 'mrs_trackers', 'diagnostic_aggregator'],
  },
]
const portCount = groups.reduce((sum, group) => sum + group.ports.length, 0)
</script>

<template>
  <section id="ports" class="snap-section page grid-12 content-center gap-y-12 border-t border-line py-[clamp(7rem,18vh,13rem)]">
    <div v-reveal class="col-span-12">
      <SectionMark number="05" title="Ported, not rewritten" />
    </div>

    <div v-reveal="100" class="col-span-12 md:col-span-4">
      <p class="display text-[clamp(1.6rem,2.6vw,2.2rem)] leading-[1.18] tracking-[-0.02em]">
        Thirty-three upstream packages, their logic kept, their tests carried.
      </p>
      <p class="mt-6 leading-[1.65] text-ink-soft">
        Each port replaces the ROS glue with the Hypha SDK and records the upstream commit it
        came from.
      </p>
      <p class="mt-6"><VibeSticker :tilt="2" tone="violet">body count: {{ portCount }} 🫣</VibeSticker></p>
      <p class="mt-6"><VibeSticker :tilt="-3" tone="amber">real ones port, they don't rewrite</VibeSticker></p>
      <p class="mt-8"><a href="https://github.com/sdig-vit-petrik/Hypha-playground">The playground ↗</a></p>
    </div>

    <div class="col-span-12 grid gap-x-10 gap-y-10 sm:grid-cols-2 md:col-span-7 md:col-start-6 lg:grid-cols-3">
      <div v-for="(group, i) in groups" :key="group.name" v-reveal="200 + i * 110">
        <h3 class="label text-moss">{{ group.name }}</h3>
        <ul class="mt-4 space-y-1.5 font-mono text-[0.8rem] text-ink-quiet" role="list">
          <li v-for="port in group.ports" :key="port">
            <template v-for="(part, i) in port.split('_')" :key="i"><template v-if="i">_<wbr /></template>{{ part }}</template>
          </li>
        </ul>
      </div>
    </div>
  </section>
</template>
