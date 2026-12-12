# Bins — design

**Date:** 2026-12-04
**Status:** approved 2026-12-04 (rev. 3 adds §23 fast creation); **§13's modal bin
editor was superseded on 2026-12-12 by an inline drawer** (SPEC FR-5.3.25)
**Supersedes:** the current "one card = one file" trigger model

## 1. Intent

A hotkey should fire a *family* of sounds (laughs, airhorns, reactions), playing one
at random per press, and never the same one twice in a row while there is a choice.

The user's model: **the triggerable unit is a bin.** A bin owns the card, the name and
the hotkey. The files inside it own their own volume, gain trim and preload flag. A
one-file bin behaves exactly like today's sound card.

This is for streamers and callers who want one key per *idea* rather than one key per
clip, and who use macro pads and Stream Deck (so a single predictable press matters).

## 2. Goals

- Every existing sound becomes a one-file bin; nothing about using it changes.
- One press plays one file from the bin, chosen without immediate repeats.
- Drag is the only editing gesture: onto a card merges, between cards reorders.
- Per-file volume, gain trim and preload eligibility.
- Only the *next* pick is preloaded, so presses stay instant without caching whole bins.

## 3. Non-goals

- Weighted picks, per-bin volume or gain, per-file hotkeys, member names.
- Nested bins, a bin inside two bins, dragging a file out of a bin.
- Empty bins, member reordering, cross-library merges in one gesture.
- Changes to the loop track, devices, themes or the settings screen's field set.

## 4. Approaches considered

- **A. A bin wrapper around the existing `Sound` (picked).** `Bin` owns id, name,
  hotkey, library and card state; `Sound` becomes its member and keeps path, volume,
  trim and preload flag. The playback registry stays keyed by the member id, so voices,
  fades, locks, duration probes and the mixer do not change. Storage gains one nesting
  level. This is the smallest honest change.
- **B. A flat playlist per card with no member ids.** Rejected: per-file state needs
  an id, and the playback registry, file locks and undo all key off one.
- **C. Bins as a separate sidebar object.** Rejected: two kinds of triggerable things
  on screen, and the user's model is one board of bins.

## 5. Model

```
Library (tab)
└── Bin            id, name, hotkey?, library_id, members: Vec<Sound>
    └── Sound      id, path, volume, gain_db, ram?
```

