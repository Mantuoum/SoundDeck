# SoundDeck — Developer Architecture

This is the developer guide for SoundDeck: what each part of the code does, how the
pieces talk to each other, and where to change things. It assumes you know Rust basics
but not this application.

- **User manual:** `README.md`
- **Roadmap / decisions:** `../plan.md`

SoundDeck is a portable Windows soundboard: Rust, `eframe`/`egui` for the UI, WASAPI for
output, Symphonia for decoding. There is no installer, database, webview, or background
service. Everything lives beside the executable.

---

## 1. System at a glance

| Layer | Files | Responsibility |
| --- | --- | --- |
| Entry point | `src/main.rs` | Single instance, window, diagnostics, eframe startup |
| Application/UI | `src/app.rs` | State, actions, panels, board, Settings, modals |
| Domain helpers | `src/model.rs` | App paths, supported files, formatting, layout enum |
| Sound registry | `src/playback/mod.rs` | Jobs, cache, streaming handoff, duration probe, per-member volume/trim |
| Bin pick registry | `src/playback/bins.rs` | Shuffled bag per bin, armed next pick, trigger events |
| Diagnostics | `src/stats.rs` | `--stats` counters and the 5 s log line |
| Playback policy | `src/playback/policy.rs` | RAM vs stream decisions, caps, admission, process valve |
| Audio device I/O | `src/audio/wasapi.rs` | Device enumeration and render threads |
| Mixer | `src/audio/engine.rs` | Voices, loop, rings, gains, metering |
| Decoding | `src/audio/reader.rs` | One Symphonia reader for preload, loop and one-shot streams |
| Decoding (full) | `src/audio/decode.rs` | `--diag`/test path: collect the reader into RAM |
| Streaming | `src/audio/stream.rs` | Loop and one-shot decoder threads, chunk channel |
| Resampling | `src/audio/resample.rs` | Stateful 48 kHz stereo conversion |
| Storage | `src/storage/*` | JSON schemas, atomic writes, backups, migration |
| Hotkeys/tray | `src/hotkeys.rs` | Low-level keyboard hook, tray icon, message loop |
| Theme | `src/ui/theme*.rs` | JSON palettes, fonts, radii, icons, style |
| Motion | `src/ui/anim.rs` | Hover/press/fade tweens, OS animation flag |
| Volume | `src/ui/volume.rs` | Log curve, percentage, slim volume bar |
| Icon asset | `src/icon.rs` | PNG decode/resize for the window/tray icon |

### Threads

| Thread | Started by | Lifetime | Job |
| --- | --- | --- | --- |
| UI/event loop | `eframe` | App lifetime | Draw frames, handle input, own the state |
| Mixer | `Engine::new` | App lifetime | Render 5 ms chunks, feed per-output rings |
| Playback loader | `Playback::new` | App lifetime | Decode sounds on demand / for RAM |
| Duration probe | `Playback::spawn_probe` | Per unknown-duration sound | Reads a streamed file's length off the trigger path |
| Loop decoder | `LoopStream::spawn` | While the loop plays | Decode the loop file into a chunk channel |
| WASAPI render | `spawn_render`, once per output | While the device is open | Pull the ring, convert to the device format, write WASAPI |
| Hotkey/tray window | `HotkeyService::start` | App lifetime | Message-only window: hotkeys, tray, focus |
| Device enumeration | `wasapi::list_devices` | One call | COM enumeration on a short-lived thread |
| Shell call | `App::spawn_shell_call` | One per Explorer action | `SHParseDisplayName` + `SHOpenFolderAndSelectItems` off the frame; failures come back on the log channel (`explorer_tx`) |

### Preload cache and memory limits (`playback/policy.rs`, `playback/mod.rs`)

- Retained decoded audio: the **RAM budget** (default **32 MB**, range 16–512 MB, set
  in Settings → Playback → Memory), **16 residents**, and **one member may use the whole
  budget** but never more than 128 MB. Only the bag front of an eligible bin is armed;
  the rest of a bin streams, so a large board keeps at most one pick per bin resident.
- `policy::Caps` holds every cap, derived once from the budget
  (`Caps::from_budget_mb`). The loader, the eviction plan and the UI readout all use
  that one value, so they cannot disagree.
- A sound over the per-sound bound is refused for preload *before* decoding only when
  the container estimate is clearly over (5 % tolerance); otherwise it is decoded with a
  byte-bounded decode and admitted on its exact size. A sound whose container reports no
  duration is decoded and weighed the same way. The bounded decode bails at the per-sound
  cap, so a wrong estimate cannot spike memory.
- Admission is LRU: the not-currently-playing buffer with the oldest `last_used`
  is dropped to make room. The playing sound is never evicted. Lowering the budget
  trims the cache in place, also never evicting a playing sound.
- **Eviction only pays for cache caps.** `Refusal::evictable()` is true for
  `SoundCap`/`ByteCap` only; a sound that is too big on its own, a process at its
  ceiling, or a decoder that produced nothing is refused with **no victims**, so one
  unfittable file cannot dump a preload batch that has already loaded (skip-and-continue).
  The refusal is reported once per verdict. `set_retain` is the user action (turning
  retention on clears an old verdict); `sync_retain` is the passive re-assert the
  tab-switch sync uses, which keeps `refused`/`error` and clears `pending_play`, so A→B→A
  neither re-decodes nor re-logs the file and a stale trigger cannot fire later.
- The refusal wording is `Refusal::message(name)` — the size caps read
  `"<name>" is too big; Streaming from disk`, a member over the per-sound bound
  `"<name>" is too long; Streaming from disk`, the count cap
  `"<name>" streams from disk: the 16 sound preload limit is reached`, and an unreadable
  process commit `"<name>" streams from disk: the process memory usage could not be read`.
  `PlaybackEvent::Refused` carries `{ id, reason }`; the UI supplies the owning bin's
  name, so a refused arm reads `"Laughs" is too big`.
- A process commit ceiling is the last-resort valve; it scales with the budget
  (`max(125 MB, budget + 96 MB)`) and is compared against the measured commit minus a
  4 MiB headroom, so the budget binds first. If the query fails, the cache fails closed
  and refuses to grow.
- Everything that is not resident streams: one bounded channel (8 × 1024 frames,
  ~65 KB) regardless of file length. No playback path decodes a whole file.
- `show_ram_state` (default off) controls the chips, counts and toolbar pill; the
  per-member preload toggle lives in the bin drawer (Settings has only the global
  switch).
- A panic writes `crash.log` next to the executable before aborting
  (`panic = "abort"` leaves no other trail).

### Data flow

```text
Mouse/keyboard ──► App::update ──► Action ──► Bins::play / Editor / cfg
Global hotkey  ──► hotkey thread ──► Bins::play ──────────────┘
Loop Play      ──► Engine::start_loop ──► LoopStream thread ──► channel ──┐
                                                                          ▼
Bins::play ──► Playback::play(member) ──► resident? ──► Engine::play ──► Mixer (buffer voice) ──┐
                                     └► stream  ──► stream thread ──► channel ──► Mixer (stream voice) ─┤
                                                                                                        ▼
                                                                                          master gain, then rings
                                                                                │
                                                                    WASAPI thread (per output) ──► speakers
```

The UI never blocks on decoding or audio. Calls that need work (decode, device start,
loop open) hand it to one of the threads above.

