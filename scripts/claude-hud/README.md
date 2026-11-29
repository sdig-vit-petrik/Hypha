# hypha-hud

A Claude Code mod that shows the state of a hypha work session under the prompt.
It is opt-in. It changes no build, test or agent hook.

## Install

The repository root holds a marketplace file, `.claude-plugin/marketplace.json`.
From a checkout, at a Claude Code prompt:

```
/plugin marketplace add /path/to/Hypha
/plugin install hypha-hud@hypha
```

A folder marketplace is read from the checkout itself.
After a `git pull`, run `/reload-plugins` to load the new version.
Without a checkout: `/plugin install hypha-hud --marketplace sdig-vit-petrik/Hypha`.

## What it shows

The status line has three rows. A row drops its last parts when the terminal is narrow.

1. The model, the context window's fill, the estimated cost, the session's length and the rate-limit windows.
   The fill turns amber at 70% and red at 85%. The cost is the client's estimate, not the bill.
2. The branch, the issue its name carries (`<type>/<N>-slug`), commits ahead of the base, and staged, modified and untracked counts.
   Then the pull request: draft or ready, CI jobs passed of all, the first failing job, conflicts, review, comments and size.
   Then the crates and apps the branch touches, your other open pull requests, and whether a `hypha launch` stack runs.
3. The last gate, Rust and C++ check, with what its output says: `214 passed`, `ctest 39/41`, `2 err · 3 warn`.
   A warning follows when Rust or C++ files were edited after the last passing check of that side.
   Another follows when `crates/hypha_ffi/src/` or `hypha/backend/` changed while `abi.revision` did not.
   Then the task list's progress.

`/hud` opens a pane with the context window by category, the last ten checks, the tasks, each CI job with its link, and the latest comments and reviews.

A toast appears when CI fails or turns green, when the pull request conflicts, is approved, gets changes requested, gets a comment or is merged.

## How it reads them

- Checks are the Bash calls the session runs in the foreground.
  `cargo test|nextest|clippy|build|check|miri`, `ctest`, `cmake --build`, `ninja`, `make`, `check.sh`, `test.sh` and `mutants.sh` count.
  A run in the background shows as `◌` with no result.
- A crate-scoped run (`-p`) or a filtered ctest (`-R`) does not clear the edited-since warning.
- Output cut by `| tail` can hide the counts; the exit status still decides pass or fail.
- `gh pr view` runs every 2 minutes, every 45 s while CI is pending, and after `git push` or `gh pr`.
  `gh pr list --author @me` runs every 10 minutes. `gh issue view` runs once per issue.
- The ABI warning compares paths only. A comment-only header change raises it too.

## Develop

```
claude plugin validate scripts/claude-hud
claude plugin test scripts/claude-hud
claude --plugin-dir scripts/claude-hud
```

`hooks/parse.ts` holds the command, output and path rules; `hooks/parse.test.ts` tests them.
`hooks/register.tsx` gathers the state and draws the status line and the pane.
