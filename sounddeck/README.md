# SoundDeck

A lightweight Windows soundboard inspired by Soundux. Native Rust + egui UI,
real WASAPI output, no Electron, no webview. Portable: settings and libraries
live in `config/` next to the executable.

## Run

- Release build: `target\release\sounddeck.exe`
- Review copy: `review\SoundDeck.exe`
- Build yourself: `cargo build --release`

## Features

- Drag and drop audio files (WAV, MP3, OGG, FLAC, M4A/AAC, AIFF) or add them with the file dialog.
- **Bins**: every card is a bin — a name, an optional hotkey, and one or more files.
  Pressing it plays one of its files, chosen at random but never the same one twice in
  a row while there is a choice (each file plays once per round). A one-file bin behaves
  exactly like a normal sound card.
  - Make a bin from files you already have: select two or more cards and press `Ctrl+G`
    (or right-click → **Group into bin…**). The new card takes the first card's name,
    position and hotkey, then the rename dialog opens.
  - Make a bin from new files: `Ctrl+Shift+O` (or **Load sounds** → right-click → **Add
    sounds as one bin…**). It is named after the folder the files share, or `New bin`.
  - Fill an existing bin: drop files or a folder straight onto its card, or use
    **Add sounds…** in the bin drawer.
  - Drag onto a card to **merge** bins into it; hold `Alt` (or drop in a gap) to
    **reorder** instead. A block dropped on a card merges every selected bin.
  - Click `N sounds` on a card (or the RAM chip, or right-click → **Edit bin…**) to
    expand its drawer under the card: one row per file with volume, gain, preload,
    **Locate**, remove, and a click on the file name to hear just that one. The card
    stays visible and playable; `Esc` or **Done** closes it.
  - Removing a file takes it off the board; removing the last one deletes the bin.
    Merges, groups and removals are one `Ctrl+Z` step.

- **Libraries/tabs** in the title bar, after the app name. Add with `+`, rename
  or delete from a tab's context menu. Sounds can be moved between libraries from
  a sound's context menu, and the active library is remembered.
  Deleting a library asks what should happen to its sounds: **move them to** a library
  you pick, **delete the sounds** (from SoundDeck only), or cancel. An empty library is
  deleted straight away, with no question to answer. Audio files are never touched, and
  the last remaining library cannot be deleted.
- **Only the active library is live**: its hotkeys are bound and only its
  hotkey bins are preloaded. Switching tabs stops playback and swaps the whole
  hotkey set. Hotkeys in background tabs never fire.
- **Single active sound**: triggering a bin fades out whatever is playing
  (including the same file) and starts the new pick.
- **Looping track** (opt-in): enable it in Settings → Playback → Looping to show a loop
  player in the sidebar above the pinned meter. One file, streamed from disk, repeating forever, with
  its own volume independent of Monitor/Cable. The loop can be routed to Monitor,
  Cable, both, or neither. It plays underneath sound effects and keeps playing through
  `Stop all`, library switches, and tray minimize. No hotkey, no seeking, no progress
  bar.
- Global hotkeys (`Alt+1`, `Ctrl+Shift+S`, `F8`, ...). The key **passes through** to
  the focused app, so `Shift+T` also types `T` while playing the assigned sound. Win
  chords bind from the capture dialog like any other chord (`Win+X` included) — Windows
  still acts on them, which is the point of pass-through.
- **System chords are refused**: `Ctrl+C/V/X/A/Z/Y`, `Ctrl+O`, `Ctrl+Shift+O`, `Ctrl+F`,
  `Ctrl+G`, `Ctrl+L/,,/Q`, `Delete`, `Space`, `F2` and `Alt+F4` come back as
  `Ctrl+C is a system shortcut and can't be used` and nothing is saved. A blocked chord
  hand-edited into `libraries.json` is dropped at startup with a warning — the bin stays,
  it just has no hotkey. `Esc` and `Ctrl+Tab` are not in that set: `Esc` cannot be
  captured (it cancels the dialog), and `Ctrl+Tab` can be bound even when tab cycling is
  on — both actions then fire.
