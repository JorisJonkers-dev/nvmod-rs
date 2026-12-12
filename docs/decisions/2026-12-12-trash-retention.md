# The trash and the journal are kept for a limited time (#337)

- **Question:** every change that removes or replaces something moves the old files to `.nvmod/trash/<journal id>/`
  and nothing removed them again; a forgotten download in `.nvmod/trash/downloads/` had no owner at all. One Instance
  held 23 GiB of trash and 630 journal entries after eleven days. When is a removed thing really removed?
- **Decision:** one retention pass, `nvmod_journal::retention`. Per Profile it keeps the newest 20 completed journal
  entries and every entry younger than 14 days, whichever keeps more, and removes the rest, oldest first, each with
  its trash folder. The number protects only a Profile that still exists (and the entries that name no Profile, a
  schema migration): a delete or rename is journaled under the old name, nothing new is ever journaled there, and so
  its entries would stay for ever with the largest folders the trash holds. Those are kept by age alone. A kept entry
  keeps its trash, so its rollback still restores byte for byte. A trash folder
  without a journal entry is removed. A folder of `.nvmod/trash/downloads/` is removed once it is 14 days old (its
  age is the milliseconds in its name, else the folder's time). The pass never touches an entry whose status is
  `in-progress` or whose `journal.json` cannot be read, nor their trash, and removes nothing outside `.nvmod/journal`
  and `.nvmod/trash`. The journal entry is removed before its trash, so a stop in between leaves a folder the next
  pass removes and never an entry whose files are gone. Once one entry of a Profile goes, every older one of that
  Profile goes too: what remains is always the newest part of the history, so a rollback never steps over a gap.
- **When it runs:** `nvmod_journal::complete` calls it after every journaled change, and `downloads forget` calls it
  too. It remembers in `.nvmod/retention-state.json` when it walked and before when nothing can be due, and skips the
  walk until then; while old entries are kept only by their number it walks at most once an hour. A failure is a
  `tracing` warning and never fails the change. `nvmod_journal::prune` is now the same pass with no days.
- **Settings:** `.nvmod/retention.json`, `{"keep_entries": 20, "keep_days": 14}`, next to `backups.json`; a missing
  file or key takes the default. `nvmod trash clean --keep <n> --days <n>` overrides for one run.
- **Commands:** `nvmod trash` (the size of the trash and what a pass would remove; changes nothing), `nvmod trash
  clean [--dry-run]` (the pass now) and `nvmod trash empty [--dry-run]`. Emptying removes every trash folder and
  every forgotten download, and of each Profile the journal entries up to the newest one that has files in the trash:
  an older entry cannot be rolled back across one whose files are gone. Newer entries stay. All three are the job
  `nvmod_api::trash::pass` (`Action::Report`, `Clean`, `Empty`), whose report holds `trash_bytes`, `removed` and
  `freed_bytes`.
- **Refusals:** `restore_to`, `redo` and `load` of an id that is gone say that the change is no longer kept, with
  the numbers, when the id has nvmod's shape, and "there is no journal" otherwise. `nvmod rollback` with nothing left
  says there is nothing to roll back, as before.
- **Amends:** the rows of `docs/DECISIONS.md` that say "nothing is deleted" or "nothing is removed" about the trash
  (Mod lifecycle #142, downloads "Hide, unhide, forget", profiles "Rename and delete") and
  `2026-11-20-overwrite-commands.md`: the move to the trash still deletes nothing, and the trash is now emptied by
  this rule.
- **Why:** 14 days is the horizon the profile backups already use (`daily_days`), and long enough to notice a wrong
  removal; 20 entries keep undo for a Profile that is seldom changed, however old its last changes are. Age alone
  would leave such a Profile with nothing to undo, a count alone would hold a 19 GiB deleted Profile for as long as
  nobody made 20 more changes. Given up: undo of anything older, and exact sizes. The reported size counts each file
  at its own length, and a trashed Staging tree is hard links to Mod files, so removing it frees less than it
  measures.
- **Revisit:** when the Toolbox wants a size limit as well as an age, or when the hourly walk shows up in a run log as
  slow on a journal of thousands of entries.
