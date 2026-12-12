# AGENTS.md — SoundDeck

| Doc | Role |
| --- | --- |
| `SPEC.md` | Behaviour contract (MUST/SHOULD). Settled decisions live here — never re-litigate. |
| `sounddeck/ARCHITECTURE.md` | Implementation map — update on thread/storage/frame-loop changes. |
| `plan.md` | Current work list (local, gitignored). No scope beyond it without asking. |
| `QA-CHECKLIST.md` | Manual QA worksheet: ordered pass, expected behaviour per item, known-nuances table. Full passes run every few versions (the user calls when) — not every release; record failures inline — findings become the next `plan.md`. |

## 0. Maintaining this file

Update it in the SAME change as the code it describes — a stale AGENTS.md misleads every
future session. Threads/data flow → §2; boundaries → §3; conventions → §4;
where-to-change-what → §5; a rule §6 should have caught → §6; behaviour → SPEC first.
Delete text that stopped being true instead of appending corrections; log entries stay
one line.

Log: `2026-10-28 — created (codebase review); 0.4.0 iteration syncs` · `2026-10-29 — QA
workflow (checklist + test material)` · `2026-10-29 — 0.5.0 round (shell worker, blocked
chords, trim dialog, theme id/name)` · `2026-10-29 — themes are JSON (<id>.json, a 0.5.0 .md
auto-migrated to .md.migrated)` · `2026-10-29 — review deltas G1–G4 (one hover surface,
unselectable chrome text, Ctrl+Tab focus block, theme labels without the id)` · `2026-10-29 —
G5 (gain menu row is the label only) + doc stragglers (UI-9 and Ctrl+Tab trap in
ARCHITECTURE)` · `2026-10-29 — Settings reorganization (4 tabs, two-column wide layout,
one row geometry, reset-all only, stop-all key set in Settings)` · `2026-11-17 — 0.6.0:
RAM budget, decode-and-weigh, multi-select, A7 empty-library delete; deps to eframe 0.37 /
symphonia 0.6 / windows 0.62 / rfd 0.18 (MSRV 1.92); opaque controls` · `2026-11-18 —
audit round (AUDIT-2026-11-18.md): one modal_open predicate (activity log now stands
global_shortcuts down; marquee/resize gated), atomic write never opens the live file
(.staged retry, parse-before-rotate), Refused no longer flips the stored ram preference,
startup keeps unresolved device endpoints (substitute at runtime only), migration only
while neither new file exists, process ceiling measured before the decode, wheel = one
step per notch (proportional tail), numpad keys bindable + capture disambiguation, theme
ids case-insensitive (same_id), last_used stamped on admission, failed/missing decode is
a verdict (no per-tab-switch retries), set_retain(false) invalidates an in-flight decode,
loader bail-outs clear loading (abandon_job), decode buffers shrink_to_fit, aiff enabled
/ opus+wma dropped, crash.log %TEMP% fallback, device_note deleted` · `2026-12-04 —
contradiction pass: one output endpoint per device (FR-5.5.2 now refuses, keeps the old
slot), 20 min = preload only, Esc ladder has five rungs, Space plays the focused sound,
RAM switch edits the default and is never disabled, verdicts survive a tab round trip
(sync_retain), stream buffer is 65 KB, hotkey conflicts follow tab order (never "newest
wins"), second launch posts through the hotkey service, legacy read errors are reported,
block drops on themselves are no-ops, save deadline capped` · `2026-12-12 — 0.7.0 bins:
schema v3 + version-aware parse, `playback/bins` pick/arm registry, bin board + drawer,
merge/group/drag, undo enum, lookahead preload` · `2026-12-12 — UI bug-fix pass: topmost-only Esc
and popup backdrop guard, container card menu, truncation everywhere, scrollbar gutter,
hairline snapping, drop-outside cancel, hotkey foreground guard` · `2026-12-12 — bin
drawer: the `N sounds` control (and chip / Edit bin…) opens an inline drawer under the
card, sharing one `member_row`; the modal editor is gone and `Esc` closes the drawer` ·
`2026-12-12 — UI polish: drawer/title/member/status labels left-aligned, wider card and
drawer rhythm, capped device combo, `hotkeys_while_focused` setting` · `2026-12-12 —
0.7.1 audit round (AUDIT-2026-12-12.md): play-only decode flag so an in-flight press
cannot leave an unowned resident buffer, ResetRequired rebuilds the decoder in place,
hover/press tween ids salted, second launch posts to the hidden window, unconfigured Cable
is never substituted, modal/drop/drag state gated, corrupt snapshot preserved, bounded
stats log and WASAPI event-handle guard` ·
`Details live in git history.`

## 1. Repository layout

```
SoundDeck/
├── SPEC.md, plan.md, AGENTS.md, README.md,     ← docs (root)
├── context.md                                  ← session handoff (gitignored, rewritten per round)
├── plan-0.2.0.md … plan-0.5.0.md               ← plan archives (gitignored)
├── QA-CHECKLIST.md                             ← manual QA worksheet
├── scripts/package.ps1                         ← release packaging
├── scripts/measure.ps1                         ← NFR-8.1/8.2 measurement pass
├── scripts/make-test-material.ps1              ← QA audio/theme/fixture generator
├── .git/info/exclude                           ← also holds graphify-out/
├── graphify-out/                               ← knowledge graph (gitignored, `graphify update .`)
└── sounddeck/
    ├── Cargo.toml, build.rs   assets/   ARCHITECTURE.md   ← deps, icon/fonts, dev guide
    ├── README.md                                 ← the manual that ships in the zip
    └── src/
        ├── main.rs       boot: single instance, window, --diag/--stats
        ├── app.rs        all UI state + actions (~11k lines)
        ├── model.rs      paths, extensions, formatting
        ├── hotkeys.rs    keyboard hook, hidden window, tray
        ├── stats.rs      --stats counters
        ├── icon.rs       PNG → window/tray icon
        ├── audio/        engine (mixer), wasapi (devices), reader, decode, resample, stream
        ├── playback/     mod (registry), bins (pick/arm), policy (RAM-vs-disk), lock (file lock)
        ├── storage/      mod (schemas), io (atomic writes), migrate (legacy import),
        │                 bundle (one-file export/import)
        └── ui/           theme*.rs, volume.rs, anim.rs (paint-side only)
```

