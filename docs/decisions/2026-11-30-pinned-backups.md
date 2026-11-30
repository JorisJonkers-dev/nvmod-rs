# Pinned backups, so a saved version survives prune (JorisJonkers-dev/rauls-trusty-toolbox ADR-0025)

- **Question:** the Toolbox saves a version of a profile as an nvmod backup snapshot, and `prune` keeps only the newest
  few and one per day. How does a snapshot that a version depends on survive?
- **Decision:** a profile's backup folder may hold `pinned.json` (`{"schema_version":1,"pinned":["<id>", ...]}`).
  `nvmod_backup::pin`, `unpin`, `pinned` and `remove` manage it. `prune` never removes a pinned snapshot and a pinned one
  does not use up one of the newest `keep_newest`; `list` marks it (`pinned`). `remove` refuses a pinned snapshot.
  `pin` refuses an id that is not one of nvmod's own snapshots. The file is per profile (it moves with the profile's
  backup folder) and is written through a temporary file and a rename.
- **Output:** `nvmod backup list --json` rows (and `nvmod_api::backup::ListOutput`) gain one additive field,
  `pinned` (bool, `false` unless pinned). Readers that ignore unknown fields are unaffected; the golden file
  `crates/nvmod-cli/tests/golden/backup-list.json` is updated.
- **Why:** reusing create, verify and restore keeps one safety path (restore verifies, snapshots the present state and
  rolls back on failure). A second store would copy that logic; the Toolbox's own state file is lost when the Instance is
  copied. The file is next to the snapshots so `nvmod backup list` and a copied Instance agree.
- **Revisit:** when a command-line verb for pinning is wanted (the library is enough for the Toolbox today).
