# The conditions of a FOMOD page count straight inside `visible`

- **Question:** which form of a step's `visible` is read?
- **Decision:** `visible` is itself a group of conditions with an `operator` (And unless it says Or), as the published
  schema has it (`compositeDependency`). A `dependencies` element inside it is one more group, so the wrapped form is
  read too. A `visible` without a condition shows the step, whatever its operator.
- **Why:** only the wrapped form was read. A step with its conditions straight inside `visible` was always shown, so a
  person got pages, and the Mod got files, that belong to another answer. Five of eight public installers looked at
  use the plain form, and the other three the wrapped one. A saved answer to such a page that its conditions now hide
  is dropped from the counted answers, like any answer to a hidden step, so a reinstall may leave its files out.
- **Revisit:** no.