- **One owner per combination**: the hotkey picker refuses a chord that is already used
  by another bin or by `Stop all`, and names the owner. If a duplicate appears another
  way (a hand-edited config), `Stop all` keeps the chord first and, among bins, the one
  higher in the tab keeps it; the loser loses its hotkey with a warning in the log — it
  still plays on click, it just has no hotkey and no RAM preload any more.
- **Stop-all hotkey** (off by default): enable it in Settings → Playback → Hotkeys and
  set the key there (the same capture dialog as a sound hotkey). The sidebar then shows a
  compact **Stop all** button; the key works while hidden and still reaches the focused app.
  **Trigger while focused** (same section, off by default) also fires hotkeys while
  SoundDeck's own window is active.
- **Long sounds stream from disk**: anything that does not fit the preload budget
  streams with constant memory. No file is fully decoded just to be played once.
  The **RAM budget** slider in Settings → Playback → Memory sets how much decoded audio
  may stay resident (16–512 MB, default 32). One sound may use the whole budget, up to
  128 MB. Raising the budget lets longer files preload; lowering it drops the least
  recently used buffers. A sound that is currently playing is never cut to make room, so
  the cache can sit over a freshly lowered budget until the next sound loads.
- **A file with an unreadable header still gets its chance**: when the container cannot
  report a length, SoundDeck decodes it up to the limit and decides on the real size.
  If it fits, it preloads; if not, it streams.
- **Progress only once the length is known**: a card's progress line appears after
  SoundDeck has read the sound's total duration, so the first trigger of a long,
  streamed file may show none. The length is remembered for the next trigger.
- **Files stay where they are**: SoundDeck never renames or deletes audio files.
  Renaming a card or removing a sound changes only SoundDeck's config. While the
  app is open, configured files are read-locked, so Windows refuses to rename or
  delete them; remove the sound (or close the app) to release the file. The same
  applies to ejecting a drive that holds locked sounds.
- **Dual output**: one monitor device and one cable device, with independent
  volumes and a link button. Volume sliders are logarithmic (`-60` to `0 dBFS`),
  so the track matches perceived loudness; stored gains stay linear. If a chosen
  device is missing, that output plays on the Windows default. The cable prefers a
  device named "cable"/"virtual". The log names the device that is actually playing.
  The chosen device is remembered. It comes back when it is plugged in again.
  **None (silent)** is a real choice, not a missing device: that slot
  goes quiet immediately, stays quiet after a restart, and is never swapped for another
  device behind your back. The two slots cannot share one device: picking a device the
  other slot already has is refused, and that slot keeps the device it had.
- **Master gain** in dB (`0` to `+12 dB`, default `0 dB`) applied to both
  outputs. Right-click the slider to reset it to `0.0 dB`. It can be hidden from the
  sidebar in Settings → Window.
- **Per-file trim** — right-click a one-file card (or use the bin drawer row) → **Set
  gain…**: a slider and a numeric field from `-12` to `+12 dB` in 0.5 dB steps, applied
  when you press OK (Cancel, `Esc`, the X or a click outside changes nothing). It
  multiplies that file's own volume, so a loud file can sit under everything else without
  touching its file or the output volumes. Changing it while the file plays is heard as
  soon as you press OK; a boost past full scale is clipped, not refused.
- **Peak meter** in the sidebar with a `-60` to `0 dBFS` scale, one full-width
  bar per output, zone colours, and a peak-hold marker.
