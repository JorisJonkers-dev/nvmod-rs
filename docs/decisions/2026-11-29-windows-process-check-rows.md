# The Lock and Restore rows describe the Windows process check (#306)

- **Question:** #306 made `pid_alive` look the pid up in the Windows process list and edited the Lock and Restore rows of
  `docs/DECISIONS.md` to say so. That file is frozen history (`docs/decisions/README.md`; `scripts/repo_guards.py
  decisions` fails when it grows, and it only counts lines, so an edit in place went through). Where does that
  text belong?
- **Decision:** It is recorded here and amends the two rows. On Windows a holder of `.nvmod/lock` is judged by the
  process list read through `sysinfo` (MIT, a safe API; `unsafe` stays forbidden): a pid that is not in the list is
  gone and its lock is replaced with an info line; a list that lacks nvmod's own process could not be read and judges
  nothing dead; pid 0 is never alive. So the Lock row's "on Windows a lock is never judged dead" and the Restore
  row's "on Windows a holder always reads as alive" no longer hold. The two rows of `DECISIONS.md` as #306 left
  them are not touched again here.
- **Why:** New decisions are one file each, so parallel pull requests do not conflict.
- **Revisit:** no.