---

## 2. Startup and shutdown

### Startup (`main.rs`)

1. `timeBeginPeriod(1)` improves the mixer's 5 ms tick; `--stats` starts the counter
   thread first (it must cover the whole run).
2. `--diag` runs the audio smoke test and exits; `--settings` opens on the Settings
   screen; otherwise continue.
3. `single_instance()` creates a named mutex derived from the executable path. If it
   already exists, the second process focuses the first window and exits.
4. `storage::load(app_dir())` reads `config/settings.json` and
   `config/libraries.json`, applying recovery/normalization.
5. The viewport is built: 960×540 inner size, 860×500 minimum, no OS decorations,
   resizable. Window size is deliberately **not** restored.
6. `App::new` runs:
   - applies `animate_ui` and the Windows animation flag;
   - installs themes from `config/themes/` (converts a 0.5.0 Markdown theme once,
     writes embedded JSON files if missing);
   - builds runtime `Bin`/`Library` vectors from storage;
   - creates `Engine`, then `Playback`;
   - creates `Arc<Bins>` and hands it to the hotkey service;
   - enumerates render devices, resolves Monitor/Cable, applies routes;
   - starts the hotkey/tray service;
   - records JSON fingerprints so the first save does not rewrite untouched files.
7. `eframe::run_native` enters the UI loop.

### Shutdown

- **Close/Alt+F4/tray Quit:** `quit = true`, save now, viewport closes.
- `App::on_exit` stops the loop decoder.
- `Drop for App` stops the loop again and persists settings/libraries.
- `Drop for Engine` closes the loop, shuts down WASAPI threads, stops the mixer thread.
- `HotkeyService::shutdown` posts a shutdown command and joins the thread: the tray icon
  is removed and the hidden window is destroyed (its `WM_DESTROY` unhooks the keyboard
  hook). Nothing is *unregistered* — bindings are an in-memory list the hook reads, so
  there is no OS registration to release.
- Saving is debounced during normal use; quitting forces one last write.

---

## 3. Storage

### Folder layout

```text
SoundDeck.exe
config/
  settings.json
  libraries.json
  libraries.json.bak / settings.json.bak   (one rolling backup each)
  *.corrupt                                (only after a failed parse)
  themes/
    graphite.json, macchiato.json, mocha.json, frappe.json, latte.json
    *.md.migrated                          (a 0.5.0 Markdown theme, converted once)
```

Paths inside the app folder are stored relative (`model::portable_path`), so the whole
folder can move together. Audio files outside are absolute references and are never
copied. `sounddeck.json` from older builds is imported once and renamed
`sounddeck.v1.json.bak`.

### `settings.json`

| Field | Meaning |
| --- | --- |
| `version` | Schema version (currently 2) |
| `active_library` | Selected tab at launch |
| `theme` | Theme id (file stem) |
| `layout` | `grid` or `list` |
| `monitor_device` / `monitor_name` | Preferred monitor endpoint + fallback name |
| `cable_device` / `cable_name` | Preferred cable endpoint + fallback name |
| `monitor_volume` / `cable_volume` | Linear `0..1` output levels |
| `master_gain_db` | `0..12 dB` master gain |
| `link_volumes` | One slider moves both outputs |
| `preload_hotkey_sounds` | Global RAM default for hotkey sounds |
| `ram_budget_mb` | RAM budget in MB for decoded audio (`16..=512`, default 32) |
| `loop_enabled` | Show the loop player |
| `loop_path` | Loop file reference |
| `loop_volume` | Linear `0..1` loop level, independent of outputs |
| `loop_on_monitor` / `loop_on_cable` | Route the loop to each output independently |
| `animate_ui` | UI motion preference |
| `minimize_to_tray` | Minimize hides to the tray instead of the taskbar |
| `show_gain_slider` | Show the master-gain slider in the board sidebar |
| `show_ram_state` | Reveal RAM/disk chips, counts and the toolbar pill (default off) |
| `stop_all_hotkey_enabled` / `stop_all_hotkey` | Stop-all hotkey switch and its label form |
| `cycle_tabs_ctrl_tab` | `Ctrl+Tab` / `Ctrl+Shift+Tab` cycle libraries (default off; the chords pass through untouched) |

`Settings::normalize()` clamps volumes, gain, trims/empties the loop path, and fills
missing fields through `#[serde(default)]`. `LibrariesFile::normalize()` clamps each
sound's `volume` and `gain_db` and fixes ids and empty names.

### `libraries.json`

```json
{
  "version": 3,
  "libraries": [
    { "id": 1, "name": "Main", "bins": [
      { "id": 4, "name": "Laughs", "hotkey": "Alt+4", "sounds": [
        { "id": 4, "path": "audio/laugh-01.wav", "volume": 1.0, "gain_db": 0.0, "ram": true },
        { "id": 9, "path": "audio/laugh-02.wav", "volume": 0.8, "gain_db": -2.0, "ram": null }
      ] }
    ] }
  ]
}
```

- Tabs are the array order. A **bin** owns `id`, `name` and `hotkey`; its `sounds` are
  members with their own `id`, `path`, `volume`, `gain_db` and `ram`. The runtime `Bin`
  carries a `library_id` derived from the tab it is nested in; the persisted member does
  not (the bin does).
- `ram: null` means “inherit the global preload setting”; a bin with no hotkey writes
  `null` for every member (FR-5.3.5).
- `gain_db` is the per-member trim (clamped `-12..=+12` on load through
  `audio::engine::clamp_gain_db`); a file from before the field is `0.0` through
  `#[serde(default)]`, and a value written under the old `-24` floor loads at `-12`.
- Bin ids and member ids are globally unique in their own spaces. `next_bin_id` and
  `next_member_id` are derived from the maxima.
- **The version is read before the shape** (`storage::parse_libraries_text`), because
  every struct is container-`#[serde(default)]`: a v2 file would otherwise parse as a v3
  board with no bins. A v2 file is upgraded in memory — each sound becomes a one-file bin
  with the same id, name and hotkey — and the next save writes v3.

### Writes, backups, recovery (`storage/io.rs`)

- Write `<file>.tmp`, rotate the current `<file>` to `<file>.bak` (only when it still
  parses as JSON, so a truncated save can never overwrite the last known-good backup),
  then rename the tmp into place. If that rename fails (an AV scanner or indexer holding
  the target), the tmp is copied to a `<file>.staged` sidecar and *that* is renamed in:
  the live file is never opened for writing, so a failed save cannot truncate it.
- UTF-8 **without BOM** on write; a leading BOM is tolerated on read.
- Startup recovery order: main → `.tmp` → `.bak`; a bad file becomes `.corrupt` (numbered
  snapshots). If no snapshot name is free or the rename fails, the unreadable main is left
  in place and the `.bak` is loaded without writing over it.
- Only the two known `<settings|libraries>.json.tmp` sidecars are swept after load; other
  user `.tmp` files in `config/` are left alone. The sweep's inspection read is capped at
  8 MiB and an over-cap temp is kept; loading the app's own config is uncapped.
- Saves are debounced (~700 ms). Fingerprints (`last_settings_json`,
  `last_libraries_json`) prevent a slider move from rewriting the library file.

### Migration (`storage/migrate.rs`)