- `App` holds `bins: Vec<Bin>` (flat, like today's `sounds`) and each `Bin` carries its
  `library_id`. Members are nested values, not ids.
- `Bin` also carries runtime-only state: `search_key`, `hotkey_label`, and the ids of
  its last played and armed member (mirrored in the shared `Bins` registry, §6).
- `Sound` loses `name`, `hotkey`, `library_id` and the label caches; its display name
  is the file stem.
- A file may appear in only one bin on the whole board.
- Bin names may duplicate, as sound names do today.
- Bins live in a library and move between tabs exactly as sounds do today.

## 6. Trigger path — the shared `Bins` registry

A hotkey press must not wait for a UI frame. Today the hook thread plays directly
(`hotkeys.rs`: the hidden-window proc calls `playback.play(sound_id)`), and `App` only
flashes the card afterwards. The bag and arm state therefore cannot live only in `App`.

New module `playback/bins.rs`:

```
struct MemberState { id: u64, present: bool, armable: bool }
struct BinState {
    members: Vec<MemberState>,   // board order
    arm_allowed: bool,           // hotkey + active library + global preload switch
    bag: VecDeque<u64>,
    last_played: Option<u64>,
    armed: Option<u64>,
}
pub struct Bins { state: Mutex<HashMap<u64, BinState>>, playback: Arc<Playback> }
```

API:

- `set_bin(bin_id, members, arm_allowed)` — pushed by `App` after any membership,
  hotkey, tab, preload or import change. Keeps `last_played` if that member is still
  present, clears the bag, and re-arms.
- `remove_bin(bin_id)`.
- `play(bin_id) -> Option<u64>` — picks and plays the member, then arms the next.
- `state(bin_id) -> Option<BinRuntime { last_played, armed }>` — for the card and the
  editor.
- `arm_all()` — after a tab switch or preload change: arm the front of every
  `arm_allowed` bin and disarm the rest.

Ownership and locking:

- `App` and `HotkeyService` each hold an `Arc<Bins>`; the hotkey service calls
  `bins.play(bin_id)` from the hidden-window proc, in place of `playback.play`.
- `Bins` calls `Playback` for `play`, `sync_retain`/`set_retain` and `ensure_loaded`.
  `Playback` is unchanged.
- Lock order: `Bins.state` → drop → `Playback.state` → drop → engine. No `Playback`
  call ever happens while the `Bins` lock is held.
- `App` builds the `MemberState` list from its own bins plus `playback.info(id).missing`
  and the member's effective `ram` flag. A `Failed{missing}` event marks that member
  absent in `Bins` (`mark_missing(member_id)`), so later bags skip it.
- `ServiceEvent::Pressed(bin_id)` still wakes the UI to flash the card.

This is the one architectural addition: the pick must be reachable from the hook
thread, exactly like playback is today.

## 7. Pick rule — a shuffle bag

Per bin, in the shared registry (§6), in memory:

- `bag`: a shuffled queue of the bin's present member ids.
- `last_played`: the member id that just played.
- `armed`: the member id whose buffer is being preloaded.

**Trigger:** if the bag is empty, refill it. Pop the front and play it. Set
`last_played`, then arm the new front (§8).

**Refill:** take every present member, shuffle, and if there is more than one and the
shuffled first is `last_played`, swap it with a random later element.

Consequences, all intended:

- A bin of one always plays that file.
- A bin of two alternates.
- A bin of N plays each file once per cycle, never the same twice in a row across the
  cycle boundary, and the order is reshuffled every cycle.
- A member marked missing is not a candidate. The flag is fresh at startup (registration
  stats every file) and refreshed by every failed play, so a file deleted mid-session
  can be picked once, fail, and then be skipped. No syscall is added to the pick.
- If no member is present, a trigger logs `"<bin>" has no available sounds` once and
  plays nothing.
- Editing the membership (merge, remove, add) clears the bag, keeps `last_played` if
  that member is still present, and re-arms.
- Switching tabs keeps the bag and `last_played` for the session. Restart or import
  resets them; the first press after a restart may therefore repeat the pre-restart
  pick.

`last_played` is never written to config: it changes on every press, and saving on every
press would write the board constantly.

## 8. Preload — lookahead, not a cache

- **Arm** = make the next bag member resident. The arm is the bag front, not a fresh
  random draw.
- Before the first press (startup, tab entry, merge, import) arm the front member.
- A member is armable when: its bin is `arm_allowed` (hotkey, active library, global
  preload switch on) **and** the file's `ram` flag allows it (`null` inherits the
  global switch).
- On trigger: play the front (resident if the arm landed, deferred if it is still
  decoding — see below), then:
  - if the **new** front is a different member, drop the played member's buffer with
    `set_retain(played, false)` and arm the new front;
  - if the new front **is** the played member (a one-file bin, or the only present
    member), leave it resident. This is today's behaviour for a one-file card and
    avoids a decode after every press.
- A press while the arm is still decoding **waits for that same decode** (today's
  `pending_play` path). It does not re-roll and does not stream a parallel copy. The
  arm exists to make the common case instant; the cold case is the same as today.
- The existing caps bound the arms: one per bin, counted by the same 16-sound and byte
  caps, the same per-sound 128 MiB bound and the same commit ceiling.
- Eviction is the existing LRU and never touches a playing voice. A budget cut trims
  unplayed arms; the next trigger re-arms.
- Arming uses `sync_retain`, so a refusal sticks per member and is not re-decoded and
  re-logged on every re-arm. `set_retain` is used only for the user's explicit per-file
  toggle in the editor.
