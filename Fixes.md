# Fixes

User-reported bugs and change requests. This is a **current-state list**: an item
lives under *Open* until code and commit both exist, then it moves to *Shipped* with
the commit that did it. Nothing is kept here as a request for work that already
shipped — re-reporting a shipped item is a doc bug, not a task.

Verified against the tree at the 2026-12-04 contradiction pass (0.6.0).

## Open

None.

## Shipped

| Report | Resolution | Commit |
| --- | --- | --- |
| The tooltip on the minimize button always said "Hide to tray". | `WindowButton::Minimize` now picks its tooltip from `hide_to_tray` (the effective minimize-to-tray state): "Hide to tray" when tray hiding is on, "Minimize" when the button really minimizes to the taskbar (`app.rs`, `window_button`). Closing is always Quit, so this is about the minimize button only. | `db45722` |
| Closing a library with no sounds still asked which library to move the sounds into; the dialog should be skipped when the library is empty. | `delete_library` checks for sounds first and applies `LibraryDeleteOutcome::Remove` straight away, so the dialog never opens for an empty library. `confirm_delete_library` keeps the active-tab fallback, stop-all, undo clearing and sync. The log line drops the "removed 0 sounds" suffix. | `55445f5` |
| Remove the Output devices section from Settings — redundant. | The Output devices group is gone from Settings; device choice lives only where it is used, on the board sidebar (slot, volume, link, Refresh devices). Device changes are reported through the activity log. | `db45722` |

That same commit also fixed the Close button's label, which came from the same round of reports.

## Reporting a new item

Add it under *Open* with what you saw and what you expected. It moves to *Shipped*
in the same commit that fixes it — hash included — so this file can never again
describe behaviour the build does not have.