Runs only while **neither** `config/settings.json` nor `config/libraries.json` exists: a
half-written board is the newer data, and the legacy import must never rotate it away. It
reads the legacy single file, groups sounds by `library_id` as one-file bins, writes
libraries then settings, and renames the old one `sounddeck.v1.json.bak` (numbered if that
name is taken). A `sounddeck.json` that sits beside an existing board is left untouched.

A v2 (0.6.0) `libraries.json` is not a migration step but the loader's version-aware
parse (`storage::parse_libraries_text`): the same rule runs against the main file, `.tmp`
and `.bak`.

### Export/import bundle (`storage/bundle.rs`)

`Export configuration` writes settings + libraries into one JSON document
(`{ "app": "sounddeck", "bundle": 2, "settings": …, "libraries": … }`) via
`io::write_text_atomic` (atomic, no rolling `.bak`: the target is a file the user picked).
Import reads the stamps first, then parses `settings` and the `libraries` member with the
version-aware parser (a v1 bundle carries v2 libraries and upgrades); it validates the
`app` stamp and refuses a bundle newer than 2, then runs the same `normalize()` a load
runs. Only `App::apply_import` touches the board — nothing is applied until the user
confirms. The bundle's two members are the config files' own shapes, so an import
restores the settings and the whole board — but not `config/themes/`: a custom theme id
that has no file on this PC falls back to Graphite with a warning. Audio files are never
copied (FR-5.3.14).

---

## 4. Audio

### Format

Everything internal is **48 kHz, stereo, interleaved `f32`**. `audio/decode.rs` decodes
any supported file with Symphonia and converts it once; `audio/resample.rs` performs
stateful linear interpolation with an absolute output-frame counter, so the result does
not depend on decode block size. The 20-minute limit belongs to the preload path only: a
longer file streams normally and simply never becomes resident.

### Bins (`playback/bins.rs`)

The triggerable unit. `Bins` holds one `BinState` per bin: the members with their
`present` and `armable` flags, whether the bin may arm at all (hotkey + active library),
a shuffled `bag`, `last_played` and `armed`. It is an `Arc` shared by `App` and
`HotkeyService`; the hook thread calls `bins.play(bin_id)` so a press never waits for a
frame, and the UI drains `BinEvent::{Played, Empty}` for the flash and the empty-bin log.

- **Pick:** pop the bag; when it empties, reshuffle with the last play kept out of the
  first slot. Every present member plays once per cycle, never twice in a row across the
  boundary (unless it is the only one); missing members are pruned; a press during an
  arm's decode waits for it (`pending_play`) instead of re-rolling.
- **Preload:** only the bag front is armed. A one-file bin keeps its only member
  resident. Arming uses `sync_retain` (verdicts survive); the drawer's per-member toggle
  uses `set_retain`.
- **Locking:** registry methods return an `ArmPlan`; `Bins::apply` calls `Playback` only
  after the registry guard is dropped (`Bins` → `Playback` → engine). `set_bin`,
  `retain_bins`, `clear` and `mark_missing` are the write API; `App::refresh_bins` pushes
  everything after a membership, hotkey, tab, preload or import change.

### Playback registry (`playback/mod.rs`)

`Playback` maps **member** IDs to `Playable` entries:

| Field | Meaning |
| --- | --- |
| `path`, `volume`, `gain_db` | Current file, stored linear volume and per-member dB trim |
| `samples` | `Some(Arc<Vec<f32>>)` when resident |
| `loading`, `pending_play` | Preload in flight / play when it finishes |
| `error`, `missing` | Last decode/link error; existence checked at startup and on playback when not resident |
| `lock` | Open read handle that denies delete/rename while the member is on the board |
| `refused` | Why the cache declined; survives a tab round trip and is cleared only by Reload, relinking or a fresh user toggle. A refusal the cache cannot pay for (`evictable()` false) evicts nothing and is reported once |
| `duration` | Container duration for stream progress |
| `probe_pending` | A probe worker is reading that duration right now (one per member) |
| `generation` | Invalidates stale loader results |
| `retain` | Per-member preload flag |

- **Resident:** trigger plays the cached `Arc` immediately.
- **Not resident:** `policy::route` is only a cheap pre-filter: preload is off, or the
  container estimate is clearly over the per-sound bound. Everything else is decoded off
  the trigger path and then admitted on its exact bytes; budget fit is decided by
  `admit`/`evict_to_fit`, not by `route`. There is no full-file decode on the trigger
  path.
- **Stream:** a bounded channel feeds a streamed mixer voice; memory is constant.
- **Duration probe:** a streamed sound with no known length gets one detached
  `sounddeck-probe` worker (`probe_pending` deduplicates, `generation` discards stale
  results), so progress appears from the next trigger instead of probing on the
  trigger path.
- **Lock:** every configured file holds a read handle whose share mode omits
  delete. Windows therefore refuses rename/delete until the sound is removed from
  the board or the app exits. Decoders can still open the file.
- The loader is a single thread reading a channel, so preload jobs are serialized, and
  it moves on to the next job when one sound cannot be admitted (skip-and-continue).
- `PlaybackEvent::{Loaded, Failed, Refused, Warning}` is polled by the UI; the name in a
  refusal is the owning bin's, supplied by `App`.
- Hotkeys call `Bins::play` from the hotkey thread; `Bins` calls `Playback` after its own
  lock is released, and `Playback` state is behind a `Mutex`.

RAM is a **lookahead**: `App::refresh_bins` marks the bag front of every eligible bin
(hotkey + active tab + the member's flag) as armable, and `Bins` arms exactly that one.
Switching tabs pushes `arm_allowed = false` for the old tab (arming nothing, disarming
the old fronts) and `true` for the new one, then `sync_retain` re-asserts the survivors
(verdicts survive). The Memory switch sets the per-member flags and re-arms the fronts;
it does not keep a whole bin resident.

### Mixer (`audio/engine.rs`)

```text
Mixer
  voices: Vec<Voice>       sound effects (exclusive)
  loop_rx/loop_chunk       streamed loop track (exempt)
  monitor_gain/cable_gain  output levels (linear)
  master_gain              dB → linear
```

`Mixer::render(monitor, cable)`:

1. Mix each `Voice` into the common monitor buffer (2.5 ms fade-in, 5 ms fade-out).
2. Copy it to the cable buffer.
3. Mix the loop chunk, wrapping as needed, scaled by `loop_volume`; write it only to
   the outputs enabled by `loop_on_monitor` / `loop_on_cable`. The chunk is consumed
   even when both are off, so the stream keeps its position.
4. Apply `master_gain` to both buffers and clamp to ±1.0.
5. Remove finished voices; the ring push applies each output's volume.

`Engine::play(id, samples, volume)` is **exclusive**: every current voice is told to
fade out before the new one is pushed. `stop_all()` does the same to every voice. The
loop is a separate field and is deliberately untouched by both.

The mixer thread sleeps to its next 5 ms chunk deadline, renders 5 ms chunks, catches up
at most four chunks if late, and pushes to each `Ring` only when that output has a
consumer. With no voices and no loop it parks on a wake channel for up to 50 ms;
`timeBeginPeriod(1)` is about timer resolution, not this cadence.
`Mixer::active()` reports each live voice with `progress: Option<f32>`: `None` while a
stream's total length is still unknown (the UI then draws no progress line instead of a
full one), `Some(0..=1)` once the probe has reported the duration.