- **Known limit:** with more than 16 hotkey bins in one tab, the members past the cap
  are refused `SoundCap` and stream until Reload or a per-file toggle retries them.
  That is today's cap behaviour applied one level up; re-admitting on a freed slot is
  already a `plan.md` item and is not part of this change.

What the user sees: the card chip reads `RAM` when the next pick is resident, `ARMING`
while its decode is in flight, and `DISK` when the bin will stream. The chip is a
status readout; clicking it opens the bin editor (§12). The toolbar pill still reports
cache usage against the caps.

## 9. Drag and drop

A drag carries either **bins** (from the board) or **files** (from Explorer).

| Pointer is over | Modifier | Result |
| --- | --- | --- |
| A bin card | none | Merge every dragged bin into that bin (§10) |
| A bin card | `Alt` | Insert the dragged bins before/after it by which half the pointer is in |
| A gap, the empty area right of/below the grid, or the board margin | any | Insert at the nearest index; empty area appends |
| A library tab | any | Move every dragged bin to that library (unchanged) |
| A file drop, over a bin card | none | Add those files to that bin |
| A file drop, elsewhere on the board | none | Each file becomes a new one-file bin |
| Anywhere else (sidebar, title bar) | any | No-op |

- A drop on a bin that is part of the dragged selection is a no-op.
- Dragging a selected card drags the whole selection. A block dropped on a card merges
  all of it into that card; between cards it reorders as a block.
- The insertion half is left/top for "before", right/bottom for "after".
- Visuals: the merge target tints and shows `+N`; an insertion shows a line between
  cards; `Alt` always shows the line. This is how an 8 px gap is made usable.
- **This deliberately inverts today's gesture**: dropping a card on a card used to
  reorder, and now merges. The user chose this. The insertion line and `Alt` are the
  mitigation, and merge is one undo step (§11).
- Marquee selection keeps its current behaviour: it starts on a press on empty board
  space, and a drop during a card drag does not start one.
- The hit test replaces the current `drop_landing` point-in-rect scan: first find the
  card under the pointer, then decide merge vs insert from `Alt` and the pointer's half;
  with no card, derive the insertion index from the nearest card boundary.

## 10. Merging

Dropping bins onto a target bin:

- Target keeps its name.
- Target keeps its hotkey. If the target has none, it takes the first source hotkey
  in tab order. Every other source hotkey is freed.
- Members are appended in source order; a file already present in the target is
  skipped (counted).
- The source bins are removed from the board. Their files are never touched.
- One log line per merge: `Merged "A" into "B" (3 sounds, 1 duplicate skipped)`.
- The target becomes selected; its bag is cleared and re-armed.
- **Undo:** one `Ctrl+Z` restores every source bin at its old index and removes the
  members it contributed from the target. The target's name, hotkey and members are
  otherwise unchanged.

## 11. Removing, deleting, undo

- **Remove a member** (the editor's `×`): the file leaves the board entirely — the bin
  is its only home. The audio file on disk is untouched. Undoable.
- **Last member removed:** the bin disappears and its hotkey is freed. Undo restores
  the bin with that member.
- **Delete a bin** (context menu, Delete key, multi-select): the whole bin and its
  members leave the board. One undo restores the bin, its members, order and hotkey.
  A playing member is stopped first (`Playback::remove` already does this); an armed
  member is disarmed.
- **Undo is one step**, as today: the last bin delete, member removal or merge. The
  slot is **invalidated** by any later action that would make restoration ambiguous:
  adding, removing or merging bins, moving a bin or member, importing, or deleting a
  library. Volume, gain, rename, hotkey and preload changes do not invalidate it.
  This is a small tightening of today, where only removals ever touched the slot.
- The undo record is an enum, not today's flat `Vec<(Sound, usize)>`:
  `DeleteBin { bin, index }`, `RemoveMember { bin_id, member, index, bin_removed }`,
  `Merge { target_id, sources: Vec<{ bin, index, contributed: Vec<u64> }> }`,
  `Group { new_bin_id, sources: Vec<{ bin, index }> }` (undo puts the sources back and
  removes the grouped bin, §23).
- Removing the armed or last-played member clears that runtime state.

## 12. The card

Same chrome as today, with these changes:

- Title = bin name. Hotkey pill unchanged.
- Multi-file bins show `N sounds` where the volume bar sits; one-file bins keep the
  volume bar (editing that file).
- RAM chip: `RAM`, `ARMING` or `DISK` for the bin's next pick (a readout, not a
  toggle). Clicking it opens the bin editor. Hidden when **Show RAM state** is off.