## 2. How the app works

SoundDeck is a portable Windows soundboard: no installer, everything beside the `.exe`.
It plays each triggered sound to **two audio outputs simultaneously** ("Monitor" =
local speakers/headphones, "Cable" = a virtual cable feeding stream/voice chat) and
triggers via **global hotkeys that work while the app is minimized**.

### 2.1 Big picture

```
GLOBAL KEYBOARD (hook thread) ──┐
CLICK in UI (app.rs) ─► Action ─┤
                                ▼
                     Bins::play(bin id) ─► Playback::play(member id)
                      │                     │
            samples in RAM?              no │
                 yes ▼                     ▼
          Engine::play (instant)   policy: preload? ─yes→ loader thread → RAM → play
                                          │
                                        no ▼
                                  stream thread decodes-as-it-plays
                      ▼
          Mixer thread: mix voices + loop, gains, clamp   (5 ms chunks)
                 ┌──────┴──────┐
          Ring[Monitor]  Ring[Cable]      ← 0.15 s queue each
                 ▼             ▼
          WASAPI thread   WASAPI thread   ← resample to device format
                 ▼             ▼
           headphones      virtual cable
```

Everything internal is **48 kHz stereo interleaved `f32`** — the canonical format.
Files convert once at decode; devices convert once at output. SFX go to *both* outputs
(a buffer copy in the mixer); the loop track routes per-output independently.

### 2.2 Threads

| Thread | Started by | Lives | Does |
| --- | --- | --- | --- |
| UI (eframe) | OS | always | draws frames, owns all `App` state |
| `sounddeck-mixer` | `Engine::new` | always | renders 5 ms chunks into the two rings |
| `sounddeck-loader` | `Playback::new` | always | decodes sounds into the RAM cache |
| `sounddeck-probe` | `Playback::spawn_probe` | one shot per unknown-duration sound | reads a streamed file's length off the trigger path |
| `sounddeck-loop` | `LoopStream::spawn` | while loop plays | decodes loop file into chunks |
| `sounddeck-stream` | `stream::spawn_once` | per streamed sound | decodes one-shot into chunks |
| `sounddeck-render-0/1` | `wasapi::spawn_render` | per active device | ring → device buffer |
| `sounddeck-hotkeys` | `HotkeyService::start` | always | hidden window, keyboard hook, tray |
| `sounddeck-devices` | `wasapi::list_devices` | one call | COM device enumeration |
| `sounddeck-shell` | `App::spawn_shell_call` | one per Explorer call | resolves a shell item and opens/selects it, so a dead share cannot stall a frame |

### 2.3 Boot (`main.rs`)

1. Panic hook writes `crash.log` beside the exe before abort (`panic = "abort"`).
2. `timeBeginPeriod(1)` (steady 1 ms timers for the mixer); process priority lowered —
   mixer/render threads raise themselves to above-normal.
3. `--stats` → counter thread to `%TEMP%\sounddeck-stats.log`; `--diag <file>` → audio
   smoke test and exit; `--settings` → open a first launch on Settings.
4. **Single instance**: named mutex derived from the exe path; a second launch posts a
   show request to the running instance's hidden window and exits. One instance per exe
   path (two copies fight over hotkeys).
5. `storage::load(app_dir())` (see §2.4) → undecorated 960×540 window (min 860×500,
   size deliberately not persisted) → `App::new` → `eframe::run_native`.

`App::new`: unpack config → install theme (converts a 0.5.0 `.md` theme once, seeds
`config/themes/*.json` from embedded palettes only while the folder holds no theme file) →
parse stop-all hotkey → build
`bins`/`libraries` + per-bin `search_key` → create `Engine` + `Playback`, register every
member → create `Arc<Bins>` → enumerate devices (Monitor = default output; Cable = first
"cable"/"virtual"-named device) → start hotkey/tray service (it takes `Arc<Bins>`) →
record JSON fingerprints (so the first save rewrites nothing).

### 2.4 Storage (`storage/`)

Two versioned JSON files in `config/`: `settings.json` (theme, layout, device ids +
names, volumes, master gain dB, link flag, loop settings, toggles, stop-all hotkey,
`cycle_tabs_ctrl_tab`) and
`libraries.json` (libraries = tabs; each holds `bins`, and a bin nests its `sounds`
members with id, path, volume, `gain_db`, `ram`; the bin owns id, name and hotkey).
`ram: null` inherits the global preload switch. Paths inside the app folder are
stored **relative** (portable); outside, absolute. Audio files are referenced, never
copied (SPEC FR-5.3.14: the app never creates/renames/deletes audio files). A silenced
slot stores the label `None (silent)` as its device **name** with a `null` id, so a
restart cannot re-resolve it to a device.

- **Version-aware parse**: `libraries.json` is read as `serde_json::Value` first, then
  `version` (and shape when the stamp is absent) decides v3 or v2→v3. This is mandatory:
  every struct is container-`#[serde(default)]` and unknown fields are ignored, so a v2
  file would otherwise parse as an empty v3 board. The same parser runs against the main
  file, `.tmp` and `.bak`, and a bundle's `libraries` member goes through it too.
  `io::load_with` is the seam; `io::load_json` is the settings-only wrapper.

- **Atomic write** (`io.rs`): write `.tmp` → rotate current → `.bak` (only when the
  current main still parses) → rename `.tmp` in; rename failure retries via a
  `.staged` sidecar copy — the live file is never opened for writing.
- **Recovery order**: main → `.tmp` (promote) → `.bak` (copy back) → defaults. A
  corrupt main file is preserved as `.corrupt` (FR-5.11.3).
- **Normalize** on every load: clamp volumes 0..1, master gain 0..12 dB and every
  per-member trim through `engine::clamp_gain_db`, unique non-zero ids in two spaces
  (bins and members), non-empty bin names, blank paths and empty bins dropped, and
  board-wide duplicate paths removed on **normalised path strings** (trimmed, forward
  slashes, lower case — never a filesystem call, so a load cannot canonicalise over a
  network share), bump `version`.