### Output rings and meters

- Each output has one `Ring` (producer: mixer, consumer: WASAPI thread).
- Capacity is **0.15 s**. This bound is the main start/stop latency.
- `push_scaled` applies the per-output volume; `pop_into` is called by the device
  thread, converts samples, and records the peak with an atomic.
- `Engine::take_levels()` reads/clears those consumer-side peaks, so the UI meter
  matches what the device received, not what the mixer prepared.
- The sidebar applies its own decay/peak-hold; the audio layer only reports peaks.

### WASAPI (`audio/wasapi.rs`)

- Enumerates active render endpoints on a COM thread.
- Opens each endpoint in **shared mode** with event-driven callbacks, the device mix
  format, and a per-device render thread.
- Pulls 48 kHz stereo from the ring, linearly resamples to the device rate, maps
  channels, and writes the WASAPI buffer. If the ring is empty it pads silence.
- Reports `DeviceStarted`, `DeviceError`, `Stopped` (defensive — the normal exit is
  `DeviceError` or a requested stop) and warnings through a channel.
- An endpoint may belong to one slot only. The UI refuses the second choice (FR-5.5.2);
  if a hand-edited config still holds two equal ids, `set_routes` keeps Monitor, closes
  Cable and warns.
- Device changes are applied by `App::apply_routes`, which calls `Engine::set_routes`
  with a real device from the current enumeration: `route_slot` resolves the stored
  endpoint (id → name) and, when it is gone, substitutes the Windows default (Cable:
  a `cable`/`virtual`-named device first, never the Monitor's) and reports it. The
  stored id and name are left alone so `Refresh devices` restores a re-plugged
  device; `retune_slot` refreshes a stale name in place (and saves).

### The looping track

`audio/stream.rs`:

- Spawns one decoder thread when Play is pressed. It opens the file, seeks/reopens at
  end of pass, converts to 48 kHz stereo, and sends 1024-frame chunks.
- The channel holds 8 chunks (~170 ms); a full channel parks the decoder in `send`.
- `LoopState` is `Idle`, `Playing`, or `Error`. Start is optimistic (Playing at once);
  errors replace it. There is no Buffering/Underrun state.
- Stop drops the receiver first (unblocking the sender), clears the mixer chunk, joins
  the decoder, and returns to Idle.
- Loop volume is applied in the mixer. It does not alter Monitor/Cable.
- Any length works; memory stays under ~1 MB of buffers.

### Volume and gain

- Stored sound/output/loop volumes are linear `0..1`.
- UI positions are logarithmic over −60…0 dBFS (`ui/volume.rs`), so the slider matches
  perceived loudness. All callers use the same curve and percentage formatter.
- Master gain is separate, `0..+12 dB`, applied to the whole mix; right-click resets.
- The slim `volume::bar` supports click/drag and wheel; it consumes the scroll while
  hovered and carries no icon.
- `egui::Slider` rows (output volumes, master gain, trim, RAM budget) go through
  `theme::accent_slider`: solid accent fill, field-coloured rail, both opaque. A bare
  slider takes the translucent `selection.bg_fill` (reads teal) and its rail is the card
  colour, so it disappears on a card.
- `audio::engine::clamp_gain_db` is the single range clamp (`-12..=+12`, NaN/inf → `0`):
  `effective_gain`, `Settings`/`LibrariesFile::normalize` and the gain dialog all use it.
  The dialog snaps to 0.5 dB steps and applies nothing before OK.

---

## 5. Hotkeys and tray (`hotkeys.rs`)

- `Hotkey` stores modifiers + a virtual-key code, parsed from strings such as `Alt+2`,
  `Ctrl+Shift+S`, `F8`.
- The service runs one background thread with a hidden message window and a low-level
  keyboard hook (`WH_KEYBOARD_LL`).
- `set_bindings` updates the hook's binding list; no OS registration is involved, so the
  hook never competes with another app *for* the key — but because the keystroke is passed
  through (FR-5.7.2), the focused app still reacts to it, and a blocklist exists precisely
  so app shortcuts such as `Ctrl+C` are not bound. Within the app a chord has exactly one
  owner: `chord_owner` / `duplicate_sounds` hold the rule (stop-all beats bins, the
  first bin in tab order beats later ones — recency never wins), the capture dialog
  refuses a taken chord before it is saved, and `App::sync_hotkeys` re-applies the rule on
  every rebind, unbinding each loser exactly like a manual clear.
- The hook callback looks up the modifier+key and posts `PLAY_MSG` to the hidden
  window; the window calls `Bins::play(bin_id)` (the pick + preload happen there, on the
  hook thread) and emits `ServiceEvent::Pressed` to wake the UI. The flash and the
  `now:` member arrive on `BinEvent`.
- The callback always calls `CallNextHookEx`, so the focused app receives the original
  keystroke. Auto-repeat is ignored per key press until key-up.
- Before matching, the hook checks `own_window_is_foreground` (foreground window's PID
  against `GetCurrentProcessId`): a chord typed into SoundDeck's own search, rename or
  library field is tracked but not dispatched, so the app never triggers itself. The
  `SetFocusHotkeys` command (`hotkeys_while_focused`, Settings → Playback → Hotkeys →
  **Trigger while focused**, default off) lifts that guard. Pass-through is unaffected.
- Held keys live in a `HeldKeys` set, pruned against the OS key state on every event, so
  modifiers are derived from what is physically down and a missed key-up cannot wedge a
  hotkey.
- The service reports `ServiceEvent::{Pressed, StopAll, Tray, TrayReady, Fatal}`; the UI
  drains those on its own thread.
- The tray icon supports double-click show/hide, right-click menu (Show/Hide, Stop
  all, Quit), and a tooltip reading `SoundDeck - N playing` while anything sounds and
  `SoundDeck - N bins` otherwise (rebuilt only when that pair changes). Single
  left-click is deliberately inert.
- Minimize follows `minimize_to_tray`: the custom button and an observed OS minimize
  hide to the tray when enabled, otherwise the window stays in the taskbar. Showing
  from the tray restores, focuses and clears stale meter peaks.
- Only the active library's bins are bound; switching tabs rebinds and re-arms their
  next picks. Win-key chords are bindable: egui carries
  no Win modifier flag, so the capture path folds the physical Win state into the chord
  (`chord_from_egui`); when the shell swallowed the chord entirely and egui saw no event,
  it derives the chord from the physical keyboard (`held_chord`) with the same
  `KEYS`/`Mods::from_keys` tables the hook matches with. Mouse buttons are unsupported; no
  administrator rights are needed. Because the hook passes the key through, a Win chord
  also fires the Windows shortcut (the README says so).
- `BLOCKED_CHORDS` (Windows editing set + the board's own shortcuts + `Alt+F4`) is never
  bindable: `blocked_reason` gives the one message (`"<chord> is a system shortcut and
  can't be used"`) that capture shows, and `parse_bindable` is the config-facing parser, so
  a hand-edited blocked chord is unbound at load (sound or stop-all) through the normal
  invalid-hotkey path, with the sound kept and a warning logged.

---

## 6. UI (`app.rs` and `src/ui`)

### Frame structure

eframe 0.37 splits the frame into two calls. `App::logic(ctx, frame)` does everything
that is not painting and runs even while the window is hidden (eframe runs a logic-only
pass then). `App::ui(ui, frame)` is the paint pass; the `Ui` is the root, with no margin.

`logic`:

1. Detect Settings opening/closing; set fade timestamps and clear text focus.
2. Debounce search, poll playback/engine/hotkey events and the shell-failure channel.
3. Handle close requests and OS minimize; while `hidden`, run `hidden_tick` and return.
4. Global shortcuts, window-edge resize, `tick`. egui reads Tab for focus navigation
   *before* the UI pass, so a `Ctrl+Tab` switch parks the focus on `TAB_FOCUS_BLOCK` to
   cancel the grant (cleared at the end of `ui`) — without it the chord dies until the
   window is clicked.

`ui`:

1. `egui::Panel::top` title bar, `egui::Panel::bottom` status bar.
2. `egui::Panel::left` settings rail, or `egui::Panel::right` board sidebar.
3. `egui::CentralPanel` with the settings content or the board's main page.
4. Window chrome, drop overlay, drag ghost, modals (all on `ui.ctx()`).

`tick` also debounces saves, updates the meters, and hands the frame pacing to
`repaint_interval()`: 33 ms while audio is moving, 100 ms with Settings open during
audio, and 1 s when idle. `handle_actions` only requests an extra frame when it
actually did something.

### Idle and hidden behaviour

A hidden window is *minimized*, not hidden with `Visible(false)`. With the latter,
winit stops delivering paints, eframe stays in `ControlFlow::Poll` and burns a full
core while the UI never runs, so tray events are never drained and the window can
never be restored. Minimizing keeps the frame loop alive and lets the idle timer do
its job. While `hidden`, `logic` runs `hidden_tick` only (loop state, save debounce,
tray tooltip) and `ui` returns without painting.

`ITaskbarList::DeleteTab` removes the taskbar button while parked in the tray and
`AddTab` restores it. The OS-minimize detector reacts to a transition only, with a
400 ms guard after a restore, because a level check re-hid the window immediately.

`--stats` writes one line every 5 s to `%TEMP%\sounddeck-stats.log`: fps, frame
time, repaint interval, mixer wakeups, ring underruns and loop state. The process
runs at below-normal priority; the mixer and render threads raise themselves to
above-normal so audio still meets its deadlines.

### Board

- **Title bar:** logo, library tabs, window buttons; draggable except over tabs. The three
  window buttons are contiguous, full title-bar height, and flush with the right edge; a
  hover fills the whole cell (square, no inset), grey for minimize/maximize and red for
  close — not a rounded card hover.
- **Sidebar:** scrollable part is Load sounds, layout switch, Monitor/Cable devices +
  volumes + link, master gain (optional), **Stop all** button (when its hotkey is
  enabled; the key itself is set in Settings), loop card (when enabled); the footer below
  it is **pinned** (credit → peak meter → Settings button) and never scrolls. Compact
  layout (<620 px sidebar height) hides labels, dB scale and credit. A long device name
  truncates to the panel width: `ComboBox::width` is a minimum, so the button label is
  elided before it is built, or every row below it is pushed past the right edge.
- **Main page:** search toolbar + RAM pill, grid/list of the active library, empty/no
  results states, drop handling. The toolbar and the grid both size from
  `board_content_width(ui)` (available width less the floating scroll-bar gutter), which
  is what keeps the pill and the last column on one right edge.
- **Cards/rows:** a card is a **bin**. Name, hotkey pill, RAM/ARMING/DISK chip, missing
  count, and either the volume bar (one-file bin) or `N sounds` (multi-file bin, which
  shows `now: <file>` while a pick sounds and ~2 s after); the progress line appears once
  the playing member's total duration is known. The context menu is Play, Stop,
  **Edit bin…**, Set hotkey, Move to, RAM actions and Remove; a one-file bin also keeps
  Set gain…, Locate and Show in Explorer. The chip and the `N sounds` control open the
  drawer.
- **Bin drawer:** an inline panel under the card or row, not a modal, so the card stays
  visible and playable. It has the bin name, Add sounds… and Done, and one row per member:
  name (truncated, tooltip = path, click auditions), volume bar, gain value (opens the
  shared gain dialog for that member), per-member preload toggle, the armed marker,
  Locate when missing, and remove. Edits are collected as `Action`s and applied by the
  board's normal action pass. One drawer is open at a time (`App::open_bin`); `Esc`
  closes it, and it closes itself when its bin is deleted, moved to another tab or
  hidden by a filter. The drawer is excluded from the card/row drop rects.
- **Actions:** cards/rows, the library bar and the drawer push `Action` values;
  `handle_actions` drains one buffer per frame. Board actions carry **bin** ids; per-file
  actions (volume, gain, Locate, audition, preload) carry **member** ids. Singleton chrome
  (sidebar, title bar, status bar, Settings, tray) mutates directly.
- **Selection/search/drag:** search filters the bin name plus every member's file name.
  Drag semantics: a card body merges into it, `Alt` inserts before/after by the pointer
  half, a gap or empty area inserts at the nearest card boundary, a library **tab** moves
  the bins (the active tab is unchanged), and dropping files on a card appends to it.
  `Ctrl+G` groups the selection, `Ctrl+Shift+O` adds files as one bin, and Delete/undo use
  the one-slot `Undo` enum (`DeleteBins`, `RemoveMember`, `Merge`, `Group`).
- **Multi-select:** `Selection { ids, anchor }` over bins. A plain click plays and
  collapses to one; Ctrl+click toggles; Shift+click takes the visible range from the
  anchor; a drag that starts on empty board space draws a marquee. Delete removes the
  batch as one undoable unit; the context menu on a multi-selection offers **Move N bins
  to**, **Group N bins…** and **Remove N bins**; dragging a selected card drags the whole
  block, and a block dropped on a card merges all of it. A right-click outside the
  selection picks that card first; the menu itself is a `container_context_menu` on the
  card, so a secondary click over the pill, chip, close X or volume bar opens it too.
  Releasing a drag outside the board view (sidebar, toolbar, status bar) cancels it.

### Settings screen

- Reached from the sidebar, `Ctrl+,`, or `--settings`; replaces the board.
- Left rail: Back, Playback, Appearance, Window, General (bottom).
- Content: fixed header + per-tab scroll; grouped cards and label/control rows.
  `SettingsTab` holds the tab metadata. Text is intentionally terse: explanations live
  in row tooltips, not in paragraphs (FR-5.9.15).
- Tabs: Playback (Looping, Memory, Hotkeys), Appearance (Theme,
  Animation), Window (System tray, Sidebar, Tab navigation), General (Configuration,
  Reset, About, Support).
- Memory's RAM switch edits `preload_hotkey_sounds` and applies it to every eligible sound
  in the active library. It is never disabled and shows partly-on when the per-sound chips
  disagree; with no eligible sound it edits the stored default alone.
- Two columns: `settings_columns` puts the tab's editable main column beside a
  read-only info column (`settings_playback_info` / `settings_general_info`) when
  `settings_two_columns(content_width)` holds; otherwise it stacks the info panels under
  the main column, so no status is lost on a narrow window.
- Layout metrics live in the `SETTINGS_*` consts (SPEC FR-5.9.8 / §7.2). The
  two-column breakpoint is derived from the row-stack breakpoint
  (`SETTINGS_TWO_COLUMN_MIN_W = SETTINGS_ROW_STACK_W + SETTINGS_INFO_COL_W +
  SETTINGS_COLUMN_GAP`), so the main column can never be too narrow for its own rows.
- Every row goes through `settings_row`: one label column (label at the row's left
  edge), one control column (control flush with the row's right edge), one 28 px row
  height, both vertically centred. `settings_value`, `settings_toggle`
  (`settings_toggle_hinted` for a tooltip), `settings_status_row` and
  `settings_hotkey_row` are the only row builders; a detail line under a row starts at
  the same label origin (`settings_detail` / `settings_detail_colored`). Rows stack below
  `SETTINGS_ROW_STACK_W`; the stacked control block is right-aligned the same way.
- `settings_hotkey_row` is the one hotkey row (stop-all today): key
  pill + Set/Change + Clear, and it returns a `HotkeyRowAction` so the caller opens the
  shared capture modal (`CaptureTarget::StopAll`) or clears the binding. The pill and the
  buttons use explicit ids (`ghost_button_at`) so two rows cannot share interaction state.
- Reset: the only reset is General → Reset → **Reset all settings**, behind the existing
  confirmation (`Settings::reset_all`). There is no per-page reset and no
  `SettingsGroup`.
- Devices, output volumes, link and master gain live in the sidebar, not Settings.
  Device failures and substitutions go to the activity log only.
- Immediate save; no modal, no backdrop. `Esc` closes a popup first, then Settings.
- Shared helpers: `settings_group`, `settings_row`, `settings_value`,
  `settings_toggle` / `settings_toggle_hinted`, `settings_status_row`,
  `settings_hotkey_row`, `settings_key_pill`, `settings_detail(_colored)`,
  `settings_divider`, `settings_switch`, `settings_nav_item`, `settings_back`;
  `pressable` is the button press tween + overlay.
- Values that walk the sound list or lock the playback registry (`ram_summary`,
  `cache_usage`) are cached in `PlaybackStats`; the theme list is cached in
  `theme_choices` and rebuilt on reload.
- Board-only shortcuts are disabled while Settings is open; `Ctrl+Q` still quits.
- While a text field has focus (`ctx.text_edit_focused()`), every board shortcut is
  suppressed: add files, focus search, layout, undo, delete, play, rename. `Ctrl+Q`
  and `Ctrl+,` stay available, and `Esc` never stops playback from a focused field.

### Modals

Capture hotkey, rename, set gain, delete library, import confirmation,
reset-all confirmation and activity log use `egui::Modal` with a **transparent** backdrop,
so the board stays visible without a dim layer and input cannot leak through. They share
`modal_header` + `close_button` (red hover), are anchored on `App::content_rect` — the
rect the body (board or Settings content) was painted into — so a dialog opened from
Settings centres on the settings content instead of the window, and take keyboard input
directly where needed (hotkey capture, the gain field).
`modal_shell` closes through `ModalResponse::should_close()`: only the topmost modal
reacts to `Esc`, and a click outside is ignored while one of the modal's own popups is
open, so closing a `ComboBox` dropdown cannot also dismiss the dialog.
The delete-library dialog states the bin count and offers move-to-a-library,
delete-the-bins, or cancel; nothing is applied until a button is pressed. The import
dialog states both the current board's and the incoming file's bin/sound/library counts,
and `Replace` is the only path into `App::apply_import`; the reset dialog only guards
`Settings::reset_all`.
The sidebar divider is painted inside the central-panel layer, not as a separate
top-level layer, so it can never draw over modals or popups.

### Theme system (`ui/theme.rs`, `theme_file.rs`, `theme_defaults.rs`)

- `config/themes/<id>.json`: one pretty-printed object — `name`, an optional `light`
  flag, then one key per colour token (`"#RRGGBB"`, `#` optional).
- Tokens: bg, panel, panel_deep, card, card_hover, field, border, border_soft, text,
  muted, faint, accent, purple, amber, red (optional `accent_soft`).
- Missing/invalid token → Graphite's value. **The file stem is the id** (that is what
  `settings.json` stores and every lookup matches); `name` is the display name (missing or
  empty → the id) and it is the whole dropdown label — `theme::available()` adds no file
  name or id suffix. `accent_soft`
  is derived when absent. A file that is not valid JSON is skipped with a warning; the
  other themes still load.
- Seeding writes the five embedded palettes as JSON only while the folder holds **no**
  theme file in either format, and never overwrites an existing file.
- Migration: a 0.5.0 `<id>.md` is parsed by `theme_file::parse_markdown` (the only
  reader of that format), written out as `<id>.json` and renamed `<id>.md.migrated` —
  never deleted. When both formats exist the JSON wins and is not touched. One warning
  line per conversion.
- Reload is manual; `reload_from(dir)` is the test seam behind `reload()`. A reload
  re-resolves the active id (an edited colour repaints without reselecting) and an
  unknown id falls back to Graphite with a warning naming the id and the available ones;
  the UI then corrects the stored id to `graphite`.
- The runtime registry is `RwLock<Current { id, palette }>` read through a
  generation-tagged thread-local snapshot; `apply_style` maps it to egui and
  sets `interaction.selectable_labels = false`, so static chrome never paints a
  selection while every `TextEdit` keeps normal selection and editing (SPEC UI-9).
- A vanished id falls back to the **built-in** `theme_defaults::graphite()`, not to a
  `Graphite.json` in the folder (that file may be what vanished).
- Radii: `SM=5`, `MD=8`, `LG=12`, `XL=14`; use these instead of literals.
- Fonts: Satoshi regular/medium; `theme::ui_font` / `medium`; `truncate` for ellipsis.

### Motion (`ui/anim.rs`)

- 60–90 ms ease-out tweens for hover, press, fades and the layout pill (the pill's smear
  is 160 ms); no bounce.
- `hover_fill` is the one hover surface for a card (resting `card()` lifted toward
  `text()` by `HOVER_LIFT`): the loop card and the stop-all card both paint through it,
  so a hover cannot read differently on the two (SPEC UI-8).
- `animate_ui` **and** the Windows client-area animation flag gate everything; when
  disabled, tweens snap.
- Tween state lives in egui memory keyed by stable IDs; repaints are requested only
  while settling.

---

## 7. Feature walkthroughs

### Add sounds

`Load sounds`/drag-drop → `add_files` expands folders, filters supported extensions,
skips duplicates board-wide, and creates **one one-file bin per file** (ids from
`next_bin_id`/`next_member_id`, every member registered with `Playback`). Files or a
folder dropped on a card go to `append_files_to_bin` instead. `Ctrl+Shift+O` (or
**Add sounds as one bin…**) calls `add_files_as_one_bin`: the chosen files become one
bin, named after their common folder (else `New bin`). `Ctrl+G` groups existing bins
(`group_into`). Every path saves and refreshes the pick registry.

### Play a bin

Card click/Space/hotkey → `Bins::play(bin_id)`. The registry pops the bag front, records
the last play, arms the next front, then calls `Playback::play(member)` outside its lock.
Cached RAM samples go straight to `Engine::play`; anything else streams from disk.
`Engine::play` fades out all current voices (exclusive) and starts the new one. A
one-file bin re-arms its only member, so it stays resident. Every member missing logs
`"<bin>" has no available sounds` and plays nothing; a member deleted mid-session fails
once, is marked missing, and leaves the next bag.

### Libraries and active tab

Tabs are `Library { id, name }`; bins carry `library_id`. Switching calls
`sync_active_library`: rebinds hotkeys for the new tab, pushes armability for every bin
(arming the new tab's fronts, disarming the old ones), locks every member, and stops
sound playback. The loop is unaffected. Deleting a library opens a dialog
(`deleting` state) that moves its bins to a chosen library or removes them from the
board; audio files are never touched, and the last library cannot be deleted. A library
with no bins has nothing to move or remove, so `delete_library` skips the dialog and
goes straight to `confirm_delete_library(id, LibraryDeleteOutcome::Remove)`.

### Merge, group and undo

Dropping bins on a card calls `merge_into` (`app.rs`): members append in tab order,
duplicate member ids are skipped, the target keeps its name and hotkey (or takes the
first source chord), the sources leave the board, and the result is one `Undo::Merge`
record. `Ctrl+G` calls `group_into`: a new bin at the first source's position with the
first name/hotkey and every member in tab order, recorded as `Undo::Group`. A member
removed from the drawer records `Undo::RemoveMember` (the last member records
`Undo::DeleteBins`). `Ctrl+Z` dispatches on the enum; `undo_merge` gives a borrowed chord
back and removes exactly the contributed members. Any add/remove/merge/group/move/import/
library delete clears the slot.

### Bin drawer

The RAM chip, **Edit bin…**, or a multi-file card's `N sounds` control opens
`App::open_bin`. The board paints `bin_drawer` under that card (grid) or row (list), from
one `info_map` and the registry snapshot, with one `member_row` per member (audition on
the name, volume, gain, preload, armed marker, Locate, remove). **Add sounds…** appends
through `append_files_to_bin`; **Done** and `Esc` close. Because it is inline, the board
stays interactive and its actions flow through the same per-frame buffer; nothing is
applied from a modal callback.

### Missing files

`Playback::info` reports missing if no samples and the path is gone. A card shows
`N missing` and the tooltip names the members; triggering a bin with every member missing
logs `"<bin>" has no available sounds` and does nothing else. `Locate` in the drawer (or
the one-file card's context menu) opens the picker; `relink_member` updates the path and
the bin's search key, then refreshes presence. The folder is never scanned automatically.

### Volume and gain

Sound volume bars and the loop card use `ui/volume.rs`. Output sliders use the same
curve. `set_slot_volume` applies the link rule. Master gain is dB-only and global;
the sidebar row can be hidden in Settings → Window.
All values are persisted immediately (debounced).

A member also carries a `gain_db` trim (`-12..=+12`, default `0`), set from the one-file
card's context menu or the drawer row (**Set gain…** dialog: slider + numeric field,
0.5 dB steps, nothing applied before OK). `audio::engine::effective_gain(volume, gain_db)`
is the only place the two are multiplied and `engine::clamp_gain_db` the only range clamp;
`Playback::play` / `set_volume` / `set_gain` hand the engine that one linear gain, so a
live trim change and a live slider move share one path. A boosted sound may exceed unity
inside the mixer — the master stage clamps the mix.

### Loop

Enable in Settings → Playback → Looping and choose the file there; the same section
routes the loop to Monitor and/or Cable. Play/Stop and volume live on the board loop
card. It survives tab switches, `Stop all`, and tray minimize, and stops on quit or when
disabled.

### Settings and version

Settings → General reads the version from `Cargo.toml` at compile time. Config folder
uses `explorer`. Developer values are constants until replaced.

### Backup, restore and reset

`General → Export configuration` writes `storage::bundle::to_json(cfg,
storage_libraries())` to the chosen file with `io::write_text_atomic`.

Import reads and validates the file, then the confirmation dialog calls
`App::apply_import`: stop all audio and the loop, retire every `Playback` entry, rebuild
the board with `build_board` (the function startup uses), `apply_config` (theme, motion,
output levels/gain, endpoint resolution, loop routing, stop-all, hotkeys, RAM retention)
and save. Nothing is applied before Replace.

`apply_config` is also the reset path: `Settings::reset_all` changes only the `Settings`
value, then the same re-apply runs. Libraries, sounds and audio files are never touched
by it.

---

## 8. Concurrency and invariants

- **UI thread owns App state.** Playback/engine state is behind mutexes because the
  hotkey/mixer threads touch it.
- **Lock order:** UI → `Playback.state` → `Engine.mixer`; avoid the reverse. The
  encoder/decoder never calls back into the UI.
- **Channels:** loader jobs, playback events, audio events, loop chunks, hotkey/tray
  events, and the shell-failure log channel (`App::explorer_tx`, filled by
  `sounddeck-shell` workers). Channels are drained on the UI thread.
- **Generations:** loader results are ignored if the sound's generation changed while
  decoding (path change/reload).
- **Exclusive voices:** only `mixer.voices`; the loop lives outside that list.
- **All audio is 48 kHz stereo f32** until the WASAPI thread converts per device.
- **Saved volumes are linear; displayed positions are logarithmic.**
- **Only the active library is live** for hotkeys and RAM; the loop is global.
- **No audio file is copied.** Paths are references.
- **Writes are atomic** and backed up; no growing history.
- **One process per exe path.**
- **Do not block the UI thread** on decode, join, or device work; if an operation can
  take time, it belongs on a worker thread.

---

## 9. Errors and logging

`StatusKind` is `Info`, `Success`, `Warning`, or `Error`; the status bar shows the latest
entry and `Activity log` keeps the last 200. Every entry goes through one
`record_status` helper, which refreshes the newest entry when the message repeats
instead of stacking copies (SPEC UI-6) and drops the oldest at the cap. Sources:

- storage recovery/migration warnings;
- theme parse/reload issues;
- device enumeration/open/stop failures;
- hotkey registration conflicts;
- decode/load/missing-file failures;
- loop decoder errors;
- save failures (reported once until a save succeeds).

Missing audio is not fatal: the sound stays in the library and can be relinked.
Device failures leave the engine running with the other output. Save failures keep the
current in-memory state and retry on the next debounce.

---

## 10. Testing and diagnostics

```powershell
cd sounddeck
cargo test
cargo build --release
.\target\release\sounddeck.exe --diag path\to\sound.wav
```

- 314 unit tests cover storage recovery/round-trip, version-aware v2→v3 upgrade (main,
  `.tmp`, `.bak` and bundle v1), id normalisation and duplicate paths, settings-field
  coverage, bundle validation, resampling (chunk invariance), loop streaming (wrap, stop,
  file release, errors), mixer loop gain/wrap/routing, `effective_gain`/`clamp_gain_db`,
  volume curve/clamps, hotkey matching and the blocked-chord table, the bag rules
  (single/two/N members, no cycle-boundary repeat, missing skipped, arm/disarm on a tab
  switch), merge/group outcomes, drop targeting, settings row/column geometry, and
  theme-file parsing.
- Tests use temporary directories named with the process/time; no user data.
- `--diag` enumerates devices, opens Monitor/Cable, decodes a file, plays it, and prints
  WASAPI events to stdout (a release build has no console, so redirect stdout to see
  them).
- `../scripts/measure.ps1` runs the SPEC §8.1/8.2 pass from the `--stats` log (idle,
  hidden, mixer wakeups, working set). It refuses to start while any SoundDeck process
  is alive, and the hidden phase needs `minimize_to_tray` enabled.
- UI layout and interaction are checked manually via screenshots (the development
  workflow uses `PrintWindow` so the app does not need foreground focus).
- Manual regression list: add/play/relink/remove members, merge/group/add-as-one, the bin
  drawer, tab switching, hotkey RAM, search, grid/list, drag (merge vs insert vs tab),
  tray/close, loop play/stop/volume, device change, theme reload, Settings tabs/back/Esc.

---

## 11. Where to change what

**Add a setting**

1. Add the field to `storage::Settings`, its default, and `normalize()`.
2. Serialize automatically; update the example in this file and README.
3. Add the control in the relevant Settings page.
4. Apply it where it belongs (engine/config) and call `mark_dirty()`.
5. Add a storage test if the value is clamped/transformed.

**Add a theme token**

1. Add it to `Palette` in `ui/theme.rs`.
2. Add defaults in `ui/theme_defaults.rs`.
3. Add the row to `COLOUR_TOKENS` in `ui/theme_file.rs` (parser, template and the
   coverage test all read that one table).
4. Use `theme::token()` in painting; missing values already fall back.

**Add a bin action**

1. Add a variant to `Action` (a bin id, or a member id for a per-file action).
2. Handle it in `App::handle_actions`.
3. Draw the trigger in `bin_item`, `bin_context_menu` or the bin drawer.
4. Keep side effects out of painting.

**Add a member action**

1. Add an `Action` variant carrying the member id.
2. Handle it through the one setter (`set_member_volume`, `set_member_gain`,
   `toggle_member_ram`) so the live voice and the save share one path.
3. Trigger it in the drawer row, or on a one-file card for muscle memory.

**Change a merge/group rule**

1. `merge_into` / `group_into` in `app.rs` own the append order, duplicate skip and
   hotkey rule; extend them, never copy them.
2. Keep the matching `Undo::Merge` / `Undo::Group` restore in step.

**Add a Settings tab**

1. Add a `SettingsTab` variant, title and icon.
2. Add it to `ALL` and the rail (General stays pinned).
3. Add `settings_page_*` and the match in `settings_content`; a tab with status panels
   routes through `settings_columns` with a main and an info fn.

**Add a Settings row**

Use `settings_row` (via `settings_value`, `settings_toggle`, `settings_status_row` or
`settings_hotkey_row`) — never a hand-rolled `horizontal`. `control_width` reserves the
control column; a detail line goes through `settings_detail`. The geometry lives in the
`SETTINGS_*` consts, so a row that fits one page fits every page.

**Add or change a volume**

Use `ui/volume.rs`; store linear, display via `to_position`/`percent_text`. Do not add
another curve.

**Add a file format**

1. Enable the Symphonia feature in `Cargo.toml`.
2. Add the extension to `model::SUPPORTED_EXTENSIONS`.
3. Check the file dialog filter and decoding hint; add a test file.

**Change audio routing or mixing**

`Engine` owns devices/routes; `Mixer` owns voices/loop/gains; `Ring` is the only
producer→device boundary. Keep blocking work off the mixer thread.

---

## 12. File reference

| File | Role |
| --- | --- |
| `src/main.rs` | Process start, single instance, viewport, `--diag`, eframe |
| `src/app.rs` | All UI/state/actions; board, Settings, modals, helpers |
| `src/model.rs` | Paths, portable/relative resolution, extensions, formatting |
| `src/playback/mod.rs` | Member registry, preload jobs, streaming handoff, events |
| `src/playback/bins.rs` | Bin pick registry: shuffled bag, armed next pick, `BinEvent` |
| `src/playback/policy.rs` | RAM vs stream decision, caps, LRU admission, process valve |
| `src/playback/lock.rs` | Read lock that denies delete/rename while a member is configured |
| `src/hotkeys.rs` | Hotkey parse/register, stop-all binding, message window, tray, focus |
| `src/stats.rs` | `--stats` counters and the periodic log line |
| `src/icon.rs` | PNG decode/resize for window and tray icons |
| `src/audio/reader.rs` | One Symphonia reader: open, decode block, resample, rewind |
| `src/audio/decode.rs` | `--diag`/test decode path: collect the reader into RAM, 20-minute cap |
| `src/audio/resample.rs` | Stateful resampler (chunk-invariant) |
| `src/audio/stream.rs` | Loop and one-shot decoder threads, bounded chunk channel |
| `src/audio/engine.rs` | Mixer, buffer and stream voices, loop, rings, gains, routes |
| `src/audio/wasapi.rs` | Device enumeration, shared-mode render threads |
| `src/storage/mod.rs` | Settings/libraries schemas, version-aware parse, normalize, field classification, load/save |
| `src/storage/io.rs` | Atomic writes, BOM, rolling backup, recovery, tmp sweep |
| `src/storage/migrate.rs` | Legacy `sounddeck.json` import |
| `src/storage/bundle.rs` | One-file config bundle: export, parse, version/stamp validation |
| `src/ui/theme.rs` | Palette registry, radii, fonts, style, helpers |
| `src/ui/theme_file.rs` | JSON theme parser/template, legacy Markdown migration reader |
| `src/ui/theme_defaults.rs` | Embedded palettes |
| `src/ui/theme_color.rs` | Hex parsing and blending |
| `src/ui/anim.rs` | Ease/tween/hover/press, OS animation flag |
| `src/ui/volume.rs` | Log curve, percentage, shared volume bar |
| `build.rs` | Windows icon/version resource |
| `assets/` | Icon and Satoshi font files |
| `../scripts/package.ps1` | Release packaging: tests, release build, zip, checksum |
| `../scripts/measure.ps1` | SPEC §8.1/8.2 measurement pass from the `--stats` log |

---

## 13. Glossary

| Term | Meaning |
| --- | --- |
| **WASAPI** | Windows audio API used for shared-mode output |
| **Bin** | The triggerable card: a name, an optional hotkey, and one or more member files |
| **Member** | One audio file inside a bin, with its own level, trim and preload flag |
| **Bag** | Per-bin shuffled queue; each present member plays once per cycle, no immediate repeat |
| **Shared mode** | The device mixes this app with others; higher latency than exclusive |
| **Endpoint** | A Windows render device (headphones, speakers, virtual cable) |
| **Ring** | Fixed-size sample queue between the mixer and one device thread |
| **Voice** | One playing sound instance inside the mixer |
| **Exclusive playback** | A new sound fades out previous sounds |
| **Loop track** | Separate streamed, repeating background file |
| **RAM preload** | Decoded samples kept in memory for instant trigger |
| **dBFS** | Decibels relative to full scale; 0 is the ceiling |
| **Linear gain** | Raw amplitude multiplier stored in config (`0..1`) |
| **Log position** | Slider position over −60…0 dBFS used for display |
| **Portable path** | Path relative to the executable folder |
| **BOM** | Optional UTF-8 byte-order mark; tolerated on read only |
| **Gapless** | Decoding metadata that removes MP3/AAC encoder padding |
| **Registry / generational load** | Per-sound state that ignores stale decode results |

---

Keep this file current when a schema, audio rule, hotkey rule, or Settings tab changes.
The README stays user-facing; this document is for people changing the code.
