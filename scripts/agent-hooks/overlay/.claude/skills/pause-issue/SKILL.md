---
name: pause-issue
description: Use when work on a hypha issue stops before it is done: the session ends, the context is nearly full, or the owner switches tasks. Writes the state to the issue on GitHub so the next session (any agent) starts from it.
---

# Pausing an issue

The next session reads the issue, not this conversation. Put the state there.

1. Commit what is finished on the branch (`Refs #N`), and push the branch if the owner allows pushes for it. Leave nothing important only in the working tree; say what is uncommitted if something must stay so.
2. Write the handoff to a file and post it:
   `gh issue comment N --body-file <file>`
3. The comment, in plain short sentences:

   ```
   Handoff <YYYY-MM-DD>

   Branch: <branch> at <short sha>, PR #<n> (draft) or none.
   Done: <what works, with the checks that showed it>.
   Not done: <what remains, in the order to do it>.
   Open questions for the owner: <each one, or none>.
   Traps found: <what cost time and how to avoid it>.
   Next command: <the first command the next session should run>.
   ```

4. Facts only: name the checks that ran and their `RESULT` lines. Write "not verified" beside any claim no check backs.
5. A lasting rule learned here belongs in `AGENTS.md` or a crate's `AGENTS.md`, not only in the comment. Propose it to the owner.