- **Migration** (`migrate.rs`): legacy `sounddeck.json` imported once, and only while
  *neither* new file exists (an existing board is never rotated away); libraries
  written first, settings last; legacy renamed `sounddeck.v1.json.bak` (`.bak.2`,
  `.3`, … if taken — backups and `.corrupt` snapshots never clobber an earlier one).
  A v2 (0.6.0) `libraries.json` upgrades on load: each sound becomes a one-file bin
  with the same id, name and hotkey, and its file keeps id, path, volume, trim and RAM.
  A legacy file that exists but cannot be read is reported and left in place (a later
  launch can still import it); a file that parses but is invalid is preserved as
  `.corrupt` and the app starts fresh.
- **Save lifecycle**: every mutation calls `mark_dirty()`; `tick` debounces saves
  (700 ms); `persist()` diffs **JSON fingerprints** and writes only changed files;
  quit forces a final write. `serialize_settings`/`serialize_libraries` are the only
  serializer: the fingerprint string and the file are the same bytes (`save_*` just
  writes what `serialize_*` produced).
- **Export/import** (`bundle.rs`): one JSON bundle `{app, bundle, settings, libraries}`
  built from those same structs; `bundle` is 2, imports accept 1..=2, a v1 bundle's v2
  libraries payload upgrades through the config parser, and a newer bundle is refused.
  Import validates the stamps, `normalize()`s, and `App::apply_import` swaps the board
  only after the user confirms. Settings export is the only writer of a user-chosen
  file (`io::write_text_atomic`, no rolling `.bak`).
- **Reset** (`Settings::reset_all`): every settings field back to its default, from
  General → Reset behind the confirmation. There is no per-page reset; a
  `SETTINGS_PAGE_FIELDS`/`BOARD_OWNED` coverage test names any field that is neither
  shown on a Settings page nor board-owned. Never touches libraries.

### 2.5 Playback registry & RAM policy (`playback/`)

**Bins** (`playback/bins.rs`): the triggerable unit. `Bins` owns one `BinState` per bin
(members with `present`/`armable`, `arm_allowed`, a shuffled `bag`, `last_played`,
`armed`) and calls `Playback`. It is an `Arc` held by `App` **and** `HotkeyService`;
the hook thread calls `bins.play(bin_id)`, so a press never waits for a frame. Lock
order is `Bins` → drop → `Playback` → drop → engine: registry methods return an
`ArmPlan` and the retains happen after the guard drops. `set_bin`/`retain_bins`/
`clear`/`mark_missing` are the write API; `BinEvent::{Played, Empty}` is drained by
`App` for the flash, `playing_member` and the empty-bin log. Pick rule: pop the bag,
reshuffle when empty with the last play kept out of the first slot; only the bag front
is armed, and a one-file bin stays resident. Arming uses `sync_retain`; only a user's
per-member toggle uses `set_retain`.

`Playable` per member: path, volume, `gain_db` trim, `samples: Option<Arc<Vec<f32>>>`
(resident), `loading`/`pending_play`, `error`/`missing`, `FileLock`, `refused`,
`duration`, `probe_pending`, `generation`, `retain`, `last_used` (LRU). `duration`
starts `None` for a streamed sound, so the card draws no progress line until a
`sounddeck-probe` worker has read it (FR-5.4.7).

A voice always carries **one linear gain**: `engine::effective_gain(volume, gain_db)` is
the only place the stored volume and the dB trim are multiplied (FR-5.3.17), and
`engine::clamp_gain_db` is the only range clamp (`-12..=+12`) — storage, the gain dialog
and the live paths all call it. Trigger, deferred play, and both live changes
(`set_volume`, `set_gain`) read it from the same snapshot; the engine itself only knows
linear gain.

**`play(id)` trigger algorithm** (UI *or* hotkey thread; `id` is a member id, and a bin
press reaches it through `Bins::play`):
1. Samples resident? → `engine.play` instantly.
2. File gone? → `Failed{missing}` event (the UI logs it; relinking is context-menu → Locate).
3. Already decoding? → `pending_play = true`.
4. `retain` on? → queue decode job to the single loader thread; play when it lands.
5. Else **stream from disk** via `stream::spawn_once` (bounded 8×1024-frame channel,
   ~65 KB in flight regardless of file length; blocking `send` gives back-pressure).

**Loader thread** (serialized jobs): snapshot (abort if `generation` changed) →
`policy::route()` → Stream (mark `refused` with reason) or Preload (decode unlocked →
`evict_to_fit` LRU, never evicting a playing sound → admit or refuse via `Refusal`).
**Skip-and-continue**: a refusal the cache cannot pay for (`Refusal::evictable()` is
false — per-sound bytes, the process ceiling, a bad decode) evicts **nothing**, that
sound streams, and the batch carries on; the line is reported once per verdict.
`set_retain` is the user action (turning retention on clears an old verdict);
`sync_retain` is the passive re-assert the tab-switch sync uses — it keeps `refused` and
`error`, so A→B→A cannot re-decode an unfittable file or re-log the same line, and it
clears `pending_play` when a decode is dropped so a stale trigger cannot fire later.
**Play-only decode**: a bin press that arrives while a member's arm decode is in flight
marks it `release_after_load` (one lock, so it cannot race the landing). On landing the
deferred trigger plays through the bounded stream channel and the decoded buffer is
dropped: `evict_to_fit` is skipped, `samples` stays empty and `retain` goes false —
the arm has already rolled to the next member, so retaining it would leave an unowned
`Arc<Vec<f32>>` no `disarm` path can reach, and playing from the buffer would decode a
whole file for one-shot playback (FR-5.3.12/NFR-8.2.8). The flag is cleared on every
generation bump / invalidate / replace. `usage_of` takes `skip: Option<u64>`, so
`u64::MAX` is a legal id rather than a sentinel.
Events `Loaded/Failed/Refused/Warning` are polled by the UI; `Refused`
carries `{ id, reason }` and the UI supplies the name.

