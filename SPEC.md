# SoundDeck — Application Specification

| | |
| --- | --- |
| Document | `SPEC.md` |
| Describes | SoundDeck 0.6.0 |
| Status | Living document; update it with the code |
| Keywords | **MUST**, **SHOULD**, **MAY** as defined in RFC 2119 |

This is the behavioural contract. `sounddeck/README.md` is the user manual that ships in
the release zip, `README.md` is the project page, `ARCHITECTURE.md` is the implementation
map, and `plan.md` (local, untracked) is the current work list.

---

## 1. Purpose

SoundDeck is a portable Windows soundboard. It plays short sounds and one looped track,
routed to two independent output devices, triggered by global hotkeys that never steal
the keystroke from the focused application.

The target user is a streamer or caller who needs separate mixes: one output for voice
chat (typically a virtual cable), one for the local monitor, with the looped track able
to go to either, both, or neither.

**Settled decisions — intentional behaviour, do not "fix" without changing this
specification:**

- **Pass-through hotkeys** (FR-5.7.2): the focused application always receives the
  triggering keystroke. A hotkey that plays a sound also types its key elsewhere.
  This is a product decision, not an omission.
- **Exclusive playback** (FR-5.4.1): every new trigger fades out all current voices,
  including a retrigger of the same sound. Voices overlap only for the 5 ms fade-out.
  Also a product decision.

## 2. Scope

**In scope**

- Sound libraries with per-sound volume, gain trim, hotkey and RAM-preload behaviour.
- Two output slots with independent devices, volumes, link and master gain.
- A single streamed looping track with independent level and routing.
- Global hotkeys that pass through to the focused window.
- Tray residency with configurable minimize behaviour.
- JSON themes, JSON config, everything portable beside the executable.
- Measured idle/active CPU and memory budgets (§8).

**Out of scope** — see §10.

## 3. Definitions

| Term | Meaning |
| --- | --- |
| **Sound** | One audio file registered in a library. |
| **Library** | A named list of sounds shown as one tab. |
| **Voice** | One in-flight playback of a sound inside the mixer. |
| **Slot** | One of the two outputs: `Monitor` or `Cable`. |
| **Ring** | Fixed 0.15 s FIFO between the mixer thread and a device thread. |
| **Master gain** | Global gain in dB applied to both mixes after the loop is mixed in. |
| **Loop track** | The single looping file, streamed from disk, not preloaded. |
| **Pass-through** | The focused application still receives a key that triggers a hotkey. |
| **Hidden** | Parked in the tray: minimized, no taskbar button, painting skipped. |

## 4. Platform and environment

| ID | Requirement |
| --- | --- |
| ENV-1 | Windows 10 1809 or newer, x86-64. WASAPI shared mode only. |
| ENV-2 | Portable: no installer, no registry writes, no `%APPDATA%` state. All user state lives in `config/` beside the executable. Diagnostics logs are the only files written elsewhere: `%TEMP%` for `--stats`, and `%TEMP%` as the `crash.log` fallback (FR-5.12.5). |
| ENV-3 | The folder MUST be movable; paths inside it are stored relative while the file still resolves. |
| ENV-4 | No network access at runtime. No telemetry, no accounts, no update checks. |
| ENV-5 | One instance per executable path; a second launch brings the first back from the tray, focuses it, and exits. |
| ENV-6 | Audio decoding uses Symphonia only. FFmpeg is not a dependency. |
| ENV-7 | Distribution is a zip containing `SoundDeck.exe`, `README.md` (the manual), `LICENSE` and `Satoshi-FFL.txt` at its root; no installer, no user config, no audio. `config/themes/` is seeded on first launch (FR-5.10.1). |
| ENV-8 | The UI targets 100 % Windows scaling; other factors MUST remain usable, not pixel-perfect. |

## 5. Functional requirements

### 5.1 Lifecycle

| ID | Requirement |
| --- | --- |
| FR-5.1.1 | Startup MUST load config, install themes, build the sound registry, open both outputs and start the hotkey/tray service before the first frame. |
| FR-5.1.2 | Startup failures MUST be reported in the activity log; the app SHOULD still open with the remaining devices. |
| FR-5.1.3 | Closing the window (custom close button, `Alt+F4`) MUST save and quit. There is no close-to-tray. |
| FR-5.1.4 | Dirty state MUST be persisted within 700 ms of the last change, and forced on hide, quit and `on_exit`. |
| FR-5.1.5 | Saves MUST be atomic (temp file + rename) with one rolling `.bak`. |
| FR-5.1.6 | A panic in a worker MUST NOT be the normal failure path; workers return errors through their event channel. |

### 5.2 Libraries

| ID | Requirement |
| --- | --- |
| FR-5.2.1 | A fresh config MUST contain one library named `Main` (id 1) and no bins. |
| FR-5.2.2 | Libraries MUST be addable, renamable and deletable; the last remaining library MUST NOT be deletable. |
| FR-5.2.3 | Deleting a library MUST ask, in a confirmation dialog, whether to move its bins to a remaining library the user chooses or to remove the bins from the board; cancelling MUST leave the library untouched. Removing bins MUST NOT touch their files (FR-5.3.14). The dialog MUST NOT be shown when the library holds no bins — there is nothing to move or remove, so it is deleted straight away and the log line names it as `Deleted "<name>"` with no count. |
| FR-5.2.4 | Exactly one library is active at a time; the active tab is persisted. |
| FR-5.2.5 | The active library selects which bins are shown and which hotkeys are registered. |
| FR-5.2.6 | Bins MAY be dragged between libraries and reordered inside one. |
| FR-5.2.7 | A library's board is an ordered list of bins. Selection, dragging, the RAM pill and undo address bins; levels, trims and preload flags live on the files inside them (FR-5.3.4). |

### 5.3 Bins and sounds

A **bin** is the triggerable unit: one card, one name, one optional hotkey, and one or
more **members** (audio files). A press plays one member. A one-file bin behaves exactly
like the old single-sound card.