- Only files inside a bin with a hotkey can be kept in RAM, and only the **next pick** is:
  the bin rolls its next file after each press and preloads that one, releasing the
  previous. A one-file bin stays loaded, so a normal sound card never re-decodes.
  - The global `Load hotkey sounds into RAM` switch in Settings → Playback → Memory sets
    the default and applies it to every eligible file in the active library. It shows
    **partly on** when the per-file flags disagree, and stays usable on an empty board
    (it then edits the default for the next hotkey bin).
  - `RAM budget` slider there sets the total the cache may use (16–512 MB, default 32).
  - The card's chip reads `RAM`, `ARMING` or `DISK` for the next pick; click it to open the
    bin drawer, where each file has its own preload toggle.
  - Toolbar pill mirrors the active library: `RAM`, `DISK`, or `MIXED`.
  - Disk mode streams the file on each trigger and keeps nothing in RAM afterwards.
- Themes are editable JSON files in `config/themes/` — one `<id>.json` per theme with
  `name`, an optional `light` flag, then one key per colour as `"#RRGGBB"`. Graphite is
  the default and the fallback for any missing token; every colour (including the accent)
  can be overridden per theme. Use **Theme files → Reload** in Settings after editing: the
  colours repaint immediately, without restarting or reselecting the theme.
  The shipped palettes use a `#0097FF` accent. Theme ids are matched
  case-insensitively, because Windows file names are: a file named `Graphite.json` **is**
  `graphite.json` — there is only the one file, and editing it changes the default
  palette. The dropdown shows each theme's `name` and nothing else, so two files sharing
  a name read the same there: change the `name` field to tell them apart. A 0.5.0
  `<id>.md` theme is converted once on load and kept beside the JSON as `<id>.md.migrated`.
- Grid and list layouts, search (bin names and file names, scoped to the active library),
  rename, remove with undo, and drag to reorder.
- **Multi-select**: Ctrl+click picks several bins, Shift+click takes a range, and
  dragging on empty board space selects everything the box touches. **Delete** removes
  the whole selection as one undoable step; right-click a selected card to **Move N bins
  to** another library or **Group N bins…**. Dragging a selected card carries the whole
  selection.
