// Draws the lidar scene (scene.js) in 3D with three.js: the returns as fading points, the
// car, the beam, the road and a box for each track, seen by a camera that drifts behind
// the car. Loaded on demand, so three.js stays out of the first page load.
import {
  AdditiveBlending, BoxGeometry, BufferAttribute, BufferGeometry, Color, CylinderGeometry, EdgesGeometry,
  Group, LineBasicMaterial, LineDashedMaterial, LineSegments, Line, Mesh, MeshBasicMaterial,
  NormalBlending, PerspectiveCamera, Points, Scene, ShaderMaterial, Vector3, WebGLRenderer,
} from 'three'
import { RANGE, SENSOR_Z, TURN_S } from './scene.js'

const TRACK_POOL = 24

// scene.js is x right, y backwards, z up; three.js is x right, y up, z backwards.
const at = (x, y, z) => new Vector3(x, z, y)

export function createView(canvas, scene) {
  const renderer = new WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: 'low-power' })
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2))
  const world = new Scene()
  const camera = new PerspectiveCamera(42, 1, 0.5, 200)

  // The returns: one point per return, coloured by kind, fading over one turn.
  const cap = scene.points.capacity
  const positions = new Float32Array(cap * 3)
  const born = new Float32Array(cap)
  const kind = new Float32Array(cap)
  const cloud = new BufferGeometry()
  cloud.setAttribute('position', new BufferAttribute(positions, 3))
  cloud.setAttribute('born', new BufferAttribute(born, 1))
  cloud.setAttribute('kind', new BufferAttribute(kind, 1))
  const pointMaterial = new ShaderMaterial({
    transparent: true,
    depthWrite: false,
    uniforms: {
      now: { value: 0 }, turn: { value: TURN_S }, scale: { value: 1 }, groundAlpha: { value: 0.85 }, grow: { value: 1 },
      cGround: { value: new Color() }, cObject: { value: new Color() }, cBuilding: { value: new Color() },
    },
    vertexShader: /* glsl */ `
      attribute float born;
      attribute float kind;
      uniform float now, turn, scale, groundAlpha, grow;
      uniform vec3 cGround, cObject, cBuilding;
      varying vec3 vColor;
      varying float vAlpha;
      void main() {
        float age = (now - born) / turn;
        vAlpha = (age < 0.0 || age > 1.0) ? 0.0 : (1.0 - age * age) * (kind < 0.5 ? groundAlpha : 1.0);
        vColor = kind < 0.5 ? cGround : (kind < 1.5 ? cObject : cBuilding);
        vec4 mv = modelViewMatrix * vec4(position, 1.0);
        gl_PointSize = clamp(grow * scale * 3.6 / -mv.z * 10.0, 1.5, 6.5);
        gl_Position = projectionMatrix * mv;
      }`,
    fragmentShader: /* glsl */ `
      varying vec3 vColor;
      varying float vAlpha;
      void main() {
        if (length(gl_PointCoord - 0.5) > 0.5 || vAlpha <= 0.0) discard;
        gl_FragColor = vec4(vColor, vAlpha);
      }`,
  })
  world.add(new Points(cloud, pointMaterial))

  // The road: two edges and two moving lane dashes.
  const lineMaterial = new LineBasicMaterial({ transparent: true, opacity: 0.35 })
  const dashMaterial = new LineDashedMaterial({ dashSize: 3, gapSize: 3, transparent: true, opacity: 0.35 })
  const segment = (x, material) => {
    const g = new BufferGeometry().setFromPoints([at(x, -70, 0.01), at(x, 70, 0.01)])
    const line = new Line(g, material)
    line.computeLineDistances()
    return line
  }
  world.add(segment(-5.25, lineMaterial), segment(5.25, lineMaterial))
  const dashes = new Group()
  dashes.add(segment(-1.75, dashMaterial), segment(1.75, dashMaterial))
  world.add(dashes)

  // The car: a body in outline, the sensor on its roof, and the beam.
  const edgeMaterial = new LineBasicMaterial()
  const body = new Mesh(new BoxGeometry(1.9, 1.5, 4.5), new MeshBasicMaterial({ transparent: true, opacity: 0.85 }))
  body.position.set(0, 0.75, 0)
  const bodyEdges = new LineSegments(new EdgesGeometry(body.geometry), edgeMaterial)
  bodyEdges.position.copy(body.position)
  const sensorMaterial = new MeshBasicMaterial()
  const sensor = new Mesh(new CylinderGeometry(0.28, 0.28, 0.35, 20), sensorMaterial)
  sensor.position.set(0, SENSOR_Z - 0.05, -0.4)
  const beamMaterial = new LineBasicMaterial({ transparent: true, opacity: 0.6 })
  const beam = new Line(new BufferGeometry().setFromPoints([new Vector3(), new Vector3(RANGE, 0, 0)]), beamMaterial)
  beam.position.set(0, SENSOR_Z, -0.4)
  world.add(body, bodyEdges, sensor, beam)

  // The tracks: a pool of box outlines, placed on the cars and people the tracker reports.
  const trackMaterial = new LineBasicMaterial({ transparent: true, opacity: 0.9 })
  const unitBox = new EdgesGeometry(new BoxGeometry(1, 1, 1))
  const pool = Array.from({ length: TRACK_POOL }, () => {
    const box = new LineSegments(unitBox, trackMaterial)
    box.visible = false
    world.add(box)
    return box
  })

  // The palette's hues, pushed to full saturation: the cloud is the brightest thing on the page.
  const vivid = (target, css, dark) => {
    const hsl = {}
    target.set(css).getHSL(hsl)
    target.setHSL(hsl.h, 1, dark ? Math.min(hsl.l + 0.04, 0.72) : 0.5)
  }

  function setColors(c) {
    const { cGround, cObject, cBuilding } = pointMaterial.uniforms
    vivid(cGround.value, c.violet, c.dark)
    vivid(cObject.value, c.moss, c.dark)
    vivid(cBuilding.value, c.sky, c.dark)
    // Overlapping returns glow on the dark page; on paper, additive light would wash out.
    pointMaterial.blending = c.dark ? AdditiveBlending : NormalBlending
    // On paper the points carry no glow, so they are larger and the ground draws at full strength.
    pointMaterial.uniforms.groundAlpha.value = c.dark ? 0.85 : 1
    pointMaterial.uniforms.grow.value = c.dark ? 1 : 1.2
    pointMaterial.needsUpdate = true
    lineMaterial.color.set(c.muted)
    dashMaterial.color.set(c.muted)
    edgeMaterial.color.set(c.ink)
    body.material.color.set(c.night)
    sensorMaterial.color.set(c.moss)
    beamMaterial.color.set(c.moss)
    trackMaterial.color.set(c.violet)
  }

  function resize(width, height) {
    renderer.setSize(width, height, false)
    camera.aspect = width / height
    camera.updateProjectionMatrix()
    pointMaterial.uniforms.scale.value = height / 400
  }

  function render(now, angle) {
    // The returns, copied into the buffers the GPU reads.
    const p = scene.points
    for (let i = 0; i < p.size; i++) {
      positions[i * 3] = p.x[i]
      positions[i * 3 + 1] = p.z[i]
      positions[i * 3 + 2] = p.y[i]
      born[i] = p.born[i]
      kind[i] = p.kind[i]
    }
    cloud.setDrawRange(0, p.size)
    for (const name of ['position', 'born', 'kind']) cloud.getAttribute(name).needsUpdate = true
    pointMaterial.uniforms.now.value = now

    dashes.position.z = (now * scene.egoSpeed) % 6
    beam.rotation.y = -angle

    const tracks = scene.tracks(now)
    pool.forEach((box, i) => {
      const o = tracks[i]
      box.visible = Boolean(o)
      if (!o) return
      const hx = o.hx ?? o.r
      const hy = o.hy ?? o.r
      box.position.set(o.cx, o.hz / 2, o.cy)
      box.scale.set(hx * 2 + 0.4, o.hz + 0.2, hy * 2 + 0.4)
    })

    // The camera drifts round behind the car, slowly.
    const swing = Math.sin(now * 0.12) * 0.55
    camera.position.set(Math.sin(swing) * 19, 11 + Math.sin(now * 0.07) * 1.5, Math.cos(swing) * 19)
    camera.lookAt(0, 0, -7)
    renderer.render(world, camera)
  }

  return { render, resize, setColors, dispose: () => renderer.dispose() }
}