| ID | Requirement |
| --- | --- |
| FR-5.3.1 | Sounds MUST be addable from a file dialog and by dropping files or folders onto the board. Each added file becomes its own one-file bin. `Ctrl+Shift+O` (or **Add sounds as one bin…**) MUST make one bin from any number of chosen files. |
| FR-5.3.2 | Supported extensions: `wav, mp3, ogg, flac, m4a, aac, aif, aiff`. |
| FR-5.3.3 | Duplicates MUST be rejected by canonical path board-wide, including the same file reached through a different case or path form; the same file MUST NOT sit in two bins. |
| FR-5.3.4 | A **bin** MUST have: id, display name, library, optional hotkey, and an ordered list of one or more members. A **member** MUST have: id, path, volume in `0..=1`, trim in dB (FR-5.3.17), and an optional RAM preload flag. |
| FR-5.3.5 | RAM preload is per member and MUST only be meaningful inside a bin with a hotkey; clearing the bin's hotkey clears every member's flag. |
| FR-5.3.6 | A member whose file is missing MUST be marked in the UI (the card's missing count and tooltip, the drawer row). Triggering a bin whose every member is missing MUST log `"<bin>" has no available sounds` once and play nothing; relinking is offered per member (the drawer, and the one-file bin's context menu) and MUST NOT open a dialog on its own. |
| FR-5.3.7 | Removing bins or members MUST be undoable once: `Ctrl+Z` restores the last bin delete, member removal, merge or group at its original position. Adding, removing, merging, grouping, moving, importing or deleting a library replaces the slot; volume, trim, rename, hotkey and preload changes do not. |
| FR-5.3.8 | Search MUST filter the active library by bin name **and** by every member's file name, case-insensitively, and show a matching bin once. |
| FR-5.3.9 | Board layout MUST support grid and list; the choice is persisted. |
| FR-5.3.10 | The 20-minute limit applies to **preloading** only: a member longer than 20 minutes cannot be kept in RAM and streams from disk instead. It MUST NOT be rejected from the board for its length alone. |
| FR-5.3.11 | Preload is a lookahead, not a cache of the whole bin. Only the next pick (the bag front) of an eligible bin is kept resident; a member is eligible when its bin has a hotkey, is in the active library, and the member's flag is on. A one-file bin stays resident across presses. Resident audio MUST stay within the RAM budget and 16 residents; a single sound may use the whole budget but never more than 128 MB, so one trigger cannot spike the process. Lowering the budget trims the cache at once, but MUST NOT evict a sound that is currently sounding. Admission MUST be decided on the **decoded** byte count: the container estimate is only a fast reject for a clearly oversized file (5 % tolerance), and a member whose container reports no duration MUST be decoded and weighed rather than refused. A refusal the cache cannot pay for MUST evict nothing, MUST skip that member while the rest of the batch continues, and MUST be logged once per verdict — re-arming the same member (the tab-switch or membership sync) MUST NOT decode or log it again, and the verdict MUST survive leaving and re-entering the library. |
| FR-5.3.12 | A member that is not resident MUST stream from disk through a bounded channel. It MUST NOT be fully decoded into memory in order to be played once. |
| FR-5.3.13 | The stream channel MUST default to 8 chunks of 1024 frames (~170 ms) and MUST be raised to 16 only if the `--stats` underrun counter or a listening test shows cracks. |
| FR-5.3.14 | SoundDeck MUST NOT create, rename, move or delete audio files. Renaming a bin, merging, grouping or removing a member changes the board only. |
| FR-5.3.15 | Every configured member file MUST be held open for reading with delete sharing denied, so Windows refuses rename and delete until it leaves the board or the app exits. Reads and writes by other processes stay allowed. |
| FR-5.3.16 | If the volume disappears, a resident member MUST play from memory; a non-resident member MUST be reported as missing, with no panic and no loss of the other members. |
| FR-5.3.17 | A member MUST have a trim in dB, `-12..=+12` (default `0`), applied as a linear multiplier on top of its stored volume. The trim MUST apply when the member starts and to a voice that is already sounding when it changes; a boost that would exceed full scale is clipped by the mix, never rejected. `engine::clamp_gain_db` is the only range clamp (used by `effective_gain`, storage normalisation and the dialog); a value stored under the old `-24` floor loads clamped at `-12`. |
| FR-5.3.18 | The trim MUST be set from the one-file bin's context menu or the drawer row (**Set gain…**), which opens a dialog with a slider and an editable numeric field over `-12..=+12 dB` in 0.5 dB steps, plus OK and Cancel. Nothing is applied before OK: Cancel, `Esc`, the close button and a backdrop click MUST leave the trim untouched. Non-numeric input MUST be ignored (the pending value stands) and an out-of-range number MUST clamp. The sign MUST always be shown (`+3.0 dB`, `0.0 dB`). |
| FR-5.3.19 | **Show in Explorer** MUST select the file through the shell namespace (`SHParseDisplayName` + `SHOpenFolderAndSelectItems`), not an `explorer.exe /select,` command line, so spaces, commas, unicode and long paths all land on the file. It MUST run off the UI thread and report failures in the activity log; when the file is gone it MUST open the containing folder. |
| FR-5.3.20 | The board MUST support multi-selection of bins. A plain click plays the bin and collapses the selection to it. Ctrl+click toggles one. Shift+click selects the visible range from the anchor. A drag that starts on empty board space selects every card it touches. Delete, **Move to** and **Group into bin** act on the whole selection, and dragging a selected card drags the whole block. A right-click outside the selection picks that card first. Selection is cleared on tab switch, on import, and when a filter hides a selected bin; it is not persisted. |
| FR-5.3.21 | **Pick rule.** Each bin holds a shuffled bag of its present members. A trigger pops the front and plays it; when the bag empties it is reshuffled for the next cycle with the just-played member kept out of the first slot. A bin therefore plays every member once per cycle, never the same member twice in a row across a cycle boundary unless it has only one present member, and a one-member bin always plays it. Missing members are skipped. Editing membership clears the bag but keeps the last play out of the first slot; a restart or import resets the bag. A press while the front is still decoding waits for that decode and never re-rolls. |
| FR-5.3.22 | **Merge.** Dropping bins on a card appends their members in tab order (duplicate files skipped), keeps the target's name and hotkey, and gives a target with no hotkey the first source chord in tab order; the other source chords are freed and the source bins leave the board. A block dropped on a card merges every selected bin. One undo restores the sources at their old positions, removes the members they contributed, and gives back a borrowed chord. |
| FR-5.3.23 | **Group.** `Ctrl+G` (or the context menu's **Group into bin…**) with two or more bins selected creates one new bin at the first selected position, with the first selected bin's name and hotkey, the others' members appended in tab order, and the rename dialog prefilled. The other source chords are freed. One undo restores the sources and removes the grouped bin. |
| FR-5.3.24 | **Drag and drop.** Dropping on a card body merges; holding `Alt` over a card inserts before or after it by which half the pointer is in; a gap, margin or empty board area inserts at the nearest card boundary; a library tab moves the bins there. Releasing outside the board view (sidebar, toolbar, status bar) MUST cancel the drag and change nothing. Dropping a block on one of its own cards is a no-op. Dropping files or a folder on a card appends them to that bin; dropping them elsewhere creates one-file bins. The target card tints and shows `+N` for a merge; an insertion shows a line. |
| FR-5.3.25 | **Bin drawer.** The card's `N sounds` control (or the RAM chip, or the context menu's **Edit bin…**) MUST expand an **inline drawer** under the card or row — not a modal — with one row per member: file name (tooltip = full path; clicking auditions that member without touching the bag), volume bar, gain value opening FR-5.3.18, per-member preload toggle, an armed marker for the next pick, **Locate** when missing, and a remove button. **Add sounds…** appends files (duplicates skipped) and **Done** closes. The card stays visible and playable while the drawer is open; only one drawer is open at a time; `Esc` closes it. The drawer closes when its bin is deleted, moved to another tab, or hidden by a filter. |
| FR-5.3.26 | Removing a member takes it off the board entirely (the file is untouched); removing the last member deletes the bin and frees its hotkey. Both are one undo step. |
| FR-5.3.27 | The card MUST show the bin name and its hotkey; a multi-file bin shows `N sounds` where the level bar sits, as a control that opens the drawer, and a one-file bin keeps the level bar. The RAM chip reads `RAM`, `ARMING` or `DISK` for the next pick and opens the drawer; a missing member adds `N missing` to the count and the tooltip. While a pick sounds (and for ~2 s after) a multi-file card shows `now: <file>`, and the progress line and Stop address the member that is playing. |

