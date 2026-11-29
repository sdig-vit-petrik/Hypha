import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { Check, CheckState, CiJob, Dirty, Mine, Pr, PrInfo, Repo, Task, Usage } from '../types'
import { recognise, scope, sideOf, summarise } from './parse'

type $ = EngineInterface

const P = 'hypha-hud'
const PANE = 'hypha-hud'
const usageA = atom({ plugin: 'hypha-hud', key: 'usage' } as const, null)
const repoA = atom({ plugin: 'hypha-hud', key: 'repo' } as const, null, { shape: 'repo-2' })
const prA = atom({ plugin: 'hypha-hud', key: 'pr' } as const, null, { shape: 'pr-2' })
const mineA = atom({ plugin: 'hypha-hud', key: 'mine' } as const, null)
const checksA = atom({ plugin: 'hypha-hud', key: 'checks' } as const, [], { shape: 'checks-2' })
const tasksA = atom({ plugin: 'hypha-hud', key: 'tasks' } as const, [], { shape: 'tasks-1' })
const dirtyA = atom({ plugin: 'hypha-hud', key: 'dirty' } as const, { rust: false, cxx: false })
const minuteA = atom({ plugin: 'hypha-hud', key: 'minute' } as const, 0)

const PR_TTL_MS = 120_000
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b)

// ── gathering ────────────────────────────────────────────────────────────

async function git($: $, root: string, args: string[]) {
  const r = await $.process.run(['git', ...args], { cwd: root, timeoutMs: 5000 })
  return r.exitCode === 0 ? r.stdout.trim() : null
}

type RollupItem = Record<string, string | null | undefined>
const BAD = new Set(['FAILURE', 'CANCELLED', 'TIMED_OUT', 'ACTION_REQUIRED', 'ERROR', 'STARTUP_FAILURE'])
const SKIP = new Set(['SKIPPED', 'NEUTRAL', 'STALE'])

/** One CI job of `statusCheckRollup`: a check run (name/status/conclusion) or a status context (context/state). */
function job(c: RollupItem): CiJob {
  const name = c.name ?? c.context ?? 'check'
  const url = c.detailsUrl ?? c.targetUrl ?? undefined
  const verdict = c.conclusion ?? c.state ?? ''
  if (BAD.has(verdict)) return { name, state: 'fail', url }
  if (SKIP.has(verdict)) return { name, state: 'skip', url }
  if ((c.status != null && c.status !== 'COMPLETED') || verdict === 'PENDING' || verdict === 'EXPECTED' || verdict === '') return { name, state: 'pending', url }
  return { name, state: 'pass', url }
}

function rollup(jobs: readonly CiJob[]): PrInfo['checks'] {
  if (jobs.length === 0) return 'none'
  if (jobs.some(j => j.state === 'fail')) return 'fail'
  if (jobs.some(j => j.state === 'pending')) return 'pending'
  return 'pass'
}

const PR_FIELDS = 'number,title,state,isDraft,url,reviewDecision,statusCheckRollup,mergeable,mergeStateStatus,additions,deletions,changedFiles,comments,reviews'

type GhPr = {
  number: number; title: string; state: string; isDraft: boolean; url: string; reviewDecision?: string
  statusCheckRollup?: RollupItem[]; mergeable?: string; mergeStateStatus?: string
  additions?: number; deletions?: number; changedFiles?: number
  comments?: Array<{ author?: { login?: string }; body?: string; createdAt?: string }>
  reviews?: Array<{ author?: { login?: string }; body?: string; submittedAt?: string; state?: string }>
}

function toInfo(j: GhPr): PrInfo {
  const jobs = (j.statusCheckRollup ?? []).map(job)
  const talk = [
    ...(j.comments ?? []).map(c => ({ author: c.author?.login ?? '?', body: c.body ?? '', at: c.createdAt ?? '' })),
    ...(j.reviews ?? []).map(r => ({
      author: r.author?.login ?? '?',
      body: r.body?.trim() ? r.body : (r.state ?? '').toLowerCase().replace(/_/g, ' '),
      at: r.submittedAt ?? '',
    })),
  ]
    .filter(c => c.body.trim() !== '')
    .sort((a, b) => a.at.localeCompare(b.at))
  return {
    number: j.number,
    title: j.title,
    state: j.state,
    isDraft: j.isDraft,
    url: j.url,
    checks: rollup(jobs),
    jobs,
    review: j.reviewDecision || undefined,
    mergeable: j.mergeable,
    mergeState: j.mergeStateStatus,
    additions: j.additions ?? 0,
    deletions: j.deletions ?? 0,
    files: j.changedFiles ?? 0,
    comments: talk.length,
    latest: talk.slice(-3).map(c => ({ ...c, body: c.body.replace(/\s+/g, ' ').slice(0, 200) })),
  }
}

