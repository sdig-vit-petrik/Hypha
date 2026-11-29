import type { CheckKind } from '../types'

/** A shell command recognised as a Rust or C++ check, or null. */
export type Recognised = { name: string; kind: CheckKind; clearsDirty: boolean }

const ENV = /^(?:\w+=\S*\s+)+/
const WRAPPERS = /^(?:timeout\s+\S+\s+|time\s+|nice\s+(?:-n\s*\S+\s+)?|env\s+)+/
const RUST_SUB = /^cargo\s+(?:\+\S+\s+)?(test|nextest|clippy|build|check|miri|fmt|doc|bench|mutants)\b(.*)$/
const CRATES = /(?:-p|--package)[\s=]+(\S+)/g

const clip = (s: string, n = 34) => (s.length > n ? `${s.slice(0, n - 1)}…` : s)

function recogniseOne(raw: string): Recognised | null {
  const seg = raw.trim().replace(ENV, '').replace(WRAPPERS, '').replace(ENV, '')
  const script = /(?:^|\/)(check|test|mutants|format|build)\.sh\b(.*)$/.exec(seg)
  if (script !== null && (seg.startsWith('./') || seg.startsWith('/') || seg.startsWith('scripts/') || /^(?:bash|sh)\s/.test(seg) || seg.startsWith(`${script[1]}.sh`))) {
    const [, which, args = ''] = script
    if (which === 'format') return null
    const a = args.trim()
    if (which === 'build') return { name: clip(`build.sh ${a}`.trim()), kind: 'cxx', clearsDirty: false }
    if (which === 'mutants') return { name: clip(`mutants ${a}`.trim()), kind: 'rust', clearsDirty: false }
    if (which === 'test' && /^rust\b/.test(a)) return { name: 'test.sh rust', kind: 'rust', clearsDirty: true }
    if (which === 'test' && /^(cxx|cpp|c\+\+)\b/.test(a)) return { name: clip(`test.sh ${a}`), kind: 'cxx', clearsDirty: true }
    return { name: clip(`${which}.sh ${a}`.trim()), kind: 'gate', clearsDirty: which === 'test' || a === '' }
  }
  const cargo = RUST_SUB.exec(seg)
  if (cargo !== null) {
    const [, sub = '', rest = ''] = cargo
    const crates = [...rest.matchAll(CRATES)].map(m => m[1])
    const scope = crates.length > 0 ? ` ${crates.join(',')}` : /--workspace|--all\b/.test(rest) ? ' ws' : ''
    const clears = sub === 'test' || sub === 'nextest' || sub === 'clippy' || sub === 'miri'
    // A crate-scoped run leaves the rest of the workspace unchecked.
    return { name: clip(`${sub}${scope}`), kind: 'rust', clearsDirty: clears && crates.length === 0 }
  }
  const ctest = /^ctest\b(.*)$/.exec(seg)
  if (ctest !== null) {
    const filter = /-R\s+(\S+)/.exec(ctest[1] ?? '')
    return { name: clip(`ctest${filter ? ` ${filter[1]}` : ''}`), kind: 'cxx', clearsDirty: filter === null }
  }
  if (/^(?:cmake\s+--build|ninja|make)\b/.test(seg)) return { name: 'cxx build', kind: 'cxx', clearsDirty: false }
  return null
}

/** The first check a command line runs, through `&&`, `;` and pipes. */
export function recognise(command: string): Recognised | null {
  for (const seg of command.split(/&&|\|\||;|\||\n/)) {
    const found = recogniseOne(seg)
    if (found !== null) return found
  }
  return null
}

/** What the output says: test counts, ctest ratio, errors and warnings. */
export function summarise(out: string): { summary?: string; hasFailures: boolean } {
  const parts: string[] = []
  let hasFailures = false

  // The repository's scripts end with one RESULT line (scripts/result.sh); the last one wins.
  const results = [...out.matchAll(/^RESULT ([^:]+): (PASS|FAIL)(?: in (\S+))?/gm)]
  const last = results.at(-1)
  if (last !== undefined) {
    if (last[2] === 'FAIL') {
      parts.push(`failed in ${last[3] ?? '?'}`)
      hasFailures = true
    }
  }

  let passed = 0
  let failed = 0
  let sawTests = false
  for (const m of out.matchAll(/test result: \w+\. (\d+) passed; (\d+) failed/g)) {
    sawTests = true
    passed += Number(m[1])
    failed += Number(m[2])
  }
  const nextest = /Summary \[[^\]]*\]\s+(\d+) tests? run: (\d+) passed(?:[^\n]*?(\d+) failed)?/.exec(out)
  if (nextest !== null) {
    sawTests = true
    passed += Number(nextest[2])
    failed += Number(nextest[3] ?? 0)
  }
  if (sawTests) {
    parts.push(failed > 0 ? `${passed} passed, ${failed} failed` : `${passed} passed`)
    hasFailures ||= failed > 0
  }

  const ctest = /(\d+)% tests passed, (\d+) tests? failed out of (\d+)/.exec(out)
  if (ctest !== null) {
    const bad = Number(ctest[2])
    const total = Number(ctest[3])
    parts.push(`ctest ${total - bad}/${total}`)
    hasFailures ||= bad > 0
  }

  const rustErrors = (out.match(/^error(?:\[E\d{4}\])?: (?!could not compile|aborting due)/gm) ?? []).length
  const cxxErrors = (out.match(/:\d+:\d+: (?:fatal )?error: /g) ?? []).length
  const errors = rustErrors + cxxErrors
  const warnings = (out.match(/^warning: (?!.*generated \d+ warnings?)(?!build failed)/gm) ?? []).length
    + (out.match(/:\d+:\d+: warning: /g) ?? []).length
  if (errors > 0) {
    parts.push(`${errors} err`)
    hasFailures = true
  }
  if (warnings > 0) parts.push(`${warnings} warn`)

  return { summary: parts.length > 0 ? parts.join(' · ') : undefined, hasFailures }
}

/** Which side of the workspace an edited file belongs to. */
export function sideOf(path: string): { rust: boolean; cxx: boolean } {
  const isFfi = /crates\/hypha_ffi\//.test(path)
  const isMsg = /\.(msg|srv)$/.test(path)
  const rust = /\.rs$|Cargo\.(toml|lock)$|clippy\.toml$/.test(path) || isMsg
  const cxx = /\.(c|cc|cpp|cxx|h|hh|hpp|hxx|ipp)$|CMakeLists\.txt$|\.cmake$/.test(path) || isMsg || (isFfi && rust)
  return { rust, cxx }
}

const ABI = /^crates\/hypha_ffi\/src\/|^crates\/hypha-cxx\/include\/hypha\/backend\/|hypha_ffi\.h$/

/** Workspace members a path list touches, and whether the C ABI moved without abi.revision. */
export function scope(paths: readonly string[]): { touched: string[]; isAbiUnbumped: boolean } {
  const touched = new Set<string>()
  for (const p of paths) {
    const m = /^(?:crates|apps)\/([^/]+)\//.exec(p)
    if (m !== null) touched.add(m[1] ?? '')
  }
  const isAbiUnbumped = paths.some(p => ABI.test(p)) && !paths.includes('abi.revision')
  return { touched: [...touched].filter(Boolean).sort(), isAbiUnbumped }
}
