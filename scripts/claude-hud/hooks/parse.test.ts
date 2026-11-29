import { expect, test } from 'claude-code/testing'
import { recognise, scope, sideOf, summarise } from './parse'

test('recognises Rust, C++ and gate checks', () => {
  expect(recognise('cd /x && cargo test -p hypha_core 2>&1 | tail -20')).toEqual({ name: 'test hypha_core', kind: 'rust', clearsDirty: false })
  expect(recognise('cargo clippy --workspace --all-targets')?.clearsDirty).toBe(true)
  expect(recognise('ctest --test-dir build -R cycle')).toEqual({ name: 'ctest cycle', kind: 'cxx', clearsDirty: false })
  expect(recognise('/Users/a/Hypha/test.sh rust')).toEqual({ name: 'test.sh rust', kind: 'rust', clearsDirty: true })
  expect(recognise('./check.sh')?.kind).toBe('gate')
  expect(recognise('./scripts/format.sh')).toBeNull()
  expect(recognise('git status')).toBeNull()
})

test('summarises cargo, ctest and compiler output', () => {
  const cargo = 'test result: ok. 10 passed; 0 failed; 0 ignored\ntest result: FAILED. 4 passed; 1 failed;\n'
  expect(summarise(cargo)).toEqual({ summary: '14 passed, 1 failed', hasFailures: true })
  expect(summarise('95% tests passed, 2 tests failed out of 41').summary).toBe('ctest 39/41')
  const clippy = 'warning: unused variable\nwarning: `hypha_core` (lib) generated 1 warning\nerror[E0308]: mismatched types\nerror: could not compile `x`\n'
  expect(summarise(clippy)).toEqual({ summary: '1 err · 1 warn', hasFailures: true })
  expect(summarise('a.cpp:3:4: error: no member\n').summary).toBe('1 err')
  expect(summarise('RESULT build.sh: PASS · lock configure build · 0m40s\nRESULT test.sh rust: FAIL in nextest (exit 100) · 4m12s\n')).toEqual({ summary: 'failed in nextest', hasFailures: true })
  expect(recognise('./build.sh --tests')).toEqual({ name: 'build.sh --tests', kind: 'cxx', clearsDirty: false })
})

test('sorts edits and paths onto their side', () => {
  expect(sideOf('crates/hypha_core/src/lib.rs')).toEqual({ rust: true, cxx: false })
  expect(sideOf('crates/hypha-cxx/include/hypha/node.h')).toEqual({ rust: false, cxx: true })
  expect(sideOf('crates/hypha_ffi/src/node.rs')).toEqual({ rust: true, cxx: true })
  expect(scope(['crates/hypha_ffi/src/a.rs', 'apps/hypha_tools/x.rs'])).toEqual({ touched: ['hypha_ffi', 'hypha_tools'], isAbiUnbumped: true })
  expect(scope(['crates/hypha_ffi/src/a.rs', 'abi.revision']).isAbiUnbumped).toBe(false)
})

test('the status line draws the context row', async ($, on) => {
  on('clock.now', () => ({ value: 1_800_000_000_000 }))
  const ui = await $.ui.mount({
    plugin: 'hypha-hud',
    surface: 'terminal',
    component: 'StatusLine',
    props: { text: null, isManaged: false, isWorking: false, maxRows: 3, columns: 120 },
  })
  expect(JSON.stringify(await ui.find({ type: 'Text' }))).toContain('◆')
  await ui.unmount()
})