/** Says what changed between two readings of the same PR, for a toast. */
function transition(a: PrInfo | null, b: PrInfo | null): string | null {
  if (a === null || b === null || a.number !== b.number) return null
  if (a.state !== 'MERGED' && b.state === 'MERGED') return `PR #${b.number} merged`
  if (a.state === 'OPEN' && b.state === 'CLOSED') return `PR #${b.number} closed`
  if (a.checks !== b.checks && b.checks === 'fail') {
    const names = b.jobs.filter(j => j.state === 'fail').map(j => j.name)
    return `CI failed on PR #${b.number}: ${names.slice(0, 3).join(', ')}`
  }
  if (a.checks === 'pending' && b.checks === 'pass') return `CI green on PR #${b.number}`
  if (a.mergeable !== 'CONFLICTING' && b.mergeable === 'CONFLICTING') return `PR #${b.number} now conflicts with its base`
  if (a.review !== b.review && b.review === 'APPROVED') return `PR #${b.number} approved`
  if (a.review !== b.review && b.review === 'CHANGES_REQUESTED') return `Changes requested on PR #${b.number}`
  if (b.comments > a.comments) {
    const last = b.latest.at(-1)
    return last ? `${last.author} on PR #${b.number}: ${last.body.slice(0, 80)}` : null
  }
  return null
}

const MINE_TTL_MS = 600_000
let mineCheckedAt = 0

async function gatherMine($: $, root: string) {
  const now = await $.clock.now()
  if (now - mineCheckedAt < MINE_TTL_MS) return
  mineCheckedAt = now
  const r = await $.process
    .run(['gh', 'pr', 'list', '--author', '@me', '--state', 'open', '--json', 'number,isDraft,statusCheckRollup'], { cwd: root, timeoutMs: 15_000 })
    .catch(() => null)
  if (r?.exitCode !== 0) return
  try {
    const list = JSON.parse(r.stdout) as Array<{ isDraft: boolean; statusCheckRollup?: RollupItem[] }>
    const mine: Mine = {
      open: list.length,
      drafts: list.filter(p => p.isDraft).length,
      ready: list.filter(p => !p.isDraft).length,
      red: list.filter(p => rollup((p.statusCheckRollup ?? []).map(job)) === 'fail').length,
    }
    await update($, mineA, old => (same(old, mine) ? old : mine))
  } catch {
    // Unreadable output leaves the last reading.
  }
}

let base: string | null | undefined
const issueTitles = new Map<number, string | null>()
let prCheckedAt = 0
let busy: Promise<void> | null = null

