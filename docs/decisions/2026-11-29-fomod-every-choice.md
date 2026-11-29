# A FOMOD caller can ask every real choice

- **Question:** the installer works out a group without asking when its author marks one option Recommended (or it can
  be settled in another way), and the step-by-step stream skips a step whose groups are all settled. Most installers
  mark a default, so a person who installs a Mod was never shown their choices. How are they offered without changing
  an install that nobody answers?
- **Decision:** `fomod::NextRequest` has `every_choice` (off by default; `Session::next_with` and
  `Module::next_with` in the library). With it, a group that is not answered yet and has more than one valid answer is
  open, whatever the types say. Its `decided` is empty, and its options are ticked from `previous`, else the Required
  and Recommended ones. A group with one valid answer (`SelectAll`, a Required option in a group of one choice, a
  single usable option that must be chosen) stays settled, and a step without a choice is still skipped. A type that
  is not known counts as usable. In the same step, later groups are still judged by the flags of the inferred
  picks, as before. `install`, `--answers`, the terminal prompt, reinstall and reconfigure do not change.
- **Why:** the rule that nothing is asked without need is right for unattended installs (Mod lists, reinstall) and
  wrong for a person at an installer, where other Mod managers show every page. Off by default keeps saved answers and
  plans as they are.
- **Revisit:** when a group's options must follow a choice made in another group of the same page before the page is
  answered.