### 5.4 Playback

| ID | Requirement |
| --- | --- |
| FR-5.4.1 | Playback MUST be exclusive per board: a new trigger fades out every voice that is still sounding, including a previous instance of the same sound. |
| FR-5.4.2 | Fades MUST be 2.5 ms in and 5 ms out, so triggers never click. |
| FR-5.4.3 | All sources MUST be converted to 48 kHz stereo `f32` before mixing; device rates are handled by a stateful resampler in the device thread. A mono source is duplicated to L=R; a source with more than two channels (5.1, 7.1) contributes its first two channels only. |
| FR-5.4.4 | The mixer MUST render 5 ms chunks (240 frames) on its own thread and push them into one ring per output. |
| FR-5.4.5 | The mixer MUST NOT busy-poll: with no voices and no loop it parks on a wake channel and re-checks at most once per 50 ms (≤20 wakeups/s idle). |
| FR-5.4.6 | Starting a sound MUST be independent of decoding: a disk-backed sound decodes off the UI thread. |
| FR-5.4.7 | Active sounds MUST expose progress in `0..=1` for the card progress line once their total duration is known; while it is unknown (a streamed sound's first trigger) no progress line MUST be drawn. |
| FR-5.4.8 | "Stop all" MUST fade out every voice and MUST be available from the tray menu. |
| FR-5.4.9 | The sidebar **Stop all** button MUST stop every voice when clicked and log `Stopped all sounds`. The button MUST only be shown while the stop-all hotkey is enabled; it MUST NOT set the key (that is Settings → Playback → Hotkeys, FR-5.7.9). |

### 5.5 Outputs and routing

| ID | Requirement |
| --- | --- |
| FR-5.5.1 | There MUST be exactly two slots, `Monitor` and `Cable`, each with its own device. |
| FR-5.5.2 | The two slots MUST NOT share a device. Selecting a device that the other slot already uses MUST be refused: that slot keeps the device it already had, the stored settings MUST NOT change, and the activity log MUST name the conflict and say what the slot kept. A config that still holds the same id in both slots MUST be resolved at load by keeping Monitor and closing Cable, with a warning. |
| FR-5.5.3 | Each slot MUST have a linear volume in `0..=1`; an optional link makes the sliders move together. |
| FR-5.5.4 | A master gain in `0..=+12 dB` MUST apply to both mixes after the loop is summed in. The sidebar label **Gain** means master gain for both outputs. The short label is intentional. |
| FR-5.5.5 | Sound effects MUST go to both slots equally; only the loop is routed per slot. |
| FR-5.5.6 | Peak metering MUST be measured where the device consumes samples, so it reflects what is heard. |
| FR-5.5.7 | A slot whose device disappears MUST stop consuming, MUST report the failure, and MUST be restartable without restarting the app. While the configured device is absent the slot MUST play on a substitute — the Windows default, else the first device (the Cable prefers a `cable`/`virtual` device, and never the Monitor's) — and MUST say so in the log; a substitution made while the app is running MUST keep the configured endpoint, so the device is used again when it is re-plugged and the devices are refreshed. |
| FR-5.5.8 | The activity log MUST report a failed output or a substitute route. The log MUST name the device that is actually playing when it substitutes for the configured one. Settings MUST NOT show a device status group. |
| FR-5.5.9 | Choosing **None (silent)** for a slot MUST close that slot's render thread, so it is silent at once and still silent after a relaunch; the choice MUST be stored (the label as the slot's device name, with an absent — `null` — id) rather than re-resolved to a device. The substitute rule (FR-5.5.7) MUST only apply to a *configured* device that is gone, never to a slot the user silenced. |
| FR-5.5.10 | Right-clicking the master gain slider MUST reset it to `0.0 dB` without starting a drag or changing the output levels in any other way. |

### 5.6 Looping track

| ID | Requirement |
| --- | --- |
| FR-5.6.1 | The loop MUST be streamed from disk with bounded memory (8 chunks of 1024 frames, ~170 ms) for any file length. |
| FR-5.6.2 | It MUST have its own linear volume in `0..=1`, independent of the slot volumes. |
| FR-5.6.3 | Routing MUST be independent per slot (`loop_on_monitor`, `loop_on_cable`); both off is a valid state. |
| FR-5.6.4 | The mixer MUST keep consuming the stream while both routes are off, so re-enabling is seamless. |
| FR-5.6.5 | State MUST be one of `Idle`, `Playing`, `Error(message)`; the loop card and Settings MUST show the same state and wording. Stopping the loop joins its decoder, so a stop can wait for one in-flight file read on a slow or dead share. |
| FR-5.6.6 | A missing, corrupt or unreadable file MUST surface as `Error` in the UI and MUST NOT keep the mixer awake. |
| FR-5.6.7 | Enabling the loop MUST NOT auto-start playback; the card appears and waits for Play. |

### 5.7 Hotkeys

| ID | Requirement |
| --- | --- |
| FR-5.7.1 | Hotkeys MUST be global and MUST work while the window is hidden or unfocused. |
| FR-5.7.2 | A hotkey MUST NOT swallow the keystroke: the focused application still receives it. A chord pressed while one of SoundDeck's own windows is foreground MUST NOT trigger a bin unless **Settings → Playback → Hotkeys → Trigger while focused** is on (default off); pass-through still delivers the keystroke to the focused field. |
| FR-5.7.3 | Key auto-repeat MUST trigger at most once per physical press. |
| FR-5.7.4 | Hotkeys MUST be assignable through a capture dialog that reads the keyboard directly, with `Esc` to cancel. A chord the shell consumes before the window sees it (`Win+…`) MUST still bind: the dialog derives it from the physical keyboard with the same key tables the hook matches with. |
| FR-5.7.5 | The capture dialog MUST refuse to bind a combination already used by another bin in the active library or by the stop-all hotkey, naming the current owner. A conflict introduced outside the dialog MUST resolve the same way every time — the stop-all hotkey outranks bins and the first bin in tab order outranks later ones — with the losing bin's hotkey cleared exactly as if it had none (FR-5.3.5) and a log entry naming the bin. |
| FR-5.7.6 | Hotkeys MUST be clearable without removing the bin. |
| FR-5.7.7 | Only the active library's bins are bound; switching tabs rebinds them and re-arms their next picks. |
| FR-5.7.8 | Hotkeys are best-effort: elevated foreground windows and some anti-cheat/AV tools can block a low-level hook. This MUST be documented, not hidden. |
| FR-5.7.9 | An optional global stop-all hotkey MUST be off by default, be set from Settings → Playback → Hotkeys through the shared capture dialog (blocked chords and conflicts apply as FR-5.7.5/5.7.11), pass the key through, and work while hidden. The sidebar MUST show a **Stop all** button while the feature is enabled; it MUST NOT set the key. |
| FR-5.7.10 | Bare keys without a modifier are allowed; pass-through means the keystroke still reaches the focused application. |
| FR-5.7.11 | A blocklist of chords MUST never be bindable: the Windows editing set (`Ctrl+C/V/X/A/Z/Y`), the board's own shortcuts (`Ctrl+O`, `Ctrl+Shift+O`, `Ctrl+F`, `Ctrl+G`, `Ctrl+L/,,/Q`, `Delete`, `Space`, `F2`) and `Alt+F4`. The capture dialog MUST refuse one with exactly `<chord> is a system shortcut and can't be used` and save nothing. A blocked chord that reaches the config by hand MUST be unbound at load (bin or stop-all) with the bin kept and a warning logged. The list is exact: `Esc` cannot be captured (it cancels the dialog) but is not blocked, and `Ctrl+Tab`/`Ctrl+Shift+Tab` stay bindable even when tab cycling is on — both actions then fire. |
| FR-5.7.12 | Injected keystrokes (`SendInput`, macro software, a Stream Deck, some game overlays) MUST be treated like physical ones: the hook does not filter on `LLKHF_INJECTED`, so a macro that presses a bound chord triggers the sound. This is deliberate — macro pads are a primary use case. |

### 5.8 Window and tray

| ID | Requirement |
| --- | --- |
| FR-5.8.1 | The window MUST have custom chrome (no OS decorations), start at 960×540, minimum 860×500, and not persist its size. |
| FR-5.8.2 | Minimize MUST follow `minimize_to_tray`: off → taskbar, on → tray. |
| FR-5.8.3 | Tray double-click MUST toggle: visible → hidden, hidden or minimized → restored and focused. |
| FR-5.8.4 | A single tray click MUST do nothing; the right-click menu is the fallback. |
| FR-5.8.5 | The tray menu MUST offer Show/Hide (same toggle), Stop all and Quit. |
| FR-5.8.6 | While hidden there MUST be no taskbar button, no painting, and an idle repaint rate of ~1 frame per second. |
| FR-5.8.7 | Restoring MUST return to the same tab, scroll position and selection, with meters reset. |
| FR-5.8.8 | A stale `minimized` signal MUST NOT re-hide the window immediately after a restore. |

### 5.9 Settings

| ID | Requirement |
| --- | --- |
| FR-5.9.1 | Settings MUST replace the board in the same window and MUST have four tabs: Playback, Appearance, Window and General. General MUST be pinned at the bottom of the rail. |
| FR-5.9.2 | Controls that belong to the board (devices, output volumes, link, master gain, RAM summary) MUST NOT be duplicated in Settings. Settings MAY show the same state as read-only status. |
| FR-5.9.3 | Playback MUST have three sections: **Looping** (loop on/off, loop file, Monitor/Cable routing — one section), **Memory** (the RAM-preload switch, RAM-state visibility, RAM budget) and **Hotkeys** (stop-all on/off plus its key row, and **Trigger while focused**). The RAM-preload switch edits the stored default (`preload_hotkey_sounds`) and applies it to every RAM-eligible sound in the active library; it shows a partly-on state when the per-sound choices disagree, and it MUST stay usable when the active library has no eligible sounds (it then edits the default alone). |
| FR-5.9.4 | Appearance MUST have two sections: **Theme** (theme picker, reload) and **Animation** (motion). |
| FR-5.9.5 | Window MUST have three sections: **System tray** (minimize to tray), **Sidebar** (master-gain visibility) and **Tab navigation** (`Ctrl+Tab` cycling). |
| FR-5.9.6 | General MUST have **Configuration** (config folder, export, import), **Reset** (reset all settings, confirmed, near the bottom), **About** (name, version, licence, accessibility note) and **Support** (project links, author credit). |
| FR-5.9.7 | Every control MUST save immediately (debounced), with no Apply/Cancel step. |
| FR-5.9.8 | Spacing MUST stay compact: group gap 5/8 px, card padding 10 px, divider 7 px, row height 28 px. |
| FR-5.9.9 | RAM/disk state (card chips, counts, toolbar pill) is hidden by default; a Playback → Memory switch reveals it. |
| FR-5.9.10 | General → Configuration MUST offer **Export configuration**: one version-stamped JSON bundle of settings and libraries, written atomically. Audio files MUST NOT be copied into it; paths stay references. |
| FR-5.9.11 | Import MUST validate the bundle's kind and version, report a corrupt, foreign or newer file as a status error, and replace settings and libraries only after the user confirms a dialog stating both the current board's and the incoming file's bin, sound and library counts. Cancel MUST change nothing. |
| FR-5.9.12 | **Reset all settings** MUST be the only reset. It lives in General → Reset, behind a confirmation, and restores every settings field. There MUST be no per-page reset. A reset MUST NOT touch libraries, sounds or audio files. |
| FR-5.9.13 | Every row MUST use one geometry: the label starts at the row's left edge, the control ends flush with the row's right edge, both are vertically centred in the 28 px row, and a detail line under a row starts at the label origin. A stacked row (below the breakpoint) keeps the label origin and control edge but is two blocks tall. Changing one geometry constant MUST reflow every page. |
| FR-5.9.14 | On a wide window Playback and General MUST show two columns: the editable main column and a read-only info/status column (Playback: cache; General: About and Support). Appearance and Window are single-column. Below the breakpoint the info panels MUST stack under the main column rather than disappear. |
| FR-5.9.15 | Explanations MUST be shown on demand (tooltip or info icon). A page MUST NOT carry an introductory paragraph, a description of an obvious control, or a repeated note; warnings, device errors and confirmation messages stay visible. |

### 5.10 Themes and appearance

| ID | Requirement |
| --- | --- |
| FR-5.10.1 | Themes MUST be JSON files in `config/themes/<id>.json`: one pretty-printed object (two-space indent) holding `name`, an optional `light` flag and one key per colour token. The five embedded palettes MUST be seeded as JSON only while the folder holds no theme file in either format, and an existing file is never overwritten. |
| FR-5.10.2 | The file stem is the theme id; the `name` field is the display name. A missing or empty `name` falls back to the id. Ids are matched case-insensitively, because Windows file names are, so `Graphite.json` names the same theme as `graphite.json` (one file, not a second theme). |
| FR-5.10.3 | A missing or invalid token MUST fall back to the Graphite value. A file that is not valid JSON MUST be skipped with a warning while every other theme still loads. |
| FR-5.10.4 | Human-editable JSON, not a binary format: users must be able to copy a theme and edit colours (hex strings, with or without `#`) in a text editor. |
| FR-5.10.5 | Palette colours MUST come from tokens. No hardcoded colours outside the theme module, except the documented `Color32::WHITE` on the active layout segment. |
| FR-5.10.6 | Motion MUST honour both the user setting and the OS animation preference. |
| FR-5.10.7 | Theme reload MUST NOT accumulate font atlases. |
| FR-5.10.8 | Reload MUST re-resolve the active theme, so an edited colour repaints without reselecting it. A stored id whose file was renamed or deleted MUST fall back to the built-in Graphite palette — not to a `Graphite.json` in the folder, because that file may be the very thing that just vanished — with a warning naming the id and the available ids, and the stored id MUST be corrected to `graphite`. |
| FR-5.10.9 | The theme list MUST label an entry by its display name only — no file name or id in the label. The display name is therefore what tells two themes apart (FR-5.10.2). |
| FR-5.10.10 | A pre-0.6 `<id>.md` theme MUST be converted once on load: `<id>.json` is written from the old parser's result, the Markdown file is renamed `<id>.md.migrated` (never deleted), and each conversion is reported in one log line. When both `<id>.json` and `<id>.md` exist the JSON wins and is not overwritten. |

### 5.11 Persistence

| ID | Requirement |
| --- | --- |
| FR-5.11.1 | `config/settings.json` and `config/libraries.json` are versioned JSON (`version: 2` and `version: 3`). |
| FR-5.11.2 | Both files are written atomically with one `.bak` each. |
| FR-5.11.3 | An unreadable file MUST be recovered from the interrupted save's `.tmp`, then from the `.bak`, and only then replaced by defaults; each step MUST say in the log what it recovered from. The unreadable file itself MUST be preserved as `.corrupt` (numbered when that name is taken, so an earlier snapshot is never clobbered). |
| FR-5.11.4 | Unknown fields MUST be ignored on read; missing fields MUST take defaults. |
| FR-5.11.5 | All values MUST be normalised on load (volumes to `0..=1`, gain to `0..=12`, per-member trims to the FR-5.3.17 range, blank paths and empty bins dropped, duplicate paths removed board-wide). |
| FR-5.11.6 | The legacy `sounddeck.json` MUST be imported once, only while neither `settings.json` nor `libraries.json` exists (a half-written board is never overwritten by it), and kept as `sounddeck.v1.json.bak`. |
| FR-5.11.7 | Serialization failures MUST be reported, never written as an empty file. |
| FR-5.11.8 | A v2 (0.6.0) libraries file MUST be upgraded on load: every sound becomes a one-file bin with the same id, name and hotkey, and its file keeps id, path, volume, trim and RAM flag. The version is read **before** the shape is deserialised, so a v2 file cannot parse as an empty v3 board. The next save writes v3 and the old file is kept as `.bak`. |

### 5.12 Diagnostics

| ID | Requirement |
| --- | --- |
| FR-5.12.1 | `--diag [file]` opens the devices, decodes and plays a file, writes device/event/progress data to stdout, and exits. In a release build there is no console window, so that output is only visible when stdout is redirected to a file or when running a debug build. |
| FR-5.12.2 | `--stats` MUST append one line every 5 s to `%TEMP%\sounddeck-stats.log`: fps, frame time, repaint interval, hidden flag, mixer wakeups, ring underruns, voices, loop state. |
| FR-5.12.3 | `--settings` MUST open a **first** launch on the Settings screen. A second launch while an instance is running brings that instance back (ENV-5) and does not forward the flag. |
| FR-5.12.4 | The activity log MUST record load failures, device errors, save problems and hotkey conflicts. |
| FR-5.12.5 | A panic MUST write a line to `crash.log` next to the executable before the process aborts. If the app folder is not writable it falls back to `%TEMP%\sounddeck-crash.log`, and the file restarts (is truncated) past 64 KiB. |

## 6. Data formats

### 6.1 `config/settings.json`

| Field | Type | Default | Notes |
| --- | --- | --- | --- |
| `version` | u32 | 2 | Schema version |
| `active_library` | u64 | 1 | Last selected tab |
| `theme` | string | `"graphite"` | Theme id |
| `layout` | `grid` \| `list` | `grid` | Board layout |
| `monitor_device` / `cable_device` | string? | null | WASAPI endpoint ids |
| `monitor_name` / `cable_name` | string? | null | Friendly names, used to re-resolve; `None (silent)` with a `null` id is the stored silence choice (FR-5.5.9) |
| `monitor_volume` / `cable_volume` | f32 | 1.0 | `0..=1` |
| `master_gain_db` | f32 | 0.0 | `0..=12` |
| `link_volumes` | bool | true | Sliders move together |
| `preload_hotkey_sounds` | bool | true | Default for members whose `ram` is `null`; the Memory switch also applies it to every eligible member of the active library (FR-5.9.3) |
| `ram_budget_mb` | u32 | 32 | RAM budget in MB for decoded audio, clamped `16..=512` (FR-5.3.11) |
| `loop_enabled` | bool | false | Shows the loop card |
| `loop_path` | string? | null | Same path rules as sounds |
| `loop_volume` | f32 | 1.0 | Independent of slots |
| `loop_on_monitor` / `loop_on_cable` | bool | true | Routing |
| `animate_ui` | bool | true | User motion preference |
| `minimize_to_tray` | bool | false | false = taskbar |
| `show_gain_slider` | bool | true | Sidebar gain |
| `show_ram_state` | bool | false | Reveals RAM/disk chips, counts and the toolbar pill (FR-5.9.9) |
| `cycle_tabs_ctrl_tab` | bool | false | Cycle libraries with `Ctrl+Tab` / `Ctrl+Shift+Tab` (off: the chords pass through untouched) |
| `stop_all_hotkey_enabled` | bool | false | Enables the stop-all hotkey and its sidebar button |
| `stop_all_hotkey` | string? | null | Label form, e.g. `"Ctrl+Alt+S"` |

### 6.2 `config/libraries.json`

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
          "hotkey": "Shift+T",
          "sounds": [
            {
              "id": 4,
              "path": "sounds/laugh-01.wav",
              "volume": 0.8,
              "gain_db": -3.0,
              "ram": true
            },
            {
              "id": 9,
              "path": "sounds/laugh-02.wav",
              "volume": 1.0,
              "gain_db": 0.0,
              "ram": null
            }
          ]
        }
      ]
    }
  ]
}
```

A **bin** owns `id`, `name` and `hotkey`; its `sounds` array holds the members, each
with its own `id`, `path`, `volume`, `gain_db` and `ram`. `ram: null` means "inherit
`preload_hotkey_sounds`", and the flag is written as `null` while the bin has no hotkey
(FR-5.3.5). `gain_db` is a trim in `-12..=+12` dB applied on top of `volume`
(FR-5.3.17); a value written under the old `-24` floor loads clamped at `-12`, and a
file that predates the field is unity. Bin ids and member ids are globally unique in
their own spaces; a bin and its one member may share a number. Paths inside the app
folder are stored relative; anything outside is absolute. A v2 (0.6.0) file upgrades on
load (FR-5.11.8).

### 6.3 `config/themes/<id>.json`

```json
{
  "name": "Graphite",
  "light": false,
  "bg": "#0E1013",
  "panel": "#15171B",
  "accent": "#0097FF"
}
```

### 6.4 Configuration bundle (export/import)

```json
{
  "app": "sounddeck",
  "bundle": 2,
  "settings": { "...": "the 6.1 shape" },
  "libraries": { "version": 3, "libraries": [ "...": "the 6.2 shape" ] }
}
```

- The two members are the config files' own shapes: an import normalises them exactly
  like a load (`normalize()`, ids, `active_library`), so a bundle is never trusted more
  than a hand-edited file.
- `app` MUST be `sounddeck` and `bundle` MUST be 1..=2; a higher number is refused as
  "from a newer version". A v1 bundle carries a v2 `libraries` payload and is upgraded
  with the same rule as the config file (FR-5.11.8); the libraries member is parsed
  after the stamps, so a v1 payload cannot import as an empty board.
- Paths are references, relative inside the app folder, so a folder that moved together
  re-resolves on import. Any relative path — a member's or the loop's — whose components
  climb out of the app folder (`..`) MUST be refused on import; an absolute path is
  accepted, since audio outside the app folder is referenced and never copied. Audio
  files are never copied into the bundle or out of it.

## 7. UI specification

### 7.1 Screens

| Screen | Contents |
| --- | --- |
| **Board** | Title bar (logo, library tabs, window buttons), toolbar (search, RAM pill), grid or list of bins with an inline drawer under the open bin, sidebar (scrollable: outputs + link, gain, stop-all, loop; pinned footer: credit, meter, Settings). |
| **Settings** | Left rail (Back + Playback/Appearance/Window, General pinned), editable main column, read-only info column on wide windows, same title/status bars. |
| **Modals** | Hotkey capture, rename (bin or library), delete library, set gain (trim), import confirmation, reset-all confirmation, activity log. |

### 7.2 Layout invariants

| Constraint | Value |
| --- | --- |
| Title bar height | 38 px |
| Status bar height | 34 px |
| Sidebar width | 300 px |
| Board list max width | 1100 px, centred |
| Settings content max width | 1040 px |
| Settings info column | 300 px, with an 18 px gap |
| Settings two-column breakpoint | 938 px of content (main column 620 px + gap + info column) |
| Settings row height | 28 px; rows stack below 620 px of main-column content |
| Sidebar compact mode | below 620 px height: labels, dB scale and credit hidden |

The sidebar divider MUST be painted inside the central panel layer, never as its own
top-level layer, so it cannot draw over modals or popups.

Every settings row MUST share one geometry (FR-5.9.13): one label origin, one control
right edge, one row height. The two-column breakpoint is derived from the row-stack
breakpoint, so the main column can never be too narrow for its own rows.

### 7.3 Interaction rules

| ID | Rule |
| --- | --- |
| UI-1 | Modals use `egui::Modal` with a transparent backdrop: the board stays visible, input behind is blocked, and nothing is dimmed. |
| UI-2 | All close buttons are the same control: dark X, red fill and red X on hover. |
| UI-3 | Cards and rows share the same chrome: bin name, hotkey pill, RAM/arming chip, missing state, volume bar or `N sounds`, progress line, context menu. A one-file bin shows the level bar; a multi-file bin shows its count as a control that opens the inline drawer and, while a pick sounds, `now: <file>`. A secondary click anywhere on the card — including the pill, chip, close button and volume bar — opens the same context menu. |
| UI-4 | Volume uses one logarithmic curve everywhere; the bar fill and percentage are derived from the same value. The bar has no icon, and it consumes the scroll wheel while the pointer is over it, so the page does not scroll while a value is being wheeled. While the bar is being dragged the wheel falls through (the drag owns the value). |
| UI-5 | Drop target highlights only while a drag is over the window. A card body merges, `Alt` over a card inserts before/after by the pointer's half, a gap or the empty board inserts at the nearest card boundary, and a library tab moves the bins there (a drop on the bins' own library is a no-op). Releasing outside the board view cancels the drag. The merge target tints and shows `+N`; an insertion shows a line. |
| UI-6 | Status messages are terse and never stack duplicates for the same event: a repeated message refreshes the newest entry instead of adding another, and the log keeps the last 200 entries. |
| UI-7 | Modals centre on the content area currently shown (board or Settings), not on the window, so a modal opened from Settings is not offset toward the sidebar. Only the topmost modal reacts to `Esc`; a click outside a modal closes it unless one of the modal's own popups (a `ComboBox` dropdown) is open. While a context menu or `ComboBox` popup is open, board shortcuts are suppressed. |
| UI-8 | A card surface lifts its fill on hover through one shared treatment (same fill, alpha and easing everywhere); the loop and stop-all widgets read identically on hover, and their resting appearance is unchanged. |
| UI-9 | Only typed text is selectable: static chrome (title bar, credit, captions, Settings and log rows, card text) never paints a selection, while `TextEdit`s keep normal selection and editing. |

### 7.4 Keyboard (application-local)

| Key | Action |
| --- | --- |
| `Ctrl+O` | Add sounds (one card per file) |
| `Ctrl+Shift+O` | Add the chosen files as one bin |
| `Ctrl+F` | Focus search |
| `Ctrl+G` | Group the selected bins into one bin (two or more selected) |
| `Ctrl+L` | Toggle grid/list |
| `Ctrl+,` | Settings |
| `Ctrl+Z` | Undo the last delete, member removal, merge or group |
| `Ctrl+Q` | Quit |
| `Esc` | Close popup → leave Settings → close the open bin drawer → cancel a live drag → clear search → clear the selection → stop playback |
| `Delete` | Remove the selected bins |
| `Space` | Play the focused bin (a multi-selection stays selected) |
| `F2` | Rename the selected bin (exactly one) |
| `Ctrl+Tab` | Next library (opt-in: Settings → Window, `cycle_tabs_ctrl_tab`, default off) |
| `Ctrl+Shift+Tab` | Previous library (same opt-in; both wrap around) |

While a modal is open every chord in this table stands down (the modal handles its own
keys), so `Ctrl+Q` and `Ctrl+,` do nothing then. Outside modals, a focused text field
suppresses the board shortcuts while quit and Settings stay live. `Ctrl+Tab` and
`Ctrl+Shift+Tab` are ignored while a text field has focus or a modal is open. While the
cycling setting is off the chords are never consumed, so they keep whatever meaning the
focused application gives them. A press MUST NOT leave widget focus behind: consecutive
presses cycle without an intervening click.

## 8. Non-functional requirements

### 8.1 Performance budgets (measured on the reference machine)

| ID | Budget | Measured |
| --- | --- | --- |
| NFR-8.1.1 | Visible idle ≤ 1 % of one core | **0.85 %** (0.4.0) |
| NFR-8.1.2 | Hidden ≤ 0.3 % of total CPU | **0.07 %** (= 0.87 % of one core) (0.4.0) |
| NFR-8.1.3 | Idle frames ≤ 1/s, each ≤ 1 ms | **0.18 ms/frame**, ~1.0 fps (0.4.0) |
| NFR-8.1.4 | Mixer wakeups ≤ 25/s idle | **20/s** (0.4.0) |
| NFR-8.1.5 | Playing audio ≤ 3 % of one core | ~2 % at 30 fps (0.2.0) |
| NFR-8.1.6 | Playback start latency not worse than the 0.15 s ring | unchanged (0.2.0) |
| NFR-8.1.7 | Trigger to audible MUST be ≤ 250 ms | ~165 ms (0.2.0) |

The 0.4.0 pass ran 2026-10-28 via `scripts/measure.ps1` on a 12-logical-processor
machine, with an empty board and **Minimize to tray** on (so the hidden state was
reached). Hidden CPU is reported in the budget's unit (% of total CPU) with the
per-core value in brackets; `measure.ps1` refuses to start while any SoundDeck
instance is live. Run-to-run noise on a shared desktop moved visible idle CPU across
0.4–3.2 % of one core over four runs; the table records the final run. NFR-8.1.5–8.1.7
are from the 0.2.0 pass and were not re-measured.

Rules that enforce them:

- No unconditional `request_repaint()`; frames are requested only by events and by
  `repaint_interval()`.
- No painting or meter smoothing while hidden. The tray tooltip (refreshed at most every
  3 s) is the only periodic UI work in that state.
- No per-frame filesystem calls or window enumeration.
- The process-wide timer API MAY be raised to 1 ms; since Windows 10 2004 that setting
  only affects this process. On older builds it would affect the whole system.

### 8.2 Memory

| ID | Requirement |
| --- | --- |
| NFR-8.2.1 | Private working set MUST stay ≤ 100 MB at idle with a normal library. |
| NFR-8.2.2 | 0.4.0 pass: **59.6 MB** private working set (max 63.1; 0.2.0 pass: 71–75 MB). The bare eframe/egui/glow window with the same crates measures 54.9 MB, so ~55 MB is the floor of this UI stack. Measured with an empty board; resident sounds add at most the 32 MB cache. |
| NFR-8.2.3 | 40 MB is an aspiration. It is not reachable with eframe/glow and requires a different UI stack (§13). |
| NFR-8.2.4 | RAM-preloaded sounds count against the budget; the loop never does (streamed). |
| NFR-8.2.5 | No decoded buffer may be held after a sound is no longer retained. |
| NFR-8.2.6 | Retained decoded audio ≤ the RAM budget (default 32 MB) and ≤ 16 sounds; the process refuses work that would cross its commit ceiling. The ceiling scales with the budget, so the budget binds first. A budget cut trims the cache at once but never evicts a sounding voice, so the cache may stay over budget until the next admission (FR-5.3.11). The working-set target (NFR-8.2.1) and the commit ceiling are different measurements: commit runs roughly 12 MB above the working set. Measured after hardening. |
| NFR-8.2.7 | The loop is excluded from these caps: it is streamed, not retained. |
| NFR-8.2.8 | One-shot playback is also excluded: a streamed voice holds one bounded channel of 8 × 1024 frames of stereo `f32` (65,536 bytes, ~171 ms) regardless of file length. No playback path decodes a whole file into RAM. |

### 8.3 Responsiveness and robustness

| ID | Requirement |
| --- | --- |
| NFR-8.3.1 | A decode MUST NOT run on the UI thread. Known synchronous gaps, each recorded in `plan.md`: device enumeration (`Refresh devices`), the OS file dialogs, a loop stop joining its decoder (FR-5.6.5), and the container open/probe at the start of a streamed trigger (a few ms on a local disk, an OS I/O timeout on a dead share). |
| NFR-8.3.2 | Device and loop restarts MUST be bounded; a stopped worker MUST NOT leave a handle that looks alive. |
| NFR-8.3.3 | User data (paths, names, hotkeys, themes) MUST NOT be able to panic the app. |
| NFR-8.3.4 | Corrupt config MUST degrade to defaults with the original preserved. |
| NFR-8.3.5 | A missing audio file MUST produce a UI state, not a silent failure. |

### 8.4 Privacy and security

| ID | Requirement |
| --- | --- |
| NFR-8.4.1 | No network traffic, no telemetry, no crash upload. |
| NFR-8.4.2 | External actions are limited to: open the config folder, show a file in Explorer (FR-5.3.19), open a file dialog, write a user-chosen export file (FR-5.9.10), and open an `http(s)` link. Nothing else touches the shell or the filesystem outside `config/`. |
| NFR-8.4.3 | URLs MUST be validated as `http(s)` before being handed to the shell. |
| NFR-8.4.4 | No credentials, tokens or personal data are stored anywhere. |

### 8.5 Maintainability

| ID | Requirement |
| --- | --- |
| NFR-8.5.1 | `cargo fmt --check` MUST pass. |
| NFR-8.5.2 | `cargo clippy --all-targets -- -D warnings` and `cargo test` MUST pass; pure logic (paths, normalisation, migration, volume curve, hotkey table, ring/wake behaviour) MUST be covered. |
| NFR-8.5.3 | Every module carries a `//!` header stating its responsibility. |
| NFR-8.5.4 | `ARCHITECTURE.md` MUST be updated with any change to threads, storage or the frame loop. |
| NFR-8.5.5 | The suite covers policy, storage, migration, themes, the pure geometry helpers and the hotkey rules; the count is whatever `cargo test` reports and is not restated here. |