async function gather($: $, forcePr: boolean) {
  const root = await $.session.root()
  const branch = await git($, root, ['rev-parse', '--abbrev-ref', 'HEAD'])
  if (branch === null) {
    await update($, repoA, () => null)
    return
  }
  if (base === undefined) {
    const head = await git($, root, ['symbolic-ref', '--short', 'refs/remotes/origin/HEAD'])
    base = head ?? ((await git($, root, ['rev-parse', '--verify', '-q', 'origin/develop'])) !== null ? 'origin/develop' : null)
  }
  const [status, ahead, branchFiles, isHyphaR] = await Promise.all([
    git($, root, ['status', '--porcelain=v1', '--untracked-files=normal']),
    base ? git($, root, ['rev-list', '--count', `${base}..HEAD`]) : Promise.resolve(null),
    base ? git($, root, ['diff', '--name-only', `${base}...HEAD`]) : Promise.resolve(null),
    $.process.run(['test', '-d', 'crates/hypha_ffi'], { cwd: root, timeoutMs: 2000 }),
  ])
  const isHypha = isHyphaR.exitCode === 0

  let staged = 0
  let modified = 0
  let untracked = 0
  const paths: string[] = []
  for (const line of (status ?? '').split('\n')) {
    if (line.length < 4) continue
    const x = line[0]
    const y = line[1]
    paths.push(line.slice(3).split(' -> ').at(-1) ?? '')
    if (x === '?') untracked += 1
    else {
      if (x !== ' ') staged += 1
      if (y !== ' ') modified += 1
    }
  }
  for (const p of (branchFiles ?? '').split('\n')) if (p) paths.push(p)
  const { touched, isAbiUnbumped } = scope(paths)

  const stack = isHypha
    ? await $.process.run(['pgrep', '-f', 'hypha launch'], { timeoutMs: 2000 }).then(r => r.exitCode === 0, () => false)
    : false

  const issueNo = /^[a-z]+\/(\d+)-/.exec(branch)?.[1]
  const issue = issueNo === undefined ? undefined : Number(issueNo)
  if (issue !== undefined && !issueTitles.has(issue)) {
    issueTitles.set(issue, null)
    const r = await $.process.run(['gh', 'issue', 'view', String(issue), '--json', 'title', '-q', '.title'], { cwd: root, timeoutMs: 10_000 }).catch(() => null)
    issueTitles.set(issue, r?.exitCode === 0 ? r.stdout.trim() : null)
  }

  const repo: Repo = {
    branch,
    issue,
    issueTitle: issue === undefined ? undefined : (issueTitles.get(issue) ?? undefined),
    staged,
    modified,
    untracked,
    ahead: ahead === null ? undefined : Number(ahead),
    base: base ?? undefined,
    isHypha,
    isStackRunning: stack,
    touched,
    isAbiUnbumped,
  }
  await update($, repoA, prev => (same(prev, repo) ? prev : repo))

  const prev = await read($, prA)
  const now = await $.clock.now()
  const isBase = base !== null && base !== undefined && base.endsWith(`/${branch}`)
  const stale = forcePr || prev?.branch !== branch || now - prCheckedAt > (pollFast ? 45_000 : PR_TTL_MS)
  if (isBase || branch === 'HEAD') {
    await update($, prA, () => null)
  } else if (stale) {
    prCheckedAt = now
    const r = await $.process
      .run(['gh', 'pr', 'view', branch, '--json', PR_FIELDS], { cwd: root, timeoutMs: 15_000 })
      .catch(() => null)
    let info: PrInfo | null = null
    if (r?.exitCode === 0) {
      try {
        info = toInfo(JSON.parse(r.stdout) as GhPr)
      } catch {
        info = null
      }
    }
    // A gh failure that is not "no pull request" (network, auth) keeps the last reading.
    const isNoPr = r?.exitCode !== 0 && /no pull requests? found/i.test(r?.stderr ?? '')
    if (info !== null || isNoPr || prev?.branch !== branch) {
      const pr: Pr = { branch, info }
      const said = prev?.branch === branch ? transition(prev.info, info) : null
      if (said !== null) $.ui.toast(said)
      await update($, prA, old => (same(old, pr) ? old : pr))
    }
  }
  // CI moves while nobody types: poll a pending PR faster.
  const cur = await read($, prA)
  pollFast = cur?.info?.checks === 'pending' && cur.info.state === 'OPEN'
  await gatherMine($, root)
}

let pollFast = false

function refresh($: $, forcePr = false): Promise<void> {
  busy ??= gather($, forcePr)
    .catch(err => $.ui.log(`hypha-hud: refresh failed: ${String(err)}`, { to: 'debug' }))
    .finally(() => {
      busy = null
    })
  return busy
}

async function snapshotUsage($: $) {
  const u = await $.session.usage()
  const model = await $.session.model()
  const usage: Usage = {
    startedAt: u.startedAt,
    model,
    tokens: u.context.tokens,
    window: u.context.window,
    percent: u.context.percent,
    usd: u.cost?.usd,
    limits: u.rateLimits.map(l => ({ kind: l.kind, percent: l.percentUsed })),
  }
  await update($, usageA, () => usage)
}

// ── drawing helpers ──────────────────────────────────────────────────────

type Seg = { t: string; c?: string; dim?: boolean; bold?: boolean }

const k = (n?: number) => (n === undefined ? '?' : n >= 1000 ? `${Math.round(n / 1000)}k` : String(n))
const age = (ms: number) => {
  const m = Math.floor(ms / 60_000)
  if (m < 1) return 'now'
  if (m < 60) return `${m}m`
  return `${Math.floor(m / 60)}h${String(m % 60).padStart(2, '0')}`
}
const duration = (ms: number) => (ms < 60_000 ? `${Math.round(ms / 1000)}s` : age(ms))
const fill = (pct: number) => (pct >= 85 ? 'error' : pct >= 70 ? 'warning' : 'success')
const bar = (pct: number, width: number) => {
  const on = Math.round((Math.min(100, Math.max(0, pct)) / 100) * width)
  return { on: '▰'.repeat(on), off: '▱'.repeat(width - on) }
}
const ICON: Record<CheckState, Seg> = {
  running: { t: '⟳', c: 'suggestion' },
  pass: { t: '✓', c: 'success' },
  fail: { t: '✗', c: 'error' },
  background: { t: '◌', c: 'subtle' },
  stopped: { t: '■', c: 'warning' },
  blocked: { t: '⊘', c: 'warning' },
}
const SEP: Seg = { t: '  ·  ', dim: true }

