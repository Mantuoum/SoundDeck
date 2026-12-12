# SoundDeck

A small, portable Windows soundboard: two independent outputs, global hotkeys
that still reach the focused app, and a streamed loop track. No installer, no
services, no telemetry.

## How to Install

Grab `SoundDeck-<version>-win64.zip` from
[Releases](https://github.com/Mantuoum/SoundDeck/releases), Make a folder anywhere on your PC— name it whatever you want, extract the zip there using either [7zip](https://www.7-zip.org/) or Winrar and run `SoundDeck.exe`.

## How to use

Bro wot r u, A geezer or smth? u know how to use a soundboard ryt.

- Step 1 - Launch exe
- Step 2 - Import your sounds by dragging them into the window
- Step 3 - Select sound devices (Usually Automatic)
- Step 4 - Click to play sound ;P
- Step 5 - Set hotkey cuz duhh

## Features

- **Two outputs** — Monitor and Cable, each with its own device and volume, plus a
  global dB master gain. Sound effects go to both; only the loop track is routed per
  output.
- **Global hotkeys** — low-level keyboard hook that passes the key through, so
  the game or app you are in still receives it. Bare keys (F1, `,`, `NumPad5`) are
  allowed; the numpad **digits** need NumLock on, because with it off the keypad sends
  Home, Clear and friends instead. A combination belongs to one bin only. Win chords
  work, but Windows acts on them as well — `Win+A` still opens Action Center while your
  sound plays. Simulated presses count too: a macro or a Stream Deck triggers the bin.
- **Bins** — a card can hold several files and plays one of them per press, never the
  same file twice in a row. Group existing cards with `Ctrl+G`, add a batch as one bin
  with `Ctrl+Shift+O`, or drop files straight onto a card. Drag onto a card to merge;
  `Alt` (or a gap) reorders. Only the next pick is kept in RAM.
- **System chords are refused** — `Ctrl+C`, `Ctrl+V`, `Ctrl+Z`, `Space`, `Delete` and
  friends come back as "Ctrl+C is a system shortcut and can't be used" instead of also
  firing while you copy-paste.
- **Loop track** — A background noise long track streamed from disk, so a one-hour file costs no RAM.
- **Libraries** — grid or list, drag to reorder, search, per-file volume and a
  per-file dB trim (`-12` to `+12 dB`, set from the bin editor or right-click →
  **Set gain…**) for files that are too loud or too quiet next to the rest. Drag a card
  onto another library tab to move it there. Deleting a library asks whether its bins
  move to another library or leave the board.
- **Tab cycling** — `Ctrl+Tab` / `Ctrl+Shift+Tab` hops between libraries if you switch it
  on in Settings → Window (off by default, because those chords mean something in your
  browser too).
- **Show in Explorer** — right-click → Show in Explorer lands on the file even when the
  name is full of spaces, commas, emoji or is just stupidly long.
- **Tray** — minimise to tray; sounds keep working while hidden.
- **Backup** — export settings and libraries to one JSON file, and import it on
  another PC. Audio files stay where they are.
- **Portable** — `config/` is created next to the executable. Copy the folder to
  move your setup.

## Requirements

- Windows 10 or 11, 64-bit.
- Any WASAPI output device. For routing into voice chat, install [VB Cable](https://vb-audio.com/Cable/) or [VAC](https://vac.muzychenko.net/en/) and pick it as the Cable output.
- I'm not responsible for what audio sink software you use, I just gave you options.
- If a chosen device is unplugged, that output plays on the Windows default (Cable prefers a device named "cable"/"virtual") and names the substitute in the activity log; plug it back in and use **Refresh devices** to return to it. The two slots cannot share a device: picking one the other slot already has is refused, and that slot keeps its device.

## Build from source

```powershell
git clone https://github.com/Mantuoum/SoundDeck.git
cd SoundDeck
rustup default stable
cargo build --release --manifest-path sounddeck/Cargo.toml
```

Package a release archive (tests, binary, zip, checksum):

```powershell
.\scripts\package.ps1
```

Output lands in `dist/`. The same script runs in CI on a `v*` tag, so a local
package and a released one are built the same way.

## Layout

| Path | Contents |
| --- | --- |
| `sounddeck/` | The crate: UI, mixer, WASAPI, hotkeys, storage |
| `sounddeck/README.md` | User manual |
| `sounddeck/ARCHITECTURE.md` | Module map and invariants |
| `SPEC.md` | Behavioural contract and performance budgets |
| `scripts/package.ps1` | Release packaging |
| `scripts/measure.ps1` | Performance/memory measurement pass |

## License

MIT — see [LICENSE](LICENSE).

The bundled Satoshi typeface is by Indian Type Foundry / Fontshare and licensed under
the ITF Free Font License (FFL); see `sounddeck/assets/Satoshi-FFL.txt`. It is included
in the release archive.

## Credits

Built by [Mantum](https://github.com/Mantuoum)— [Youtube](https://www.youtube.com/@Mantu_um). Inspired by
[Soundux](https://github.com/Soundux/Soundux).