**Policy caps** (`policy.rs`): one sound may use the whole RAM budget but never more than
128 MiB; ≤ 16 sounds resident; the budget is `ram_budget_mb` (default 32 MiB, 16–512),
and the process commit ceiling scales with it (`max(125 MiB, budget + 96 MiB)`, evaluated
against the measured commit **minus a 4 MiB headroom**, fail **closed** if the query
fails). `policy::Caps` holds every cap, derived once by
`Caps::from_budget_mb`; the loader, the eviction plan and the UI readout read that one
value. Admission decisions and
their explanations come from one `policy::Refusal` type — extend it, never re-derive
the rules. `policy::route` is only a cheap pre-filter (switched off, or a container
estimate clearly over the per-sound bound at 5 % tolerance); everything else is decoded
with `decode_file_bounded` and admitted on its exact bytes by `admit`/`evict_to_fit`. `Refusal::message(name)` owns every user-visible sentence (the size caps all
read `"<name>" is too big; Streaming from disk`), and `evictable()` owns what may be paid
for out of the cache. Only sounds with a
hotkey **and** in the active library are RAM-eligible (FR-5.3.5); `sync_active_library`
re-derives this on every tab switch.

**File lock** (`lock.rs`): each configured file is held open read-only with delete
sharing denied — Windows refuses rename/delete while it is on the board (FR-5.3.15).

### 2.6 Audio pipeline (`audio/`)

- **Decode** (`reader.rs`): Symphonia probes the container (extension hint), decodes
  packets; up to 64 consecutive bad packets tolerated; mid-file rate/channel changes
  rebuild the resampler. `decode.rs::decode_file` is the `--diag`/test path only; the
  preload loader uses `decode_file_bounded` (byte cap, no duration cap), and the 20-minute
  rule lives in `decode_file`. A file longer than 20 minutes is therefore streamable but
  can never be resident.
- **Resample** (`resample.rs`): `StereoResampler` linear interpolation; mono duplicated
  to L=R; absolute input-frame counting makes output **chunk-invariant** (tested).
  Any file → 48 kHz stereo here; 48 kHz → device rate happens in the WASAPI thread.
- **Streaming** (`stream.rs`): decoder thread → bounded channel of 1024-frame chunks
  (8 chunks ≈ 170 ms look-ahead; raised to 16 only on measured underruns, FR-5.3.13).
  `LoopStream` seeks back to 0 at EOF forever; state `Idle/Playing/Error`.
- **Mixer** (`engine.rs`): one thread renders 5 ms chunks (240 frames), paced to wall
  clock (max 4-chunk catch-up), parked when idle (FR-5.4.5). Per chunk: mix voices
  (2.5 ms fade-in / 5 ms fade-out, FR-5.4.2) into Monitor → **copy Monitor → Cable**
  (this is how "same sound on both devices" works) → add loop track per routing flags
  (consumed even when both off, so position is kept) → master gain + clamp ±1.0 →
  push into each `Ring` with per-output volume, and only into a ring that reports a
  consumer (`has_consumers()`), so a closed slot is never fed.
- **Exclusive playback** (FR-5.4.1, **settled decision**): `Engine::play` fades out
  every current voice before pushing the new one. Voices overlap only for the 5 ms
  fade-out. The loop track lives outside the voice list and is untouched by
  play/stop-all.
- **Ring**: 0.15 s (14,400 samples) per output, mixer→device thread; drop-oldest on
  overflow; records consumer-side peaks for the meter. The ring never pads — underrun
  silence is the device thread's job.