- Missing members: a small `N missing` badge; the tooltip lists them.
- Progress line and Stop act on the member that is playing. The detail line shows
  `now: <file name>` while it plays and for ~2 s after.
- Context menu: Play, Stop, **Edit bin…**, Set hotkey…, Move N bins to ▸, Remove.
  A one-file bin keeps direct **Set gain…**, **Locate** and **Show in Explorer** on the
  card, because that preserves today's muscle memory; multi-file bins expose those per
  row in the editor.
- F2 renames the bin. Space plays the focused bin. Selection, marquee and drag carry
  bin ids as they carry sound ids today.
- The card needs a member→bin reverse map built once per frame into `board_scratch`,
  then a lookup per member for missing/progress; no per-item allocation.

## 13. The bin editor

A modal (`modal_shell`, anchored on `content_rect`), opened from **Edit bin…** or by
clicking the card's count/chip row:

```
Laughs                                      [Add sounds…]  [Done]
─────────────────────────────────────────────────────────────────
laugh-01.wav    [====volume====]   +0.0 dB   RAM  ⌖      ×
laugh-02.wav    [==volume======]   -3.0 dB   DISK ⌖      ×
missing.wav  ⚠  [==============]    0.0 dB   RAM  Locate ×
```

- Header shows the bin name (read-only; rename from the card).
- One row per member: file name (truncated, tooltip = full path), volume bar, gain
  value (click opens the existing gain dialog for that member), preload toggle, armed
  marker (`⌖` = next pick), Locate when missing, `×` to remove.
- Clicking a row's name plays that member (audition), without touching the bag.
- Add sounds… opens the file dialog and appends new files to this bin; duplicates
  anywhere on the board are skipped.
- The list scrolls; the modal stays within the content area.

## 14. Hotkeys

- One hotkey per bin; the existing capture, blocklist, duplicate-refusal and
  rank-unbind rules apply unchanged, with bins in place of sounds.
- Only the active library's bins are bound.
- Merging frees the source hotkeys and rebinds; undo restores them.
- A bin with no hotkey still plays on click.
- `Space` plays the focused bin; `Stop all` and the tray are unchanged.
- The hook binds `(Hotkey, bin_id)` and calls `bins.play(bin_id)`.

## 15. Search, duplicates, locks, missing files

- Search matches the bin name **and** any member's file name; the bin is shown once.
  `search_key` is rebuilt from the name plus every member's stem.
- Duplicate files are rejected board-wide. This closes today's gaps: `add_files`
  already dedupes, but **relink and normalize do not**. Both must use the same
  canonical key.
- `normalize` compares **normalised path strings** (lowercase, forward slashes,
  trimmed), not the filesystem, so a load never canonicalises over a network share.
  `add_files`, relink and merge use the canonical key.
- Every member holds the same read-only, delete-denying lock as today.
- A missing member is flagged in the card badge and the editor row, skipped by the
  bag, and relinked from the editor row. Missing files never remove a member.
- Deleting a bin releases all its member locks, as deleting a sound does today.

## 16. Storage — schema v3