### 8.6 Accessibility

| ID | Requirement |
| --- | --- |
| NFR-8.6.1 | The OS animation preference MUST be honoured. |
| NFR-8.6.2 | Text contrast is the theme author's responsibility; the default themes MUST meet normal-text contrast. |
| NFR-8.6.3 | Screen-reader support is **not** implemented today (egui accesskit is disabled). This is a known gap. |

## 9. Failure handling

| Failure | Required behaviour |
| --- | --- |
| Member file missing | Card shows `N missing` and the tooltip names the members; triggering a bin whose every member is missing logs `"<bin>" has no available sounds` once; relink from the drawer row (or the one-file bin's context menu → Locate). |
| Member decode fails | Log entry with the reason; the member stays registered and the bin keeps its other members. |
| Loop file missing/corrupt | Loop state `Error`; mixer parks; retry available. |
| Device unplugged | Slot stops, `DeviceError` logged, `device_ready` cleared, route restartable. |
| Configured device absent | The stored endpoint is kept. The slot plays on a substitute (default, else first; Cable prefers a cable/virtual device). The activity log names the device that is actually playing. |
| Device returns no callback for 2 s | Treated as failure rather than polling forever. |
| Config corrupt | Preserve as `.corrupt` (numbered); recover `.tmp`, then `.bak`; defaults last; warn. |
| Save fails | `save_failed` set, warning logged, no empty file written. |
| Tray unavailable | `minimize_to_tray` disabled in Settings; minimize falls back to the taskbar. |
| Keyboard hook blocked | Log entry; app remains usable with the board and tray menu. |
| Hotkey conflict | The capture dialog refuses the combination and names its owner; a conflict found on load, tab switch or stop-all change unbinds the losing bin (hotkey cleared, every member's RAM off) and logs it. |
| Blocked chord | Capture refuses it with `<chord> is a system shortcut and can't be used` and saves nothing; one found in the config is unbound at load (bin or stop-all), the bin is kept, and a warning is logged (FR-5.7.11). |
| RAM preload refused | The member streams from disk and the log says so once per verdict, using the bin's name: `"<bin>" is too big; Streaming from disk` for the size caps (per-member bytes, the RAM budget, the process ceiling), `"<bin>" is too long; Streaming from disk` when the member cannot fit the per-sound bound, `"<bin>" streams from disk: the 16 sound preload limit is reached` when the count cap binds, and `"<bin>" streams from disk: the process memory usage could not be read` when the ceiling cannot be measured. Nothing is evicted for a refusal the cache cannot pay for (FR-5.3.11). An empty decode is a load failure, not a refusal. |
| Merge or group | One undo restores the source bins at their old positions, removes the members they contributed, and gives back a chord the target borrowed. |
| Last member removed | The bin disappears and its hotkey is freed; one undo restores the bin with that member. |
| Theme id missing | Graphite is used, a warning names the missing id and the available ones, and the stored id is corrected to `graphite` (FR-5.10.8). |

## 10. Non-goals

- macOS or Linux builds.
- Multiple simultaneous loop tracks, crossfading, or per-sound output routing.
- Recording, streaming, or VST/effect processing.
- Cloud sync, accounts, auto-update, telemetry.
- FFmpeg or any external codec binary.
- Installer, MSI, or registry integration.
- Network playback or remote control.
- Native look-and-feel; the UI is intentionally custom-drawn.
- Nested bins, a bin inside two bins, per-member hotkeys, or a per-bin volume/gain.
- Reordering members inside a bin, or dragging a file out of a bin (remove it and add
  it again).

## 11. Acceptance criteria

A release is acceptable when all of the following hold.

1. `cargo test` is green, `cargo fmt --check` is clean and `cargo clippy --all-targets -- -D warnings` is clean.
2. Fresh folder, no config: the app opens on the board with one `Main` library.
3. Add files (as one-file bins and as one bin), rename, merge, group, delete, undo,
   search, member removal and drag (merge vs `Alt` insert, library move) all behave per
   §5.3.
4. Both outputs play the same sound; per-slot volume and link work; master gain is audible.
5. Loop: choose, play, stop, missing file, corrupt file, both routes off and back on.
6. Hotkeys: trigger while another app is focused and the keystroke still lands.
7. Tray: hide, restore, hide again, Stop all, Quit; no taskbar button while hidden.
8. Settings: every control saves immediately and survives a restart. Reset all settings
   (General) restores every settings field after its confirmation and touches no
   library, bin, member or audio file; no page offers its own reset.
9. Backup: export a config bundle, import it into a fresh config, and the board —
   libraries, bins, members, levels, trims, hotkeys, settings — returns exactly; a
   foreign, corrupt or newer bundle is refused and changes nothing.
10. Delete a library: move its bins, delete its bins and cancel each behave as stated;
    audio files are untouched and the last library cannot be deleted.
11. Trim: a per-member gain change is audible on a voice that is already sounding, and a
    boost past full scale clips instead of being refused.
12. Hotkeys: capture refuses a chord that is already taken and names its owner; a
    conflict found on load or when stop-all changes unbinds the losing bin, logs it, and
    that bin still plays by click.
13. Theme: edit a colour in `config/themes`, reload, see it; delete a token, see the fallback.
14. Budgets: `--stats` shows ≤1 fps idle, ≤25 mixer wakeups/s, hidden CPU ≤0.3 % total,
    private working set ≤100 MB.
15. Bins: a multi-file bin plays a different member each press until the cycle ends,
    never the same member twice in a row; only its next pick is resident and a one-file
    bin stays resident; a 0.6.0 config upgrades with its hotkeys and levels intact.

## 12. Versioning and compatibility

- The application version follows SemVer (`MAJOR.MINOR.PATCH`) and lives only in
  `Cargo.toml`; Settings → General reads it from there.
- `0.x` means "unstable": config may change between minor versions, but a migration
  MUST be provided for anything that would otherwise lose user data.
- `1.0.0` is reserved for the point where the config schema and behaviour are frozen
  enough to promise backwards compatibility.
- Releases are tagged `vMAJOR.MINOR.PATCH`.
- Config files carry their own `version` field; readers MUST accept older versions and
  write the current one. A v2 `libraries.json` upgrades to v3 on load (FR-5.11.8). A file
  from a **newer** build is read, unknown fields are dropped (FR-5.11.4) and the next
  save writes the current version — running an older build after a newer one is
  therefore lossy. A bundle from a newer build is refused instead (FR-5.9.11).

## 13. Open questions

| Topic | State |
| --- | --- |
| 40 MB memory target | Requires replacing eframe/glow. Options analysed: Rust + Win32/Direct2D (~12–20 MB), egui + software raster (~35–45 MB), Qt (45–70 MB, rejected). Not scheduled. |
| Accessibility layer | No screen-reader support today. |
| Code signing | Unsigned releases trigger SmartScreen; a certificate is a cost decision. |
| Hotkey robustness | Hook is best-effort against elevated windows and anti-cheat tools. |
| UI font | Satoshi is bundled under the Fontshare FFL (`assets/Satoshi-FFL.txt`). An OFL font such as Inter would simplify redistribution but is not required. |