- **WASAPI** (`wasapi.rs`): shared mode, event-driven per-device render threads; pulls
  ring → resample → channel map → hardware buffer. The UI refuses a device the other slot
  already uses (FR-5.5.2); if a hand-edited config still holds two equal ids, `set_routes`
  keeps Monitor and closes Cable with a warning. Device failures are reported, the slot is
  restartable without an app restart (FR-5.5.7). `App::apply_routes` only ever passes a
  device from the live enumeration: `route_slot` resolves the stored endpoint and, when
  it is gone, substitutes the Windows default (Cable: a `cable`/`virtual` name first,
  never the Monitor's) and reports it in the log (FR-5.5.8).
  The stored id/name survive; `refresh_devices`/`retune_slot` refresh a stale name and
  save only when something changed. **`None (silent)` is a route of `None`**: that slot's
  render thread is shut down and the ring cleared, so it is silent immediately and after a
  relaunch, and `route_slot` returns no device for it instead of substituting one
  (FR-5.5.9).

### 2.7 Hotkeys & tray (`hotkeys.rs`)

A background thread owns a hidden window + a **low-level keyboard hook**
(`WH_KEYBOARD_LL`) — not `RegisterHotKey` — which is why hotkeys work while minimized.

**Hook algorithm** (`keyboard_proc`): on key-down, if the key is not already tracked as
held, track it, derive modifiers from the tracked held-key set (each event prunes keys
the OS reports as up, so a missed key-up cannot wedge a hotkey), match stop-all chord or
first binding → `PostMessageW` PLAY/STOP to the hidden window (the actual
`Playback::play` runs there, keeping the hook fast). Key-up untracks the key
(auto-repeat guard: at most one trigger per physical press, FR-5.7.3).
**Always `CallNextHookEx`** — pass-through is **settled behaviour** (FR-5.7.2): the
focused app receives every triggering keystroke. Never "fix" this.

Hotkeys are strings (`"Ctrl+Shift+S"`, `"F8"`) parsed via `Hotkey::parse` against the
single `KEYS` const table — parsing, display and egui mapping all read it (never add a
second mapping). Win chords are bindable: egui has no Win modifier flag, so the capture
path folds the physical Win key into the chord (`chord_from_egui`) and, when the shell
swallowed the chord and egui saw no event, derives it from the physical keyboard
(`held_chord`, same `KEYS`/`Mods::from_keys` tables the hook matches with); pass-through
means Windows also acts on the chord (README warns). Duplicate chords are **refused** at
capture; conflicts introduced elsewhere are unbound deterministically — the stop-all
chord outranks every bin and the first bin in tab order outranks later ones (never
"newest wins": recency plays no part; `chord_owner` / `duplicate_sounds` in `hotkeys.rs`
own the rules, FR-5.7.5). `BLOCKED_CHORDS`
+ `blocked_reason` own the never-bindable set, and `parse_bindable` is the config-facing
parser — so a hand-edited blocked chord is unbound at load (bin or stop-all) with a
warning, the bin kept (FR-5.7.11). The blocklist is the exact set SPEC lists: `Esc`,
`Ctrl+Tab` and `Ctrl+Shift+Tab` are deliberately not in it, and a duplicate that arrives
only in the config is reported. Only the active library's bins are bound; switching tabs
rebinds. Injected keystrokes (`SendInput`, macros, Stream Deck) are honoured like real
ones — SPEC FR-5.7.12 says so. A chord pressed while one of SoundDeck's own windows is
foreground is ignored (`own_window_is_foreground`) unless Settings → Playback → Hotkeys →
**Trigger while focused** is on (`hotkeys_while_focused`, default off), so typing in
search or rename cannot trigger a bin; pass-through still delivers the key to the field.
The hook is best-effort
against elevated windows/AV (FR-5.7.8 — documented, not hidden). Tray: double-click show/hide,
right-click menu (Show/Hide, Stop all, Quit), tooltip updated every 3 s. The second
launch's `SHOW_MSG` runs the same show path as a tray double-click, so it clears the
hidden state and re-adds the taskbar tab.

### 2.8 UI (`app.rs` + `ui/`)

**egui is immediate mode**: every frame rebuilds the whole UI from `App` state and
throws it away. Cross-frame state (drag, modals, search) lives in `App` fields. Painting
functions **collect `Action` values** (play/remove/rename/move/drag…) which
`handle_actions` applies after painting — mutations are centralized and the borrow
checker stays happy. Singleton chrome (sidebar, settings) mutates directly by design.

**Frame lifecycle** (eframe 0.37 splits it): `App::logic(ctx, frame)` runs the non-paint
work and runs even while hidden; `App::ui(ui, frame)` is the paint pass on the root `Ui`.
`logic`: detect Settings transition → debounce search (`search` → `filter_needle`, 120 ms)
→ `poll_events` (playback/engine/hotkey channels plus the `explorer_tx` shell-log channel)
→ close/minimize handling → (`hidden` → `hidden_tick` and stop) → `global_shortcuts`
(typing-guarded: `ctx.text_edit_focused()`, and egui reads Tab for focus navigation *before*
the UI pass, so Ctrl+Tab parks the focus on `TAB_FOCUS_BLOCK` to cancel that grant —
cleared at the end of `ui`; without it the chord dies until the window is clicked) →
edge-resize hit-testing → `tick` (loop state, save debounce, meters, frame pacing).
`ui`: `egui::Panel::top/bottom/left/right` (title bar, status bar, settings rail or board
sidebar) → `egui::CentralPanel` (board | settings) → chrome, drop overlay, drag ghost,
modals. When hidden (tray): `hidden_tick` only, zero painting — the window is
*minimized*, never `Visible(false)` (the latter freezes event draining and burns a core;
known trap).

Frame pacing: 33 ms moving, 100 ms settings+audio, 1 s idle (the idle-CPU guarantee,
NFR-8.1.x). While `dirty`, the interval is also capped at the remaining
`SAVE_DEBOUNCE` (700 ms), so the idle cadence can never stretch FR-5.1.4 to a second.

**Board**: sidebar (scrollable: Load sounds + layout switch → Monitor/Cable device +
volume sliders + link → optional master gain 0..+12 dB right-click-reset → **Stop all**
button (no key; the key is set in Settings) → loop card; pinned footer: credit → peak
meter → Settings button), toolbar (search, RAM
pill), grid/list of the active library. Cards and rows are **bins**: name, hotkey pill,
RAM/ARMING/DISK chip, missing count, and either the log-curve volume bar (one-file bin)
or `N sounds` (multi-file bin); a multi-file card shows `now: <file>` while a pick sounds
and ~2 s after, and the progress line appears once the duration is known. The `N sounds`
control, the chip and **Edit bin…** open an **inline drawer** under the row (one drawer at
a time; `Esc` closes it): one row per member with name click auditions, volume, gain,
preload, armed marker, Locate and remove. The drawer is not a modal — the card stays
playable and board shortcuts stay live. A one-file card keeps its direct
context-menu shortcuts (Set gain, Locate, Show in Explorer). The toolbar and the grid both size from `board_content_width(ui)` (available
width minus the floating scroll-bar gutter), so the RAM pill and the last column share a
right edge at any window width. Selection lives in `Selection { ids, anchor }`: a plain
click plays and collapses to one bin, Ctrl+click toggles, Shift+click takes the visible
range, and a drag on empty board space is a marquee. Delete removes the batch as one
undoable `Undo::DeleteBins` (ascending-index restore); the context menu on a
multi-selection offers **Move N bins to** / **Group N bins…** / **Remove N bins**, and a
selected card drags the whole block. The menu is attached with
`container_context_menu`, so a secondary click over the pill, chip, close X or volume bar
opens it too. Drag: a card body merges, `Alt` inserts before/after
by the pointer half, a gap or empty area inserts at the nearest boundary, a tab moves the
bins, and files dropped on a card append to it; a release outside the board view cancels.
`Ctrl+G` groups, `Ctrl+Shift+O` adds files as one bin.
Deleting a library opens a dialog (`deleting`): move its bins to a chosen library, or
remove them from the board (files untouched); cancel leaves everything alone. An empty
library has nothing to move or remove, so it is deleted straight away with no dialog
(`confirm_delete_library(id, LibraryDeleteOutcome::Remove)`), and the log stops at
`Deleted "<name>"`.

Per-frame board data (visible indices, ids, playing/progress map, collected `Action`s)
is rebuilt each frame into `App::board_scratch` (clear + refill) so the *content* is
always fresh while the allocations are not. Stable per-sound strings are cached on
`Sound` — `search_key`, `hotkey_label`, `path_label` — and rebuilt together by
`refresh_labels()` (or `refresh_hotkey_label()` when only the binding changed); call it
after any name/path/hotkey change, never re-derive them while painting.

**Modals** (transparent backdrop, `modal_header` + red-hover close): hotkey capture
(reads raw keyboard events, Esc cancels), rename, set gain (slider + numeric field,
`-12..=+12` in 0.5 dB steps, applied on OK only), delete library, import confirmation,
reset-all confirmation, activity log (last 200 entries, a repeated message refreshes the
newest instead of stacking). They all anchor on `App::content_rect` — the rect the body
was painted into — so one opened from Settings is centred on the settings content, not
offset toward the sidebar. Closing goes through `ModalResponse::should_close()`, so only
the topmost modal reacts to `Esc`, and a modal's own open popup (a `ComboBox` dropdown)
swallows the first click/`Esc` instead of dismissing the dialog. While any of them is open,
`global_shortcuts` stands down (OS hotkeys still fire: pass-through).
Outside modals, a focused text field suppresses every board shortcut (quit and Settings
stay live). Tab drop targets live beside them: a card dragged over a library tab tints
that tab, and the drop is a move with the context menu's semantics, without switching the
active library.

**Settings** (immediate save, no Apply): four tabs — Playback (Looping: enable + file +
Monitor/Cable routing; Memory: the RAM switch (stored default + bulk apply to the active
library, partly-on when the chips disagree, never disabled) + Show RAM state + RAM budget;
Hotkeys: stop-all switch + key row, Trigger while focused — `hotkeys_while_focused`,
default off), Appearance (Theme + Reload, Animation), Window
(System tray, Sidebar gain, `Ctrl+Tab` cycling — `cycle_tabs_ctrl_tab`, default off),
General (Configuration: folder/export/import; Reset: **Reset all settings**, confirmed;
About; Support). On a wide window **Playback and General** are a main column plus a
read-only info/status column; Appearance and Window are single-column, and below the
breakpoint the info panels stack under the main column. Every row is
`settings_row`: one label origin, one control right edge, one 28 px height, detail lines
at the label origin — geometry lives in the `SETTINGS_*` consts. Explanations are row
tooltips, not paragraphs.

**Themes** (`ui/theme*`): JSON `config/themes/<id>.json` — `name`, optional `light`, one
key per colour from the single `COLOUR_TOKENS` table (hex, `#` optional). The **file stem
is the id** (what `settings.json` stores); `name` is the display **name** (empty → the id),
and the dropdown labels an entry by its display name only — no `(id)` suffix.
Invalid/missing token falls back to Graphite, a corrupt file is skipped with a warning; 5
embedded palettes seed the folder only while it holds no theme file in either format. A
0.5.0 `<id>.md` is converted once to `<id>.json` and renamed `<id>.md.migrated`
(`parse_markdown` is that format's only reader; JSON wins when both exist). `reload_from(dir)`
is the test seam; reload re-resolves the active id (an edited colour repaints without
reselecting) and a vanished id falls back to the built-in Graphite palette (not a
`Graphite.json` in the folder) with a warning naming the id and the available ones, then
the stored id is corrected to `graphite`. Runtime state is `RwLock<Current { id, palette }>`
read through a generation-tagged thread-local snapshot (not a bare `RwLock<Palette>`).
Radii constants `SM/MD/LG/XL`. Fonts: bundled Satoshi via
`theme::ui_font`/`medium` (the sidebar credit uses `medium` at 12.5 px);
`theme::truncate` for ellipsis. `apply_style` also turns off
`interaction.selectable_labels`: chrome text the user did not type is never selectable,
while `TextEdit` (search, rename, gain) keeps its own selection (SPEC UI-9).

**Volume** (`ui/volume.rs`): stored linear 0..1, slider position logarithmic over
−60…0 dBFS (one curve everywhere, UI-4 — never add a second). The bar has no icon and
consumes the wheel whenever the pointer is over it and it is not dragging, so the page
does not scroll while a value is wheeled. During a drag the bar is already tracking the
pointer, and the wheel falls through to the page — the one exception to UI-4.
The `egui::Slider` rows (output volumes, master gain,
per-sound trim, RAM budget) go through `theme::accent_slider`, which paints the fill in the
solid accent and the rail in the field colour (opaque; see §4). **Animation**
(`ui/anim.rs`): 60-90 ms tweens, gated on the user setting AND the OS animation flag (the
layout-pill smear is the one longer tween at 160 ms); `anim::hover_fill` is the one
card-hover surface - the loop and stop-all cards both paint through it (SPEC UI-8).

---

## 3. Module boundaries

Dependencies point downward (arrows = "may use"):

```
app.rs ──► playback/ ──► audio/          app.rs ──► ui/ (paint only)
   │            └──► storage/ (schemas)      app.rs ──► storage/, hotkeys(), model
   └──► audio/ (Engine handle)            hotkeys.rs ──► playback (stop only), playback::bins (play)
audio/* ─► nothing above it              ui/* ─► egui + theme only, never app state
```

- **Downward only.** `audio/*` never references ui/storage/app; `ui/*` never touches
  engine/playback/storage state; `app.rs` is the wiring layer — behaviour goes to the
  domain module, widgets to `ui/`. One deliberate exception: `storage` calls
  `audio::engine::clamp_gain_db` (and reads `SOUND_GAIN_MIN_DB`/`MAX_DB`), because the
  clamp and the conversion must come from one definition (FR-5.3.17).
- **One decision, one place**: RAM-vs-disk = `policy.rs` (`route`/`Refusal::message`/
  `evictable`); missing-file = `Playback::info`; the pick and the arm =
  `playback/bins.rs` (`Registry::pick`/`sync_arm`); duplicate paths =
  `storage::normalised_path`; merge/group = `app::merge_into`/`group_into`;
  volume curve = `ui/volume.rs`; per-member level = `engine::effective_gain` (volume ×
  dB trim) with `engine::clamp_gain_db` as the only range clamp; never-bindable chords =
  `hotkeys::BLOCKED_CHORDS`; theme id = the file stem, theme name = the `name` field.
  Cross-thread talk = channels drained on the UI thread.
- Modules keep truthful `//!` headers. Parallel work only on disjoint modules;
  `app.rs`/`hotkeys.rs` always serially.

## 4. Conventions

- **Errors**: anyhow at boundaries, `Option` internally, `?` over nested match. No
  `unwrap`/`expect`/`panic` outside tests. Workers report failures via event channels.
  No silent `let _ =` on user-visible work. Poison: one graceful helper idiom, not
  per-call-site inventions.
- **Concurrency**: lock order UI → `Playback.state` → `Engine.mixer`; never call the
  engine under the state lock; no disk I/O on the mixer thread; `generation` invalidates
  stale worker results. Decodes, Explorer calls and shell work go to workers. The known
  synchronous gaps (device enumeration, OS file dialogs, a loop stop's join, the
  stream-open probe) are listed in SPEC NFR-8.3.1 — do not add another one silently.
- **Naming/ids**: `Slot::index()` iteration (no bare `0..2`); egui ids
  `ui.id().with((tag, id))` (no `enum as i32`); function names state side effects.
- **UI**: cards/rows collect `Action`s (painting doesn't mutate; singleton chrome
  excepted). Reuse `sound_item`, `modal_shell`, `settings_row` (+ its thin variants),
  `settings_columns`, `hotkey_pill`, `volume::bar`, `theme::truncate`, `press_overlay`.
  Board widths come from
  `board_content_width(ui)` — never a bare `available_width()` — so the toolbar and the
  grid stay aligned. Colors = theme tokens only. Radii
  SM/MD/LG/XL. Volumes/percentages only via `ui/volume.rs`. Fetch `theme::palette()`
  once per paint; theme locks go through `theme::read_lock`/`write_lock`.
  **Controls paint opaque colours**: buttons, sliders, toggles, pills, chips and tabs
  blend their tints with `theme::mix(base, colour, t)` instead of `theme::alpha`.
  `theme::alpha` is only for card/overlay layers (card hover and selection tints, the
  drag ghost, the drop overlay, the modal backdrop). Every `egui::Slider` goes through
  `theme::accent_slider` (solid accent fill, field rail) — a bare slider inherits the
  translucent `selection.bg_fill` and reads teal, and its rail vanishes on a card.
- **Storage**: settings field = struct + `Default` + `normalize()` clamp +
  `#[serde(default)]` + control + consumer. Writes only via `io::write_json_atomic`
  (`write_text_atomic` for a user-chosen export file: same commit, no `.bak`).
  Keep save fingerprints accurate.
- **Audio**: 48 kHz stereo f32 in, device format out; fades on every voice start/stop;
  buffers pass `is_valid_buffer`; stream chunks are whole frames (truncated tail
  dropped); `Ring` drops stray samples; integer scaling symmetric (`scale_to_int`).
- **Gates before "done"**: `cargo fmt --check`, `cargo clippy --all-targets -- -D
  warnings`, `cargo test`; tests named `thing_should_behave_when_condition`; pure logic
  stays covered. Visual checks via PrintWindow — never steal focus, never leave test
  instances running, never touch `review/` (the packaged build lives at the repo root).
- **Windows traps**: `app.rs` mixes CRLF/LF (the edit tool handles it); egui **0.37**
  `Margin` is `i8`; PowerShell `Set-Content -Encoding utf8` writes a BOM — use
  `[System.IO.File]::WriteAllText($p,$t,(New-Object System.Text.UTF8Encoding($false)))`;
  quote paths with spaces.
- **Storage budget**: repo ≤ ~5 GB (`target` ≈ 2 GB). Parallel worktrees share
  `CARGO_TARGET_DIR` or run sequentially; `cargo clean` stale caches.

## 5. Feature playbooks

| To add… | Steps |
| --- | --- |
| A setting | field + `Default` + `normalize()` clamp + `#[serde(default)]` → control in the right `settings_page_*` → consumer + `mark_dirty()` → classify the field in `SETTINGS_PAGE_FIELDS` or `BOARD_OWNED` (storage coverage test) → test if clamped → SPEC §6.1 + README |
| A theme token | `Palette` field → default in `theme_defaults.rs` → one `Colour` variant + one `COLOUR_TOKENS` row in `theme_file.rs` (the JSON parser, the template and the field-coverage test all follow from that one table) → use `theme::token()` |
| A sound action | `Action` variant → `handle_actions` arm → trigger in `bin_item`/`bin_context_menu`; board actions carry bin ids |
| A member action | `Action` variant taking a member id → `handle_actions` → the one setter (`set_member_volume`/`set_member_gain`/`toggle_member_ram`); file actions stay member-keyed |
| A merge or group | extend `merge_into`/`group_into` and the `Undo::Merge`/`Undo::Group` restore; never re-implement the append or hotkey rule |
| A Settings tab | `SettingsTab` variant + `title()` + `ALL` → rail item (General stays pinned) → `settings_page_*` + `settings_content` match; status panels go through `settings_columns(main, info)` |
| A Settings row | `settings_row` (or `settings_value` / `settings_toggle` / `settings_status_row` / `settings_hotkey_row`) — never a hand-rolled `horizontal`; `control_width` reserves the control column, `settings_detail(_colored)` for a line under it. Geometry = `SETTINGS_*` consts only (SPEC FR-5.9.13) |
| A volume | only `ui/volume.rs` — store linear, display via `to_position`/`percent_text` |
| A file format | Symphonia feature → `model::SUPPORTED_EXTENSIONS` → dialog filter → test file |
| Audio routing | `Engine` = devices/routes, `Mixer` = voices/loop/gains, `Ring` = producer→device boundary; nothing blocking on the mixer thread |
| Hotkey behaviour | `hotkeys.rs`: `KEYS` table + `chord_owner`/`duplicate_sounds` (extend, never copy) → shared capture path in `app.rs` → SPEC §5.7 |
| A global hotkey row | `settings_hotkey_row` in the owning section (it returns `HotkeyRowAction`) → open the shared capture modal with a `CaptureTarget` variant; the modal and the conflict rules stay in one place |
| A modal | `modal_shell(ctx, content_rect, …)` + `modal_header` + `close_button`; anchor on `App::content_rect`, no one-off backdrops |
| A tray/menu item | `handle_menu_command` in `hotkeys.rs` |
| A shell/Explorer call | `App::spawn_shell_call(label, job)` — the job returns `Result<(), String>` and runs on a `sounddeck-shell` worker; failures reach the activity log, the frame never waits. Never build an `explorer.exe` command line for a path |
| A settings reset | there is one: `Settings::reset_all` (General → Reset, confirmed) → side effect in `App::apply_config`; a new field needs no reset entry, only the coverage classification |
| Export/import data | `storage/bundle.rs` (stamps + `normalize()` + one `BundleError`) → UI only calls it; the board swap belongs to `App::apply_import` |

## 6. Guardrails (refuse these)

1. **No drift-class code**: one key table, one policy function, one renderer. Search
   before writing a helper; parameterize before copying. Symptom: two doc comments
   saying the same thing.
2. No `unwrap`/`expect`/trusted indices in production paths — slot arrays are typed.
3. No blocking the UI thread.
4. No per-frame allocation creep in paint code (String/clone/HashSet/Vec per item).
5. No magic numbers — named consts (radii SM/MD/LG/XL exist).
6. No dead state: write-only fields, parked `#[allow(dead_code)]`, ignored user-visible
   Results.
7. No lock-across-call; no new globals without a stated reason.
8. No behaviour change without a SPEC pass — but never "fix" a settled decision (§7).
9. No scope creep in a work unit; opportunistic refactors go to the refactor batch.
10. No panic on user data (paths, names, hotkeys, themes, JSON) — degrade + preserve.
11. Don't grow `app.rs` sideways: >~50 lines of new logic → question the module.
12. Keep code ↔ ARCHITECTURE ↔ SPEC ↔ this file in sync (§0).
13. Storage budget (§4): repo ≤ ~5 GB; no per-worktree target dirs.

## 7. Settled decisions (do not re-litigate)

Behaviour lives in SPEC.md. The ones agents most often get wrong:

| Decision | Where |
| --- | --- |
| **Pass-through hotkeys**: the keystroke also reaches the focused app. Intentional. | SPEC FR-5.7.2 |
| Win chords are bindable; because of pass-through, Windows also acts on them (README warns) | SPEC FR-5.7.2/5.7.4/5.7.10 |
| **Exclusive playback**: a trigger fades out all current voices. Intentional. | SPEC FR-5.4.1 |
| SFX go to both outputs equally (per-sound routing is a non-goal, SPEC §10) | SPEC FR-5.5.5 |
| One endpoint cannot serve both slots: the UI refuses the second choice and keeps the slot's device (a hand-edited duplicate closes Cable) | SPEC FR-5.5.2 |
| Volumes stored linear, shown log (−60…0 dBFS); one curve | SPEC UI-4 |
| Portable: no installer/registry/AppData/network; JSON config + JSON themes; audio files never copied | SPEC ENV-2/4, FR-5.3.14 |
| Single instance per exe path; window size not persisted | SPEC ENV-5, FR-5.8.1 |
| RAM state hidden by default (diagnostics) | SPEC FR-5.9.9 |
| Hidden = minimize + taskbar-DeleteTab, never `Visible(false)` (burns a core) | ARCHITECTURE §6 |
| Stream buffer 8 chunks unless measured underruns | SPEC FR-5.3.13 |
| Duplicate hotkeys refused; conflicts unbind by rank — stop-all first, then the first sound in tab order; recency never wins | SPEC FR-5.7.5 |
| Delete-library dialog: move to chosen library / remove sounds / cancel; no undo | SPEC FR-5.2.3 |
| Missing sound: trigger logs an error; relink via context menu only | SPEC FR-5.3.6 |
| Per-sound trim multiplies the stored volume via one helper (`engine::effective_gain`); voices stay linear, boosts clip at master | SPEC FR-5.3.17 |
| A gone output device keeps its stored endpoint; the slot plays on a reported substitute | SPEC FR-5.5.7 |
| **None (silent) is a closed slot**, not an unconfigured one: the render thread is shut down, the choice is stored, and no substitute is resolved for it | SPEC FR-5.5.9 |
| Blocked chords (`BLOCKED_CHORDS`) are never bindable — refused at capture, unbound at load; the sound survives | SPEC FR-5.7.11 |
| Theme **file stem = id** (what settings stores), `name` field = display name; a vanished id falls back to the **built-in** Graphite palette (not `Graphite.json`) with a warning, and the id is corrected | SPEC FR-5.10.2/5.10.8 |
| **Chrome text is not selectable** (`interaction.selectable_labels = false`): copying text out of the log or About is deliberately lost | SPEC UI-9 |
| No progress bar until duration is known | decided 2026-10-28 |
| A user `Graphite.json` **is** the built-in seed file (Windows names are case-insensitive; the stem is the id) — there is no "alongside" case | decided 2026-10-29 |
| Bins are the trigger unit: a press plays one member from a shuffled bag, never the same twice in a row while there is a choice | SPEC FR-5.3.21 |
| Drag: a card body merges, `Alt` inserts, a gap inserts, a tab moves; files dropped on a card append to it | SPEC FR-5.3.24 |
| Preload is lookahead: only the next bag member is armed; one-file bins stay resident; arming uses `sync_retain` | SPEC FR-5.3.11 |
| Merge keeps the target's name/hotkey and takes the first source chord when it has none; one undo. Removing the last member deletes the bin | SPEC FR-5.3.22/5.3.26 |

Scope exclusions: SPEC §10 Non-goals. `plan.md` is the work list — implement items in
order; parallel work only on disjoint file sets (`app.rs`/`hotkeys.rs` serial); mark
items done as they land; the plan is wiped and rewritten when the iteration ends.

**QA loop.** Every few versions (the user calls when — not every release; releases in
between ship on targeted spot-checks), walk `QA-CHECKLIST.md` (expected behaviour per
item; back up `review\config\` before the destructive sections), record failures inline,
then fold the annotations into a fresh `plan.md` iteration. Update the checklist's
"Last checked" marker to the version walked. Test material:
`scripts\make-test-material.ps1` → gitignored `test-material/` (deterministic audio,
themes, fixtures — regenerate any time; never commit the generated files).