- Missing files: a card shows how many of its files are missing and the tooltip names
  them; triggering a bin with no playable file logs an error and does nothing else.
  **Locate** in the bin drawer (or a one-file card's context menu) relinks it.
- System tray. **Double-click the tray icon to show or hide SoundDeck**; right-click
  for Show/Hide, Stop all, Quit. Minimizing follows Settings → Window (taskbar by
  default; enable **Minimize to tray** to hide instead). **Close quits the app.**
- The sidebar compacts automatically below 620 px of sidebar height: the dB scale and
  developer credit are hidden. When the loop player is visible on a short window, the
  Monitor/Cable captions also collapse so the meters stay in view.
- One instance per executable path. Launching the same exe again brings the running
  window back — including one hidden in the tray — and focuses it.
- Settings screen (`Ctrl+,` or the Settings button): full-window **Playback /
  Appearance / Window / General** tabs. Changes apply immediately and save automatically.

## Settings

The Settings button (or `Ctrl+,`) replaces the soundboard with a full-window view.
The rail on the left switches tabs. The status bar stays available. On a wide window the
editable settings sit in the main column, and **Playback** and **General** also show
read-only status (cache; About and Support) in a second column. On a narrow window those
panels move under the main column. **Appearance** and **Window** are single-column.

- **Playback** — **Looping** (enable, choose the file, send it to Monitor and/or Cable),
  **Memory** (the RAM switch, show the RAM state, RAM budget) and
  **Hotkeys** (stop-all switch plus the key row, and Trigger while focused).
- **Appearance** — theme, reload themes, Animate the interface.
- **Window** — minimize-to-tray, whether the sidebar shows the master gain, and
  **Cycle tabs with Ctrl+Tab** (off by default; hover the row for what it does).
- **General** — configuration folder, **Export**/**Import**, the whole-file
  **Reset all settings** (confirmed, near the bottom), and the About/Support information.

**Reset all settings** is the only reset: it puts every value in `settings.json` back to
its default after a confirmation and leaves your libraries, sounds and audio files
alone. The loop stops if the reset disables it, and the theme falls back to Graphite
like any missing theme.

### Export and import

**General → Export** writes everything SoundDeck remembers to one JSON file you
choose: settings (devices, volumes, theme, layout, loop, hotkeys) and the libraries with
their bins, files, volumes and hotkeys. Use it as a backup, or to move the setup to
another PC.

- Audio files are never copied into the bundle; files keep their paths. Paths inside the
  SoundDeck folder are stored relative, so a copied folder that keeps the same layout
  keeps working.
- **Import** validates the file, then asks before doing anything: "Replace current board?
  N bins (M sounds) across L libraries will be replaced." **Replace** swaps the settings
  and the whole board in one go and saves; **Cancel**, `Esc` or a click outside leaves
  everything exactly as it was.
- A file that is not a SoundDeck bundle, is damaged, or was written by a newer SoundDeck
  is refused with a message in the status bar — nothing is imported.
- Importing never deletes or copies audio files. Files that are not on this PC show as
  missing and can be relinked from their bin's drawer.

Monitor/Cable devices, volumes, the link switch and master gain stay in the board
sidebar where you need them while performing. Each device dropdown ends with
**Refresh devices**. Return with **Back**, `Esc`, or `Ctrl+,`; `Esc` closes an open
dropdown first. There is no Save button; changes apply immediately.

## Keyboard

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
| `Esc` | Close popup / return from Settings / close the bin drawer / clear search / clear selection / stop playback |
| `Delete` | Remove the selected bins (one undoable batch) |
| `Space` | Play the focused bin |
| `F2` | Rename the selected bin (one selection only) |
| `Ctrl+Tab` | Next library — only when **Cycle tabs with Ctrl+Tab** is on (Settings → Window, off by default) |
| `Ctrl+Shift+Tab` | Previous library — same switch, both wrap around |

## Looping track

- Enable **Looping** in Settings → Playback. The card appears in the sidebar's
  scroll area (above the pinned meter); until a file is chosen, Play is disabled.
- Controls are Play/Stop and the volume bar on the loop card; **Choose** for the file
  lives in Settings → Playback → Looping. Start and stop are instant.
- It has its own volume bar, independent of Monitor/Cable. Master gain still applies
  to everything.
- **Send to Monitor** and **Send to Cable** in the same Looping section: both, either,
  or neither can carry the loop; sound effects still go to both.
- The path and volume are remembered in `settings.json`, but playback always starts
  stopped.
- A missing or corrupt file keeps its path and shows the error; the picker becomes
  the Locate action. Play turns into Retry after a decode failure.
- It is not a library sound: no search entry, no hotkey, no RAM preload. It keeps
  playing through `Stop all`, tab switches, and tray minimize. Closing the app
  stops it.

## Config files

```
SoundDeck.exe
config/
  settings.json     board, devices, volumes, theme, layout, active tab, loop file
  libraries.json    tabs, their bins, and the files inside each bin
  themes/           one JSON palette per theme
```

Files keep their original paths; audio files are never copied. A card is a bin: the
JSON stores each bin's name and hotkey and nests its files, each with its own volume,
trim and preload flag. A 0.6.0 `libraries.json` is upgraded on first launch (each old
sound becomes a one-file bin) and the old file is kept as `libraries.json.bak`. The
looping track is stored as `loop_enabled`, `loop_path`, `loop_volume`, `loop_on_monitor`
and `loop_on_cable` in `settings.json`, following the same reference-only rule. A legacy
`sounddeck.json` is imported once on first launch and renamed to
`sounddeck.v1.json.bak`. Each JSON file is written atomically and keeps one rolling
`.bak`; interrupted writes are recovered on the next start.

**General → Export** writes both files into one
`sounddeck-config.json` bundle (and **Import** restores it); the bundle stores the same
paths, never the audio.

## Audio notes

- Shared-mode WASAPI at the device's mix format; internal format is 48 kHz stereo.
- Two render streams are kept in sync from one mixer.
- Triggers are exclusive: the previous voice gets a 5 ms fade-out while the new
  one starts. The looping track is deliberately exempt from this rule.
- Decoded audio is cached only for hotkey sounds that are marked RAM.
- Files without a hotkey always play from disk on demand.
- The looping track is decoded by a dedicated thread and streamed through a small
  buffer, so it is never counted in the RAM preload and has no 20-minute cap. It has
  its own level before the master gain and its own Monitor/Cable routing.
- Sound effects are still capped at 20 minutes when loaded into memory.

## Hotkey limitations

Global hotkeys use a low-level keyboard hook, so they do not need administrator
rights. The hook **always passes the key through** to the focused app: `Shift+T`
types `T` and plays the sound. Auto-repeat fires once per press.

A chord pressed while SoundDeck itself is the focused window does **not** trigger a
sound by default: the keystroke belongs to whatever you are typing in (search, rename,
a library name). Turn on **Settings → Playback → Hotkeys → Trigger while focused** if
you want hotkeys to fire there too. This is what keeps a bin bound to `T` from firing
while you type "T".

**Win chords can be bound, but Windows acts on them too.** They bind from the capture
dialog like any other chord (the dialog reads the physical keyboard for them, because
Windows claims the chord before the window ever sees it). Because nothing is swallowed,
`Win+A` still opens Action Center and `Win+D` still shows the desktop while the sound
plays. Use Ctrl/Alt/plain keys for anything you press live.

Windows does not expose mouse buttons through this path. The hook cannot see keystrokes
aimed at elevated windows, and some security/anti-cheat tools may block keyboard hooks.
**Simulated keystrokes count**: a macro program, a Stream Deck or anything else that sends
input through `SendInput` triggers a bound hotkey exactly like a real key press. That is
deliberate — macro pads are a normal way to run a soundboard.

## Accessibility

- **No screen-reader support today.** The UI layer (egui) runs without the accesskit
  bridge, so Narrator/NVDA get no names, roles or focus announcements from SoundDeck.
  This is a known gap (SPEC NFR-8.6.3), not a broken control.
- **Keyboard coverage** is the [Keyboard](#keyboard) table above: add, search,
  settings, undo, rename, delete, play and quit all have a key. Selecting a card or row
  on the board is still pointer-driven — there is no arrow-key cursor.
- **Motion** follows the Windows animation preference: turning off *Show animations in
  Windows* (or **Animate the interface** in Settings → Appearance) skips the hover/press
  tweens.
- Contrast is the theme author's responsibility; the bundled themes target normal-text
  contrast, and a custom theme file can lower it.

## Credits

Made by [Mantum](https://youtube.com/@mantu_um) —
[GitHub](https://github.com/mantuoum).

## License

MIT. See the `LICENSE` file that ships beside the executable (in the repository it is at
the root: `../LICENSE`).

## Diagnostics

```powershell
.\SoundDeck.exe --diag path\to\sound.wav
```

Enumerates output devices, opens the monitor/cable streams, decodes the file,
plays it, and prints progress plus WASAPI events to stdout. A release build has no
console window, so redirect stdout to a file to read that output (a debug build shows
it in the terminal).

`--stats` writes fps, frame time, mixer wakeups and ring underruns to
`%TEMP%\sounddeck-stats.log` every five seconds.

If the app ever closes without warning, `crash.log` next to the executable has
the thread, message and source location. If that folder is not writable, the log goes to
`%TEMP%\sounddeck-crash.log` instead; it restarts (is truncated) past 64 KiB.

## Developers

In the repository, [`ARCHITECTURE.md`](ARCHITECTURE.md) has the module map, audio pipeline,
storage rules, concurrency invariants and "where to change what" notes, and
[`../SPEC.md`](../SPEC.md) is the behavioural contract and performance budgets. Neither
file ships in the release zip.

## Third-party

- Catppuccin palettes (MIT) with a custom `#0097FF` accent.
- Satoshi font by Indian Type Foundry / Fontshare (see `assets/Satoshi-FFL.txt`).
- Icons generated for this project.
