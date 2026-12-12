---
name: start-issue
description: "Use when starting work on a hypha GitHub issue or board card (work on issue N, pick up the next card). Reads the issue's context from GitHub and cuts the branch."
---

# Starting an issue

GitHub holds the context of the work: the issue says why, its comments say what was learned, and a linked PR says what was tried. Read it before the code.

1. Read the issue whole, comments included:
   `gh issue view N --comments`
   A comment headed `Handoff` is the state the last session left (see the `pause-issue` skill). Start from it.
2. Find earlier work on it:
   `gh pr list --search "N in:body" --state all`
   and `git branch -r --list "*/N-*"`. Continue an open branch rather than cut a second one.
3. Check the host: `pgrep -fl "hypha launch"`. If the owner's stack runs, host tests go through `cargo nextest` or carry `HYPHA_DOMAIN=t_<name>`.
4. Cut the branch from develop, untracked:
   `git fetch origin develop && git switch -c <type>/N-<slug> --no-track origin/develop`
   `<type>` is feat, fix, refactor, docs, test or chore.
5. Before code: answer the four placement questions of `AGENTS.md`. A new module, a new public C symbol or a change over the CI size gate (400 net production lines or 800 in all) needs the owner's yes first.
6. While working, `python3 -I scripts/affected.py` names the checks for the change; read the `RESULT` line of each script.
7. Finish with a draft PR whose body follows `.github/PULL_REQUEST_TEMPLATE.md` and holds `Fixes #N` (or `Refs #N` for part of it), passed with `--body-file`.
