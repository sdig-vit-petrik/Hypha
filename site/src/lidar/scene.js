// A street seen by a spinning lidar on a car: the world, its motion and the ray casting.
// No drawing here (view.js draws it). Units are metres and seconds, in the car's frame:
// x to the right, y backwards (the car drives towards -y), z up from the road.

export const TURN_S = 1.25 // one revolution, slowed down (a real sensor turns 10 times a second)
export const RANGE = 34
export const SENSOR_Z = 1.9
const RES = Math.PI / 300 // 0.6 degrees between azimuths
// The elevations of the 16 channels, in degrees: most look down at the road.
const CHANNELS = [-24, -20, -17, -14, -12, -10, -8.5, -7, -5.8, -4.6, -3.5, -2.5, -1.5, 0, 2, 4]
  .map((d) => Math.tan((d * Math.PI) / 180))
const LANE = 3.5
const EGO_SPEED = 11
const SPAN = 48 // objects live within ±SPAN of the car, then come round again
const CAPACITY = 16000

export const KIND = { ground: 0, object: 1, building: 2 }

const rand = (a, b) => a + Math.random() * (b - a)

export function createScene() {
  let nextId = 1
  const boxes = [] // axis-aligned boxes: { cx, cy, hx, hy, hz, vy, kind, id, seenAt }
  const discs = [] // upright cylinders: { cx, cy, r, hz, vy, kind, id, seenAt }

  for (const side of [-1, 1]) {
    for (let y = -SPAN; y < SPAN;) {
      const h = rand(7, 18)
      const w = rand(4, 8)
      boxes.push({ cx: side * (10.5 + w / 2), cy: y + h / 2, hx: w / 2, hy: h / 2, hz: rand(5, 13), vy: EGO_SPEED, kind: 'building', side })
      y += h + rand(2.5, 6)
    }
    for (let y = -SPAN; y < SPAN; y += rand(8, 12)) {
      discs.push({ cx: side * 8, cy: y, r: rand(0.6, 0.9), hz: rand(3.5, 5.5), vy: EGO_SPEED, kind: 'tree' })
    }
    for (let i = 0; i < 2; i++) {
      discs.push({ cx: side * rand(8.8, 9.4), cy: rand(-SPAN, SPAN), r: 0.32, hz: 1.8, vy: EGO_SPEED + rand(-1.3, 1.3), kind: 'person', id: nextId++, seenAt: -1 })
    }
  }
  const car = (laneX, cy, speed) => ({
    cx: laneX, cy, hx: 0.95, hy: 2.25, hz: rand(1.45, 1.9), kind: 'car', id: nextId++, seenAt: -1,
    vy: laneX < 0 ? EGO_SPEED + speed : EGO_SPEED - speed,
  })
  boxes.push(car(0, -13, 11.4), car(LANE, -6, 13.5), car(LANE, 18, 9), car(-LANE, -30, 10), car(-LANE, 8, 12))

  const points = {
    x: new Float32Array(CAPACITY), y: new Float32Array(CAPACITY), z: new Float32Array(CAPACITY),
    born: new Float32Array(CAPACITY), kind: new Uint8Array(CAPACITY),
    next: 0, size: 0, capacity: CAPACITY,
  }
  const push = (x, y, z, born, kind) => {
    const i = points.next
    points.x[i] = x; points.y[i] = y; points.z[i] = z; points.born[i] = born; points.kind[i] = kind
    points.next = (i + 1) % CAPACITY
    points.size = Math.min(points.size + 1, CAPACITY)
  }

  // Objects that left the view come round again; a car or a person comes back as a new track.
  function recycle(o) {
    if (o.cy - (o.hy ?? o.r) <= SPAN && o.cy + (o.hy ?? o.r) >= -SPAN) return
    const goingDown = o.cy > 0
    if (o.kind === 'building') {
      const top = Math.min(...boxes.filter((b) => b.side === o.side).map((b) => b.cy - b.hy))
      o.hy = rand(3.5, 9)
      o.hz = rand(5, 13)
      o.cy = top - rand(2.5, 6) - o.hy
      return
    }
    o.cy = goingDown ? -SPAN - rand(0, 18) : SPAN + rand(0, 18)
    if (o.id) { o.id = nextId++; o.seenAt = -1 }
    if (o.kind === 'car' && o.cx !== 0) o.vy = o.cx < 0 ? EGO_SPEED + rand(9, 14) : EGO_SPEED - rand(8, 14)
  }

  function step(dt) {
    for (const o of boxes) { o.cy += o.vy * dt; recycle(o) }
    for (const o of discs) { o.cy += o.vy * dt; recycle(o) }
    // The car in front keeps a gap: it eases back towards 13 m ahead.
    const lead = boxes.find((b) => b.kind === 'car' && b.cx === 0)
    lead.vy = (-13 - lead.cy) * 0.4
    // Returns from objects stay where they hit the world, which moves past the car. The ground
    // rings stay with the car: each channel meets the road at the same distance every turn.
    for (let i = 0; i < points.size; i++) if (points.kind[i] !== KIND.ground) points.y[i] += EGO_SPEED * dt
  }

  // Where a horizontal ray enters and leaves a box or a cylinder; null if it misses.
  function rayBox(dx, dy, b) {
    let near = -Infinity
    let far = Infinity
    for (const [d, c, h] of [[dx, b.cx, b.hx], [dy, b.cy, b.hy]]) {
      if (Math.abs(d) < 1e-9) {
        if (c - h > 0 || c + h < 0) return null
        continue
      }
      let t1 = (c - h) / d
      let t2 = (c + h) / d
      if (t1 > t2) [t1, t2] = [t2, t1]
      near = Math.max(near, t1)
      far = Math.min(far, t2)
    }
    return near <= far && near > 0 ? near : null
  }
  function rayDisc(dx, dy, c) {
    const b = dx * c.cx + dy * c.cy
    const disc = b * b - (c.cx * c.cx + c.cy * c.cy - c.r * c.r)
    if (disc < 0) return null
    const t = b - Math.sqrt(disc)
    return t > 0 ? t : null
  }

  // Cast every channel at each azimuth between two angles; returns how many points they made.
  function sweep(from, to, now) {
    let made = 0
    for (let a = from; a < to; a += RES) {
      const dx = Math.cos(a)
      const dy = Math.sin(a)
      const hits = []
      for (const b of boxes) { const t = rayBox(dx, dy, b); if (t !== null && t < RANGE) hits.push([t, b]) }
      for (const c of discs) { const t = rayDisc(dx, dy, c); if (t !== null && t < RANGE) hits.push([t, c]) }
      hits.sort((p, q) => p[0] - q[0])
      for (const slope of CHANNELS) {
        const ground = slope < 0 ? SENSOR_Z / -slope : Infinity
        let done = false
        for (const [t, o] of hits) {
          if (t >= ground) break
          const z = SENSOR_Z + t * slope
          if (z < 0 || z > o.hz) continue // the beam passes over it
          const j = t + rand(-0.04, 0.04)
          push(dx * j, dy * j, z, now, o.kind === 'building' || o.kind === 'tree' ? KIND.building : KIND.object)
          if (o.id) o.seenAt = now
          made++
          done = true
          break
        }
        if (!done && ground < RANGE) {
          const j = ground + rand(-0.05, 0.05)
          push(dx * j, dy * j, 0, now, KIND.ground)
          made++
        }
      }
    }
    return made
  }

  // Cars and people seen within the last turn: what the tracker would report.
  const tracks = (now) => [...boxes, ...discs].filter((o) => o.id && o.seenAt >= 0 && now - o.seenAt < TURN_S)

  return { boxes, discs, points, step, sweep, tracks, egoSpeed: EGO_SPEED }
}
