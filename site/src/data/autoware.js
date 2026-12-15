// The Autoware comparison of the playground: series 20261212T201922Z of
// compare/autoware (results.json, medians of the valid runs). Copy new figures from a
// new series' results.json and update `series` with them.

export const series = {
  id: '20261212T201922Z',
  hyphaCommit: '611c1527',
  playgroundCommit: '513c62a5',
  host: 'Apple M1 Pro, aarch64 Linux in an OrbStack VM',
  stackCpus: 'CPUs 2 to 7 for the stack, 8 and 9 for the player',
  holdCpus: 'CPUs 0 and 1',
  runs: 46,
  invalid: 12,
  valid: { hypha: 12, composable: 11, multiprocess: 11 },
  clockHz: 100,
  ros2: 'ROS 2 Humble, Cyclone DDS',
  autoware: 'autoware_core 1.10.0, autoware_universe 0.53.2',
  url: 'https://github.com/sdig-vit-petrik/Hypha-playground/tree/main/compare/autoware',
}

export const layouts = [
  { key: 'hypha', name: 'Hypha', note: '12 processes' },
  { key: 'composable', name: 'ROS 2, composable', note: '7 processes: perception in one container, intra-process' },
  { key: 'multiprocess', name: 'ROS 2, multiprocess', note: '12 processes' },
]

// Lower is better for every metric here.
export const metrics = [
  {
    name: 'CPU time',
    unit: 'seconds of CPU for the whole stack over the drive',
    values: { hypha: 7.37, composable: 10.74, multiprocess: 12.88 },
    digits: 1,
    verdict: 'about a third less CPU',
  },
  {
    name: 'Memory',
    unit: 'MiB, proportional set size of the nodes, mean',
    values: { hypha: 101.2, composable: 180.0, multiprocess: 169.2 },
    digits: 0,
    verdict: '40 to 44 % less memory',
  },
  {
    name: 'Context switches',
    unit: 'per second, all nodes',
    values: { hypha: 1553, composable: 8502, multiprocess: 10490 },
    digits: 0,
    verdict: '5 to 7 times fewer',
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
    values: { hypha: 0.27, composable: 1.21, multiprocess: 0.96 },
    digits: 2,
    verdict: '3.6 to 4.5 times sooner',
  },
]

// Equal work: what every layout produced from the same drive.
export const equalWork = {
  trackingFrames: 360,
  tracksPerFrame: 174,
  ekfAgreementMedianCm: 2.0,
  ekfAgreementP95Cm: 5.5,
}

// Every tracked object of every frame, matched to the nearest object of the same frame
// within 1 m: Hypha against each valid ROS 2 run, and ROS 2 runs against each other.
export const objectMatch = {
  hyphaVsRos2Pct: 91.7,
  ros2VsRos2Pct: 91.9,
  objectsPerRun: 60700,
}

// The EKF pose of each run against the first run of its own layout.
export const repeatability = {
  hypha: { medianMm: 0.04, p95Mm: 0.19 },
  composable: { medianMm: 3.7, p95Mm: 25.4 },
  multiprocess: { medianMm: 3.6, p95Mm: 23.7 },
}
