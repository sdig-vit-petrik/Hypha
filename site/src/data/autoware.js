// The Autoware comparison of the playground: series 20261211T224807Z of
// compare/autoware (results.json, medians of the valid runs). Copy new figures from a
// new series' results.json and update `series` with them.

export const series = {
  id: '20261211T224807Z',
  hyphaCommit: '611c1527',
  playgroundCommit: 'f58deaf0',
  host: 'Apple M1 Pro, aarch64 Linux in an OrbStack VM',
  stackCpus: 'CPUs 2 to 7 for the stack, 8 and 9 for the player',
  runs: 36,
  invalid: 9,
  validPerLayout: 9,
  clockHz: 100,
  ros2: 'ROS 2 Humble, Cyclone DDS',
  autoware: 'autoware_core 1.10.0, autoware_universe 0.53.2',
  url: 'https://github.com/sdig-vit-petrik/Hypha-playground/tree/main/compare/autoware',
}

export const layouts = [
  { key: 'hypha', name: 'Hypha', note: '12 processes' },
  { key: 'composable', name: 'ROS 2, composable', note: 'perception in one container, intra-process' },
  { key: 'multiprocess', name: 'ROS 2, multiprocess', note: '12 processes' },
]

// Lower is better for every metric here.
export const metrics = [
  {
    name: 'CPU time',
    unit: 'seconds of CPU for the whole stack over the drive',
    values: { hypha: 12.48, composable: 16.52, multiprocess: 16.25 },
    digits: 1,
    verdict: 'about a quarter less CPU',
  },
  {
    name: 'Memory',
    unit: 'MiB, proportional set size of the nodes, mean',
    values: { hypha: 102.3, composable: 182.0, multiprocess: 169.5 },
    digits: 0,
    verdict: '40 to 44 % less memory',
  },
  {
    name: 'Context switches',
    unit: 'per second, all nodes',
    values: { hypha: 1473, composable: 7362, multiprocess: 9501 },
    digits: 0,
    verdict: '5 to 6 times fewer',
  },
  {
    name: 'Threads',
    unit: 'at most, all nodes',
    values: { hypha: 12, composable: 104, multiprocess: 149 },
    digits: 0,
    verdict: 'one thread per node',
  },
  {
    name: 'Time to ready',
    unit: 'seconds from launch until every node is ready',
    values: { hypha: 0.27, composable: 1.27, multiprocess: 0.95 },
    digits: 2,
    verdict: '3.5 to 4.7 times sooner',
  },
]

// Equal work: what every layout produced from the same drive.
export const equalWork = {
  trackingFrames: 360,
  tracksPerFrame: 174,
  ekfAgreementMedianCm: 2.2,
  ekfAgreementP95Cm: 5.8,
}

// The EKF pose of each run against the first run of its own layout.
export const repeatability = {
  hypha: { medianMm: 0.03, p95Mm: 0.22 },
  composable: { medianMm: 5.2, p95Mm: 30.4 },
  multiprocess: { medianMm: 3.0, p95Mm: 20.7 },
}