/** Keeps whole groups while they fit `cols`; a group that does not fit ends the row. */
function fit(groups: Seg[][], cols: number): Seg[] {
  const out: Seg[] = []
  let used = 0
  for (const g of groups) {
    if (g.length === 0) continue
    const sep = out.length > 0 ? [SEP] : []
    const w = [...sep, ...g].reduce((n, s) => n + [...s.t].length, 0)
    if (used + w > cols) break
    out.push(...sep, ...g)
    used += w
  }
  return out
}

// ── the module ───────────────────────────────────────────────────────────

export const register: Register = on => {
  let ticker: { cancel: () => void } | null = null

  on('session.start', async ($, e, next) => {
    const started = await next(e)
    await $.command.register({ name: 'hud', description: 'Open the hypha HUD pane: context breakdown, checks, tasks, PR' })
    ticker?.cancel()
    ticker = $.clock.every(15_000, () => {
      void refresh($)
      void $.clock.now().then(now => update($, minuteA, m => (Math.floor(now / 60_000) === m ? m : Math.floor(now / 60_000))))
    })
    void snapshotUsage($)
    void refresh($, true)
    return started
  })

  on('command.run', { command: 'hud' }, async $ => {
    await $.ui.open({ id: PANE, title: 'hypha HUD' })
    return { text: 'hypha HUD opened.' }
  })

  on('session.measure', async ($, e, next) => {
    const prev = await read($, usageA)
    const startedAt = prev?.startedAt ?? (await $.session.usage()).startedAt
    const usage: Usage = {
      startedAt,
      model: prev?.model ?? (await $.session.model()),
      tokens: e.context.tokens,
      window: e.context.window,
      percent: e.context.percent,
      usd: e.cost?.usd,
      limits: e.rateLimits.map(l => ({ kind: l.kind, percent: l.percentUsed })),
    }
    await update($, usageA, () => usage)
    return next(e)
  })

  on('turn.complete', async ($, e, next) => {
    const done = await next(e)
    if (e.agentId === undefined) {
      void refresh($)
      const model = await $.session.model()
      await update($, usageA, u => (u === null || u.model === model ? u : { ...u, model }))
    }
    return done
  })

  // Edits mark their side of the workspace untested.
  on('tool.call', async ($, e, next) => {
    const ran = await next(e)
    const path = (e as { file_path?: string; notebook_path?: string }).file_path ?? (e as { notebook_path?: string }).notebook_path
    const isEdit = e.tool === 'Edit' || e.tool === 'Write' || e.tool === 'NotebookEdit'
    if (isEdit && typeof path === 'string' && ran.deny === undefined && ran.isError !== true) {
      const side = sideOf(path)
      if (side.rust || side.cxx) {
        await update($, dirtyA, d => {
          const nextD: Dirty = { rust: d.rust || side.rust, cxx: d.cxx || side.cxx }
          return same(d, nextD) ? d : nextD
        })
      }
    }
    return ran
  }).catch(($, e, next) => next(e))

  on('tool.call', { tool: 'TaskCreate' }, async ($, e, next) => {
    const ran = await next(e)
    const task = (ran.result as { task?: { id: string; subject: string } } | undefined)?.task
    if (task !== undefined) {
      await update($, tasksA, list => [...list, { id: task.id, subject: task.subject, status: 'pending', activeForm: e.activeForm } satisfies Task])
    }
    return ran
  }).catch(($, e, next) => next(e))

  on('tool.call', { tool: 'TaskUpdate' }, async ($, e, next) => {
    const ran = await next(e)
    if (ran.deny === undefined && ran.isError !== true) {
      await update($, tasksA, list =>
        e.status === 'deleted'
          ? list.filter(t => t.id !== e.taskId)
          : list.map(t =>
              t.id === e.taskId
                ? { ...t, subject: e.subject ?? t.subject, activeForm: e.activeForm ?? t.activeForm, status: e.status === undefined || e.status === 'deleted' ? t.status : e.status }
                : t,
            ),
      )
    }
    return ran
  }).catch(($, e, next) => next(e))

  on('tool.call', { tool: 'TaskList' }, async ($, e, next) => {
    const ran = await next(e)
    const tasks = (ran.result as { tasks?: Array<{ id: string; subject: string; status: Task['status'] }> } | undefined)?.tasks
    if (tasks !== undefined) {
      await update($, tasksA, old =>
        tasks.map(t => ({ id: t.id, subject: t.subject, status: t.status, activeForm: old.find(o => o.id === t.id)?.activeForm })),
      )
    }
    return ran
  }).catch(($, e, next) => next(e))

  on('tool.call', { tool: 'TodoWrite' }, async ($, e, next) => {
    const ran = await next(e)
    await update($, tasksA, () => e.todos.map((t, i) => ({ id: String(i + 1), subject: t.content, status: t.status, activeForm: t.activeForm })))
    return ran
  }).catch(($, e, next) => next(e))

  // Rust and C++ checks: recognised, timed, and their output summarised.
  on('tool.call', { tool: 'Bash' }, async ($, e, next) => {
    const check = recognise(e.command)
    const touchesGit = /\bgit\s+(switch|checkout|commit|add|merge|pull|push|fetch|rebase|reset|restore|worktree)\b|\bgh\s+pr\b/.test(e.command)
    if (check === null) {
      const ran = await next(e)
      if (touchesGit) void refresh($, /\bgit\s+push\b|\bgh\s+pr\b/.test(e.command))
      return ran
    }

    const startedAt = await $.clock.now()
    const id = e.tool_use_id
    const entry: Check = { id, name: check.name, kind: check.kind, state: 'running', startedAt }
    await update($, checksA, list => [...list, entry].slice(-40))

    const finish = async (state: CheckState, summary?: string) => {
      const endedAt = await $.clock.now()
      await update($, checksA, list => list.map(c => (c.id === id ? { ...c, state, endedAt, summary } : c)))
      if (state === 'pass' && check.clearsDirty) {
        await update($, dirtyA, d => ({
          rust: check.kind === 'cxx' ? d.rust : false,
          cxx: check.kind === 'rust' ? d.cxx : false,
        }))
      }
    }

    try {
      const ran = await next(e)
      if (ran.deny !== undefined) {
        await finish('blocked')
        return ran
      }
      const r = ran.result as { stdout?: string; stderr?: string; interrupted?: boolean; backgroundTaskId?: string } | undefined
      if (r?.backgroundTaskId !== undefined) {
        await finish('background')
        return ran
      }
      const parsed = summarise(`${r?.stdout ?? ''}\n${r?.stderr ?? ''}\n${ran.text ?? ''}`)
      const state: CheckState = r?.interrupted ? 'stopped' : ran.isError === true || parsed.hasFailures ? 'fail' : 'pass'
      await finish(state, parsed.summary)
      return ran
    } catch (err) {
      await finish('stopped')
      throw err
    }
  }).catch(($, e, next) => next(e))

  // ── the status line ────────────────────────────────────────────────────

  on('ui.render', { component: 'StatusLine' }, async ($, e, next) => {
    if (e.props.maxRows < 1) return next(e)
    const { Box, Text } = $.ui.resolve(e)
    const cols = Math.max(20, e.props.columns - 2)
    const [usage, repo, pr, checks, tasks, dirty, mine] = await Promise.all([
      read($, usageA), read($, repoA), read($, prA), read($, checksA), read($, tasksA), read($, dirtyA), read($, mineA),
    ])
    await read($, minuteA)
    const now = await $.clock.now()

    // Row 1: the session.
    const row1: Seg[][] = []
    const pct = usage?.percent ?? 0
    const bw = cols >= 110 ? 16 : cols >= 80 ? 10 : 6
    const b = bar(pct, bw)
    row1.push([
      { t: '◆ ', c: 'claude', bold: true },
      { t: (usage?.model ?? 'claude').replace(/^claude-/, ''), bold: true },
    ])
    row1.push([
      { t: 'ctx ', dim: true },
      { t: b.on, c: fill(pct) },
      { t: b.off, c: 'inactive' },
      { t: ` ${usage?.percent === undefined ? '–' : `${pct}%`}`, c: fill(pct), bold: pct >= 70 },
      { t: ` ${k(usage?.tokens)}/${k(usage?.window)}`, dim: true },
    ])
    if (usage?.usd !== undefined) row1.push([{ t: `~$${usage.usd.toFixed(2)}`, c: 'text' }, { t: ' est', dim: true }])
    if (usage !== null) row1.push([{ t: '⏱ ', dim: true }, { t: age(now - usage.startedAt) }])
    for (const l of usage?.limits ?? []) {
      const label = l.kind.replace('five_hour', '5h').replace('seven_day', '7d').replace(/_/g, ' ')
      row1.push([{ t: `${label} `, dim: true }, { t: `${Math.round(l.percent)}%`, c: fill(l.percent) }])
    }

    // Row 2: the repository.
    const row2: Seg[][] = []
    if (repo !== null) {
      row2.push([{ t: ' ', c: 'suggestion' }, { t: repo.branch, c: 'suggestion', bold: true }])
      if (repo.issue !== undefined) {
        row2.push([
          { t: `#${repo.issue}`, c: 'claude' },
          ...(repo.issueTitle ? [{ t: ` ${repo.issueTitle.length > 36 ? `${repo.issueTitle.slice(0, 35)}…` : repo.issueTitle}`, dim: true }] : []),
        ])
      }
      const counts: Seg[] = []
      if (repo.ahead !== undefined && repo.ahead > 0) counts.push({ t: `↑${repo.ahead} `, c: 'text' })
      if (repo.staged > 0) counts.push({ t: `●${repo.staged} `, c: 'success' })
      if (repo.modified > 0) counts.push({ t: `✚${repo.modified} `, c: 'warning' })
      if (repo.untracked > 0) counts.push({ t: `?${repo.untracked} `, dim: true })
      row2.push(counts.length > 0 ? counts : [{ t: 'clean', c: 'success', dim: true }])
      const info = pr?.branch === repo.branch ? pr.info : null
      if (info !== null) {
        const ci = { pass: { t: ' ✓', c: 'success' }, fail: { t: ' ✗', c: 'error' }, pending: { t: ' ⟳', c: 'warning' }, none: { t: '', c: 'subtle' } }[info.checks]
        const state = info.state === 'MERGED' ? 'merged' : info.state === 'CLOSED' ? 'closed' : info.isDraft ? 'draft' : 'ready'
        const counted = info.jobs.filter(j => j.state !== 'skip')
        const passed = counted.filter(j => j.state === 'pass').length
        const failed = info.jobs.filter(j => j.state === 'fail')
        row2.push([
          { t: `PR #${info.number} `, c: info.state === 'MERGED' ? 'merged' : 'text', bold: true },
          { t: state, dim: state === 'draft' },
          ci,
          ...(counted.length > 0 ? [{ t: ` ${passed}/${counted.length}`, dim: info.checks !== 'fail', c: info.checks === 'fail' ? 'error' : undefined }] : []),
          ...(failed.length > 0 ? [{ t: ` ${failed[0]?.name.slice(0, 22)}${failed.length > 1 ? ` +${failed.length - 1}` : ''}`, c: 'error' }] : []),
          ...(info.mergeable === 'CONFLICTING' ? [{ t: ' ⚠ conflicts', c: 'error', bold: true }] : info.mergeState === 'BEHIND' ? [{ t: ' behind', c: 'warning' }] : []),
          ...(info.review === 'APPROVED' ? [{ t: ' ✔ approved', c: 'success' }] : info.review === 'CHANGES_REQUESTED' ? [{ t: ' ✎ changes', c: 'error' }] : []),
          ...(info.comments > 0 ? [{ t: ` 💬${info.comments}`, dim: true }] : []),
        ])
        row2.push([{ t: `+${info.additions}`, c: 'diffAdded' }, { t: ` −${info.deletions}`, c: 'diffRemoved' }, { t: ` ${info.files}f`, dim: true }])
      } else if (pr?.branch === repo.branch && repo.ahead !== undefined && repo.ahead > 0) {
        row2.push([{ t: 'no PR', dim: true }])
      }
      if (repo.touched.length > 0) {
        const shown = repo.touched.slice(0, 4).map(t => t.replace(/^hypha_/, ''))
        row2.push([{ t: '⊞ ', dim: true }, { t: shown.join(' '), c: 'ide' }, ...(repo.touched.length > 4 ? [{ t: ` +${repo.touched.length - 4}`, dim: true }] : [])])
      }
      if (mine !== null && mine.open > 0) {
        row2.push([
          { t: `my PRs ${mine.open}`, dim: true },
          ...(mine.red > 0 ? [{ t: ` ✗${mine.red}`, c: 'error' }] : []),
        ])
      }
      if (repo.isHypha) {
        row2.push(repo.isStackRunning ? [{ t: '⚡ stack running', c: 'warning', bold: true }] : [{ t: 'stack idle', dim: true }])
      }
    }

    // Row 3: checks, warnings, tasks.
    const row3: Seg[][] = []
    const running = checks.filter(c => c.state === 'running')
    for (const c of running) {
      row3.push([ICON.running, { t: ` ${c.name} `, c: 'suggestion' }, { t: duration(now - c.startedAt), dim: true }])
    }
    for (const kind of ['gate', 'rust', 'cxx'] as const) {
      const last = [...checks].reverse().find(c => c.kind === kind && c.state !== 'running' && c.state !== 'blocked')
      if (last === undefined) continue
      row3.push([
        { t: `${kind} `, dim: true },
        ICON[last.state],
        { t: ` ${last.name}`, c: last.state === 'fail' ? 'error' : 'text' },
        ...(last.summary ? [{ t: ` ${last.summary}`, c: last.state === 'fail' ? 'error' : 'subtle' }] : []),
        { t: ` ${age(now - (last.endedAt ?? last.startedAt))}`, dim: true },
      ])
    }
    if (repo?.isAbiUnbumped) row3.push([{ t: '⚠ ABI changed, abi.revision not', c: 'error', bold: true }])
    const untested = [dirty.rust ? 'rust' : '', dirty.cxx ? 'cxx' : ''].filter(Boolean)
    if (untested.length > 0) row3.push([{ t: `⚠ ${untested.join('+')} edited since last pass`, c: 'warning' }])
    const visible = tasks.filter(t => t.status !== 'completed' || tasks.some(o => o.status !== 'completed'))
    if (visible.length > 0) {
      const done = tasks.filter(t => t.status === 'completed').length
      const active = tasks.find(t => t.status === 'in_progress')
      const tb = bar((done / tasks.length) * 100, 6)
      row3.push([
        { t: '▸ ', c: 'claude' },
        { t: tb.on, c: 'claude' },
        { t: tb.off, c: 'inactive' },
        { t: ` ${done}/${tasks.length}`, bold: true },
        ...(active ? [{ t: ` ${(active.activeForm ?? active.subject).slice(0, 40)}`, dim: true }] : []),
      ])
    }

    const beneath = await next(e)
    const rows = [row1, row2, row3].map(g => fit(g, cols)).filter(r => r.length > 0).slice(0, e.props.maxRows)
    return (
      <Box flexDirection="column">
        {beneath}
        {rows.map(r => (
          <Box flexDirection="row">
            {r.map(s => (
              <Text color={s.c} dimColor={s.dim} bold={s.bold}>
                {s.t}
              </Text>
            ))}
          </Box>
        ))}
      </Box>
    )
  })

  // ── the /hud pane ──────────────────────────────────────────────────────

  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e) => {
    const { Box, Text, Link, Progress } = $.ui.resolve(e)
    const width = Math.max(30, (e.viewport?.columns ?? 60) - 4)
    const [usage, repo, pr, checks, tasks, dirty, mine] = await Promise.all([
      read($, usageA), read($, repoA), read($, prA), read($, checksA), read($, tasksA), read($, dirtyA), read($, mineA),
    ])
    await read($, minuteA)
    const now = await $.clock.now()
    const full = await $.session.usage({ breakdown: 'summary', columns: width })
    const bd = full.context.breakdown
    const cats = (bd?.categories ?? []).filter(c => c.tokens > 0 && !c.isDeferred).sort((a, b) => b.tokens - a.tokens)
    const top = cats[0]?.tokens ?? 1
    const barW = Math.max(6, Math.min(24, width - 34))
    const pct = usage?.percent ?? 0
    const info = pr?.branch === repo?.branch ? pr?.info : null

    return (
      <Box flexDirection="column" gap={1}>
        <Box flexDirection="column">
          <Text bold color="claude">Context</Text>
          <Progress label="Context window" value={pct} max={100} valueText={`${pct}% · ${k(usage?.tokens)} of ${k(usage?.window)}`} color={fill(pct)} />
          {bd?.autoCompactThreshold !== undefined && (
            <Text dimColor>auto-compact at {k(bd.autoCompactThreshold)} {bd.isAutoCompactEnabled ? '' : '(off)'}</Text>
          )}
          {cats.slice(0, 8).map(c => {
            const n = Math.max(1, Math.round((c.tokens / top) * barW))
            return (
              <Box flexDirection="row">
                <Text>{c.name.padEnd(22).slice(0, 22)} </Text>
                <Text color={c.color}>{'█'.repeat(n)}</Text>
                <Text dimColor> {k(c.tokens)}</Text>
              </Box>
            )
          })}
          {usage?.usd !== undefined && <Text dimColor>cost ~${usage.usd.toFixed(2)} (estimate) · {usage ? age(now - usage.startedAt) : ''}</Text>}
        </Box>

        <Box flexDirection="column">
          <Text bold color="claude">Checks</Text>
          {checks.length === 0 && <Text dimColor>No cargo, ctest, check.sh or test.sh runs yet.</Text>}
          {checks.slice(-10).reverse().map(c => (
            <Box flexDirection="row">
              <Text color={ICON[c.state].c}>{ICON[c.state].t} </Text>
              <Text dimColor>{c.kind.padEnd(5)}</Text>
              <Text>{c.name}</Text>
              {c.summary !== undefined && <Text color={c.state === 'fail' ? 'error' : 'subtle'}> {c.summary}</Text>}
              <Text dimColor>
                {' '}
                {c.endedAt !== undefined ? duration(c.endedAt - c.startedAt) : 'running'} · {age(now - (c.endedAt ?? c.startedAt))} ago
              </Text>
            </Box>
          ))}
          {(dirty.rust || dirty.cxx) && (
            <Text color="warning">
              Untested edits: {[dirty.rust ? 'Rust (cargo test / test.sh rust)' : '', dirty.cxx ? 'C++ (ctest)' : ''].filter(Boolean).join(', ')}
            </Text>
          )}
        </Box>

        {tasks.length > 0 && (
          <Box flexDirection="column">
            <Text bold color="claude">Tasks</Text>
            {tasks.map(t => (
              <Text color={t.status === 'completed' ? 'subtle' : t.status === 'in_progress' ? 'suggestion' : 'text'} strikethrough={t.status === 'completed'}>
                {t.status === 'completed' ? '✓' : t.status === 'in_progress' ? '▸' : '○'} {t.subject}
              </Text>
            ))}
          </Box>
        )}

        {info && (
          <Box flexDirection="column">
            <Text bold color="claude">GitHub</Text>
            <Link href={info.url} label={`PR #${info.number} ${info.title}`} />
            <Text>
              <Text dimColor>{info.isDraft ? 'draft' : info.state.toLowerCase()}</Text>
              {'  '}
              <Text color="diffAdded">+{info.additions}</Text> <Text color="diffRemoved">−{info.deletions}</Text>
              <Text dimColor> in {info.files} files</Text>
              {info.review ? <Text color={info.review === 'APPROVED' ? 'success' : info.review === 'CHANGES_REQUESTED' ? 'error' : 'subtle'}>  {info.review.toLowerCase().replace(/_/g, ' ')}</Text> : null}
              {info.mergeable === 'CONFLICTING' ? <Text color="error" bold>  conflicts with base</Text> : info.mergeState === 'BEHIND' ? <Text color="warning">  behind base</Text> : null}
            </Text>
            {info.jobs.length === 0 && <Text dimColor>No CI checks reported. Qualification runs only on manual dispatch.</Text>}
            {[...info.jobs]
              .sort((a, b) => ['fail', 'pending', 'pass', 'skip'].indexOf(a.state) - ['fail', 'pending', 'pass', 'skip'].indexOf(b.state))
              .slice(0, 12)
              .map(j => (
                <Box flexDirection="row">
                  <Text color={j.state === 'fail' ? 'error' : j.state === 'pending' ? 'warning' : j.state === 'pass' ? 'success' : 'subtle'}>
                    {j.state === 'fail' ? '✗' : j.state === 'pending' ? '⟳' : j.state === 'pass' ? '✓' : '–'}{' '}
                  </Text>
                  {j.url ? <Link href={j.url} label={j.name} /> : <Text>{j.name}</Text>}
                </Box>
              ))}
            {info.latest.length > 0 && <Text dimColor>Latest of {info.comments} comments and reviews:</Text>}
            {info.latest.map(c => (
              <Text>
                <Text color="claude">{c.author}</Text>
                <Text dimColor> {c.at.slice(5, 16).replace('T', ' ')} </Text>
                {c.body.slice(0, Math.max(20, width - 24))}
              </Text>
            ))}
            {mine !== null && (
              <Text dimColor>
                Your open PRs: {mine.open} ({mine.ready} ready, {mine.drafts} draft){mine.red > 0 ? `, ${mine.red} red` : ''}
              </Text>
            )}
          </Box>
        )}

        {repo !== null && (
          <Box flexDirection="column">
            <Text bold color="claude">Branch</Text>
            <Text>
              {repo.branch}
              {repo.ahead !== undefined ? `  ↑${repo.ahead} vs ${repo.base ?? 'base'}` : ''}
            </Text>
            {repo.issue !== undefined && <Text dimColor>#{repo.issue} {repo.issueTitle ?? ''}</Text>}
            {!info && <Text dimColor>no pull request</Text>}
            {repo.touched.length > 0 && <Text>touched: <Text color="ide">{repo.touched.join(', ')}</Text></Text>}
            {repo.isAbiUnbumped && <Text color="error">C ABI files changed, abi.revision not: update header, abi.revision, SDKs and tests together.</Text>}
            {repo.isHypha && <Text color={repo.isStackRunning ? 'warning' : 'subtle'}>{repo.isStackRunning ? 'hypha stack running: test.sh and clean-shm.sh --force are blocked' : 'no hypha stack running'}</Text>}
          </Box>
        )}
      </Box>
    )
  })
}