```json
{
  "version": 3,
  "libraries": [
    {
      "id": 1,
      "name": "Main",
      "bins": [
        {
          "id": 4,
          "name": "Laughs",
          "hotkey": "Ctrl+1",
          "sounds": [
            { "id": 4, "path": "sounds/laugh-01.wav", "volume": 0.8, "gain_db": -3.0, "ram": null },
            { "id": 9, "path": "sounds/laugh-02.wav", "volume": 1.0, "gain_db": 0.0, "ram": true }
          ]
        }
      ]
    }
  ]
}
```

- `LIBRARIES_VERSION` becomes 3; `BUNDLE_VERSION` becomes 2 (a separate stamp).
- `ram: null` still inherits `preload_hotkey_sounds`.
- **Versioned parse is mandatory.** Today `io::load_json` deserialises one shape and
  treats "parses" as success; a v2 file would parse as an empty `bins` list and the
  board would silently vanish. Replace it with a version-aware parser used by the main
  file, `.tmp` and `.bak`: parse to `serde_json::Value`, read `version` (and the shape
  when it is absent), then deserialize v3 or v2 and upgrade. A v2 file is upgraded in
  memory and rewritten as v3 on the next save (which rotates a `.bak`, keeping the old
  file).
- **Bundle parse is two-stage** for the same reason: read `app` and `bundle` first,
  then parse the libraries payload with the version-aware parser. A `bundle: 1`
  payload is upgraded; a newer bundle is refused. A v1 bundle that silently imported
  an empty board would be worse than a refusal.
- **Migration from v2:** every old sound becomes a bin whose `id` and `name` are the
  old sound's, containing one member with the same `id`, `path`, `volume`, `gain_db`
  and `ram`. Existing hotkeys stay on the bin.
- **Normalize:** unique non-zero bin and member ids (separate id spaces, both seeded
  past everything on the board), non-empty bin names, volumes `0..=1`, trims through
  `clamp_gain_db`, blank paths dropped, normalised-path dedupe board-wide (later
  duplicates dropped with one warning), empty bins dropped.
- **Recovery:** a corrupt v3 main still goes through `.tmp` → `.bak` → defaults; a
  recovered v2 sidecar is upgraded by the same parser.
- The settings file does not change and gains no field.

## 17. Runtime and playback

- `App` holds `bins: Vec<Bin>` in place of `sounds: Vec<Sound>`.
- The `Playback` registry stays keyed by member id; `register`, `play`, `stop_sound`,
  `set_volume`, `set_gain`, `set_retain`, `sync_retain`, `ensure_loaded`, `reload`,
  `info` all take a member id.
- `Action` carries bin ids for selection/move/rename/remove, and member ids for
  per-file actions from the editor. `Action::Play(bin_id)` resolves through `Bins`.
- `play_focused` and the missing check must resolve to a member before asking
  `Playback::info`; a bin id would return defaults.
- The card's playing/progress comes from the member the bin played; `App` keeps
  `bin.playing_member: Option<u64>` updated on trigger and cleared on
  `PlaybackEvent::Loaded/Failed`/when the voice ends.
- `stop_all` and the loop are unchanged. Exclusive playback (FR-5.4.1) carries to bins:
  pressing one bin (or the same bin twice) fades every current voice, including the
  previous pick.
- `sync_active_library` becomes: bind hotkeys, lock every member, then call
  `bins.set_bin` for every bin and `bins.arm_all()`. There is no entering/leaving diff;
  the registry re-evaluates every bin from the pushed flags.
- The global "Load hotkey sounds into RAM" switch means "arm the next pick of every
  eligible bin" and still bulk-sets the per-file default for eligible bins in the
  active library.

## 18. Activity log and UI copy

New or changed lines:

- `Merged "<source>" into "<target>" (N sounds[, M duplicates skipped])`
- `Removed "<file>" from "<bin>"` / `Removed N sounds from "<bin>" - Ctrl+Z to undo`
- `Deleted "<bin>" (N sounds)`
- `"<bin>" has no available sounds`
- Refusal lines keep `Refusal::message`; the name supplied is the bin's, so a refused
  arm reads `"Laughs" is too big; Streaming from disk`.

