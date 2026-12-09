---
name: work-ready
description: "Owner-started run that works the Ready column of board 4 without supervision: subagents implement, the lead commits, pushes and opens draft PRs."
disable-model-invocation: true
---

# Working the Ready column

The owner starts this run by typing `/work-ready`. While it runs, the owner allows commits, pushes and draft PRs for Ready cards, and allows subagents. The allowance ends with the run. It never covers a merge, a force push, a Backlog card or a change that needs structural approval.

You are the lead. Subagents do bounded work. You decide placement, review every diff, run the final checks, commit, push and open PRs. Do work yourself when briefing a subagent would cost more than doing it.

## Setup

1. Read the board, not the issue list:
   `gh project item-list 4 --owner sdig-vit-petrik --format json --limit 200`
   Keep the cards whose Status is Ready. Order them by board Priority (P0 first), bugs before features.
2. Count this run's open draft PRs. Stop when 5 are waiting for review: the owner reviews them before more arrive.
3. Use the one dev worktree, `/Users/vitpe/git/Hypha/.claude/worktrees/wt-dev`. If it is missing, create it once: `git worktree add --detach /Users/vitpe/git/Hypha/.claude/worktrees/wt-dev origin/develop`. Never create a worktree per card, and never move it: its build caches hold the path. Never use `isolation: "worktree"`: it cuts from `main`, not `develop`.
4. Check the host: `pgrep -fl "hypha launch"`. If the owner's stack runs, host tests go through `cargo nextest` or carry `HYPHA_DOMAIN=t_<name>`.

## Batching

Put cards in one branch and one PR only when they touch the same code and one review covers them. Name every issue in the PR body (`Fixes #A`, `Fixes #B`). Keep the PR within the owner's size gates. Unrelated cards get their own PRs.

## Per card or batch

1. Move the card to In progress.
2. Follow the `start-issue` skill in the dev worktree: read the issue and its handoffs, find earlier work, cut the branch with `--no-track origin/develop`.
3. Answer the four placement questions of `AGENTS.md` yourself. If the card needs a new module, a new public C ABI symbol, a change over the CI size gate (400 net production lines or 800 in all) or a new dependency, it needs the owner's yes. Post the question on the issue, follow `pause-issue`, move the card back to Ready and take the next card.
4. Delegate by the table below. Give each subagent the issue number, the worktree path, the files it owns, the placement you chose and the checks to run.
5. Review the staged diff. Run `python3 -I /Users/vitpe/git/Hypha/scripts/affected.py --run` and read each `RESULT` line.
6. Commit (`<scope>: <what>`, ending `Fixes #N` or `Refs #N`), push the branch, open a draft PR with the template in a `--body-file`. Mark it ready once its local checks pass. Move the card to In review.

## Model per task

| Task | Model |
|---|---|
| Reading issues, PRs and board state; summarizing logs; running `affected.py`, `format.sh`; filling the PR template | haiku |
| Implementing a card in Rust or C++; writing tests; fixing a failing check | sonnet |
| A placement or design question you cannot settle; a fix that failed twice | fable, as adviser only |
| Placement, review, integration, commits, pushes, PRs | you |

Start with the cheaper model. Move up only when its result shows it is not enough.

## Subagent rules

Put these in every brief:

- Work only in the dev worktree, with absolute paths.
- `git add` the changes. Never commit, switch branches or push.
- Run every heavy command (cargo build, clippy, test, nextest; cmake, ctest; `build.sh`, `test.sh`, `check.sh`, `format.sh`) as `lockf /Users/vitpe/git/Hypha/.claude/worktrees/build.lock <command>`, with at most 6 jobs.
- Report the diff summary, the checks run and their `RESULT` lines, and anything not verified.

At most two subagents run at once: one theme agent that edits and builds, and one read-only haiku task beside it. Never two that edit or build: the cards share one worktree and one build.

## Inline or theme agent

- Work a card inline when it is small (about 50 lines or less), when diagnosis is most of the work, or when you already hold its context.
- Give a batch of related cards to one sonnet theme agent, for example transport, replay, gateway or the C++ SDK. Brief it once with the theme, the crate's `AGENTS.md` and the cards in order. Resume it with SendMessage for the next card of the batch, so it keeps the context it built. Review and commit between cards.
- End the theme agent when its batch is done. Start a fresh one for the next theme.

## When to stop

Stop the whole run, follow `pause-issue` for the current card, and report to the owner when:

- the Ready column is empty;
- 5 draft PRs from this run wait for review;
- a hook blocks a call and its message gives no way forward;
- a check still fails after two fix attempts, one of them with the adviser;
- a card's branch conflicts with someone else's open work;
- the build or the host misbehaves (stale shared memory that `./clean-shm.sh` does not clear, a full disk).

A card that only needs the owner's approval is parked, not a reason to stop.

## Report

End with one list: each card, its PR, the checks run with their `RESULT` lines, what is not verified, and the questions waiting for the owner.
