export type Usage = {
  startedAt: number
  model?: string
  tokens?: number
  window: number
  percent?: number
  usd?: number
  limits: { kind: string; percent: number }[]
}

export type Repo = {
  branch: string
  issue?: number
  issueTitle?: string
  staged: number
  modified: number
  untracked: number
  ahead?: number
  base?: string
  isHypha: boolean
  isStackRunning: boolean
  /** Workspace members with changed paths: crates/<x>, apps/<x>. */
  touched: string[]
  /** The C ABI (hypha_ffi, backend headers) changed while abi.revision did not. */
  isAbiUnbumped: boolean
}

export type CiJob = { name: string; state: 'pass' | 'fail' | 'pending' | 'skip'; url?: string }

export type PrComment = { author: string; body: string; at: string }

export type PrInfo = {
  number: number
  title: string
  state: string
  isDraft: boolean
  url: string
  checks: 'pass' | 'fail' | 'pending' | 'none'
  jobs: CiJob[]
  review?: string
  /** CONFLICTING, MERGEABLE or UNKNOWN. */
  mergeable?: string
  /** BEHIND, BLOCKED, CLEAN, DIRTY, UNSTABLE, ... */
  mergeState?: string
  additions: number
  deletions: number
  files: number
  comments: number
  latest: PrComment[]
}

/** The person's other open pull requests, across the repository. */
export type Mine = { open: number; red: number; drafts: number; ready: number }

export type Pr = { branch: string; info: PrInfo | null }

export type CheckState = 'running' | 'pass' | 'fail' | 'background' | 'stopped' | 'blocked'

/** Which side a check covers: `gate` covers both. */
export type CheckKind = 'rust' | 'cxx' | 'gate'

export type Check = {
  id: string
  name: string
  kind: CheckKind
  state: CheckState
  startedAt: number
  endedAt?: number
  /** Parsed from the output: `214 passed`, `3 warn`, `41/41`. */
  summary?: string
}

/** Edited since the last passing check of that side. */
export type Dirty = { rust: boolean; cxx: boolean }

export type Task = {
  id: string
  subject: string
  status: 'pending' | 'in_progress' | 'completed'
  activeForm?: string
}

declare module 'claude-code' {
  interface PluginState {
    'hypha-hud': {
      usage: Usage | null
      repo: Shaped<Repo | null>
      pr: Shaped<Pr | null>
      mine: Mine | null
      checks: Shaped<Check[]>
      tasks: Shaped<Task[]>
      dirty: Dirty
      minute: number
    }
  }
}