A normal play logs nothing, as today.

Existing copy that counts sounds must switch to bins or members deliberately: the tray
initial tip, the 3-second tooltip, the import confirmation ("N sounds across M
libraries"), the delete-library dialog and note, and the bulk context-menu lines
("Move N bins to", "Remove N bins"). The library-delete dialog's wording needs its own
pass because "sounds" there means members.

## 19. Undefined behaviour, cleared

| Case | Rule |
| --- | --- |
| Drop on a card while the selection includes it | No-op |
| Merge where the target has no hotkey and several sources have one | The first source hotkey in tab order moves to the target; the rest are freed |
| Merge where every source file is already in the target | The source bins still disappear; log says `0 new sounds` |
| Merge across libraries | Impossible from the board; use the tab drop to move, then merge |
| Dropping a file on a card that already has it | Skipped and counted |
| Dragging a file out of the editor | Not supported; remove it and add it again |
| Empty bin | Cannot exist: the last member removal deletes it |
| One-file bin | Always plays it; stays resident; volume, gain and RAM as today |
| One available member in a multi-member bin | It repeats, because there is no alternative |
| All members missing | Trigger logs once, plays nothing; the bin stays |
| Armed member goes missing before the press | Its failed play marks it absent; the next bag skips it |
| Armed member evicted under budget pressure | The press streams it; re-arm afterwards |
| Trigger while the arm is still decoding | Wait for that decode (`pending_play`); never re-roll |
| Remove the armed member | Clear the arm; rebuild the bag |
| Remove the last-played member | Clear `last_played`; rebuild |
| Tab switch away and back | Bag and `last_played` survive; re-arm on return |
| Restart or import | Bag, `last_played` and arms reset |
| Two bins with the same file | Impossible; duplicates are rejected |
| Bin name duplicate | Allowed, as today |
| Marquee vs drop on empty space | A press starts a marquee; a drop during a drag appends |
| Delete a bin that is playing | Stop its voice, then remove |
| Delete a bin that is armed | Disarm, then remove |
| Undo after another board edit | The undo slot is invalidated (see §11) |
| Import a v1 bundle | Libraries are upgraded v2→v3; settings unchanged |
| Export during a merge undo | Exports the current board; undo history is not exported |
| Group with fewer than two bins selected | Disabled (`Ctrl+G` and the menu item do nothing) |
| Group while a member is playing | The voice keeps playing; members keep their ids |
| Group name and position | First selected bin's name and index; the rename modal opens prefilled |
| Group hotkeys | The first selected hotkey moves to the new bin; the rest are freed |
| `Ctrl+Shift+O` with one file | A normal one-file bin |
| `Ctrl+Shift+O` with files from different folders | The default name is `New bin` |
| `Ctrl+Shift+O` with only duplicates | No bin is created; the summary says all were skipped |

## 20. Test plan

- Bag: single member; two members alternate; N members cover every member once per
  cycle; no first-of-cycle repeat unless one member; missing members skipped; refill
  after membership change avoids the last played.
- Trigger: resolves on the hook thread path; a press during a pending arm defers; the
  played member is disarmed only when the next differs.
- Merge: name/hotkey rule, append order, duplicate skip, source removal, undo restore,
  undo invalidation by a later edit.
- Drop targeting: card → merge, gap → insert, `Alt` → insert, empty → append, own-block
  → no-op, block merge.
- Removal: member leaves the board; last member deletes the bin; undo both.
- Storage: v2 → v3 migration preserves ids, names, hotkeys, volumes, trims, `ram`; a v2
  `.bak` recovers; dedupe; empty-bin drop; bundle v1 → v2 upgrade; a newer bundle is
  refused; a v1 bundle never imports an empty board.
- Preload: one arm per eligible bin, armed member is the bag front, one-file bin stays
  resident, ineligible front streams, refusal sticks per member, cap counts arms.
- Hotkeys: merge frees source chords; undo rebinds; conflicts rank by bin order.
- UI geometry: multi-file card without a volume bar keeps the grid aligned; editor
  rows stay within the modal.

## 21. Left to the builder

- Exact `Bin`/`Sound` field layout and id allocation (two counters, both seeded past
  existing ids).
- Where the version-aware parser lives and how `io::load_json`'s callers change.
- The merge-undo record shape and the invalidation call sites.
- The drop hit-test geometry and the merge/insertion visuals.
- Editor row layout within the existing `settings_row`-family geometry rules.
- Whether `Bins` exposes `mark_missing` as a push from `App` on `Failed` or polls
  `Playback`; both are valid, keep one.

## 22. Risks accepted

- **Merge is destructive to a shell** (name and possibly hotkey) and one undo step.
  Chosen by the user over a modifier or a confirmation.
- **Exclusive playback** cuts the previous pick when the same bin is pressed again.
  Settled in SPEC FR-5.4.1; a family of reactions may feel it more than single sounds.
- **The 16-arm cap** means a very large tab streams some bins until Reload (see §8).
- **Decode work per press** for a multi-member bin: the played member is dropped and
  the next is decoded during playback. This is the requested memory trade-off; the
  loader is serialised, so a rapid-fire sequence can press before the arm lands and
  falls back to the pending-decode path.
- **Merge hotkeys are freed without a parking lot.** The log names them; the user can
  rebind.

## 23. Fast creation of multi-file bins

Three ways, each covering a different starting point. Together they make the common
cases one gesture; none adds a second board concept.

**1. Group the cards you already have** — the primary path.

- Select two or more bins and press `Ctrl+G`, or right-click → **Group into bin…**.
- The new bin takes the **first selected bin's name and position** (tab order), then
  the rename modal opens prefilled, so naming it is one keystroke away.
- The new bin takes the **first selected hotkey** in tab order; the other source
  hotkeys are freed, exactly like a merge.
- Members are appended in tab order. Duplicates cannot exist (board-wide rule), but
  the merge path still skips them defensively and counts.
- Playback is not interrupted: members keep their ids and paths, so a voice that is
  sounding keeps sounding; the registry does not care which bin owns it.
- Undo is one step: the sources are restored and the new bin disappears (§11).
- Disabled with fewer than two bins selected.

**2. Add new files as one bin** — `Ctrl+Shift+O`, or the board context menu →
**Add sounds as one bin…**.

- Opens the normal multi-select file dialog.
- All chosen files become one new bin at the end of the active library.
- The default name is the **common parent folder's name** when every file shares one
  (a folder of laughs becomes `laughs`), otherwise `New bin`; the card is selected so
  `F2` renames it immediately.
- With one file selected it is a normal one-file bin, so the shortcut is always safe.
- Duplicates are skipped and counted in the usual summary line.
- This is deliberately separate from `Ctrl+O`: that keeps its "one card per file"
  meaning, and nobody's habit changes by accident.

**3. Fill a bin in place** — the paths that already exist in this design.

- Drop files or a folder onto a card: supported files are added to that bin (a folder
  is expanded one level). This is also how a bin is created from a folder in two steps:
  a file makes the card, the folder fills it.
- **Add sounds…** in the bin editor appends to the open bin.
- Dropping a bin onto a bin merges (§10).

The three together mean you never have to open the editor to *create* a bin: group
existing cards, add a batch from disk, or drop onto a card.

## 24. Docs to update when this lands

`SPEC.md` (5.2, 5.3, 5.5, 5.7, 6.2, 6.4, 7, 9, 11), `AGENTS.md` (§2.4, 2.5, 2.8, 3, 5,
7), `sounddeck/ARCHITECTURE.md` (§3, 4, 6, 7), `sounddeck/README.md`,
`QA-CHECKLIST.md`, `plan.md`.
