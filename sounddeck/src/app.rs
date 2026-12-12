use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Button, Color32, ComboBox, CornerRadius, FontId, Frame, Id, Key, LayerId,
    Layout, Margin, Modifiers, Order, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit,
    Ui, Vec2, ViewportCommand,
};

use crossbeam_channel::{unbounded, Receiver, Sender};

use crate::audio::engine::{
    clamp_gain_db, AudioEvent, DeviceRoute, Engine, Slot, SOUND_GAIN_MAX_DB, SOUND_GAIN_MIN_DB,
};
use crate::audio::stream::LoopState;
use crate::audio::wasapi::{self, DeviceInfo};
use crate::hotkeys::{
    blocked_reason, chord_owner, duplicate_sounds, held_chord, main_window_minimized,
    mods_from_egui, parse_bindable, ChordOwner, Hotkey, HotkeyService, ServiceEvent, TrayCommand,
};
use crate::icon;
use crate::model::{
    self, display_name, format_bytes, format_duration, is_supported_file, Layout as SoundLayout,
    APP_NAME, SUPPORTED_EXTENSIONS,
};
use crate::playback::bins::{BinEvent, BinRuntime, Bins, MemberState};
use crate::playback::policy;
use crate::playback::{Playback, PlaybackEvent, SoundInfo};
use crate::stats;
use crate::storage;
use crate::ui::anim;
use crate::ui::theme;
use crate::ui::volume;

const CARD_HEIGHT: f32 = 120.0;
const ROW_HEIGHT: f32 = 46.0;
const SIDEBAR_WIDTH: f32 = 300.0;
/// Inner padding of a grid card: one origin for the name, chip, pill and bars.
const CARD_PAD: f32 = 14.0;
/// Height of the card's bottom control row (hotkey pill / volume bar).
const CARD_ROW_H: f32 = 26.0;
/// Title-bar height. The window buttons are this tall so a hover has no gap.
const TITLEBAR_HEIGHT: f32 = 38.0;
/// Window-button width. The three are adjacent, so the hover fills the corner.
const WINDOW_BUTTON_W: f32 = 36.0;

// Board metrics (B4). The toolbar and the grid both size themselves from
// `board_content_width`, so the RAM pill and the last column end on the same
// pixel at any window width instead of each guessing its own right margin.
/// Gap between grid columns, and between grid rows.
const GRID_GAP: f32 = 12.0;
/// Widest the bin drawer grows before it is centred under the row.
const DRAWER_MAX_W: f32 = 1100.0;
/// Column pitch: the width one card plus one gap wants before the grid adds a
/// column.
const GRID_COLUMN_PITCH: f32 = 238.0;
/// Hard floor for a card, so a narrow board still shows something.
const GRID_MIN_CARD_W: f32 = 170.0;
const GRID_MAX_COLUMNS: usize = 6;
/// Board content never gets narrower than this, whatever the window does.
const BOARD_CONTENT_MIN_W: f32 = 180.0;
/// The search field keeps at least this much of the toolbar.
const SEARCH_MIN_W: f32 = 160.0;

// Sidebar stop-all widget: one click target (the whole card), no hotkey pill —
// the key is set in Settings.
/// Height of the hand-painted stop-all card.
const STOP_ALL_CARD_H: f32 = 28.0;
/// Inner padding of the hand-painted stop-all card.
const STOP_ALL_PAD_X: f32 = 10.0;
/// Master gain slider range. `Settings::normalize` clamps to the same bounds;
/// the UI only ever hands it a value from inside this range.
const MASTER_GAIN_RANGE: std::ops::RangeInclusive<f32> = 0.0..=12.0;
/// Right-clicking the gain slider returns it here: 0 dB, i.e. unity.
const MASTER_GAIN_NEUTRAL_DB: f32 = 0.0;

// Keyboard focus. egui turns a Tab press into focus navigation before `update`
// runs, so the Ctrl+Tab chord has to cancel that move itself.
/// Focus holder used to cancel a Tab-granted focus move. No widget owns this
/// id, so nothing paints it (see `global_shortcuts`).
const TAB_FOCUS_BLOCK: &str = "tab_focus_block";

// Settings layout metrics (SPEC FR-5.9.8 spacing, §7.2 widths). Every number the
// settings screen uses comes from here, so every page keeps one rhythm: one row
// height, one label gap, one control right edge.
const SETTINGS_CONTENT_MAX_W: f32 = 1040.0;
/// Width of the right-hand info/status column. It holds read-only panels only.
const SETTINGS_INFO_COL_W: f32 = 300.0;
/// Gap between the main column and the info column.
const SETTINGS_COLUMN_GAP: f32 = 18.0;
const SETTINGS_CARD_PADDING: i8 = 10;
/// Title of a group to the top of its card.
const SETTINGS_GROUP_TITLE_GAP: f32 = 5.0;
/// Card to the next group title, and the header to the first group.
const SETTINGS_GROUP_GAP: f32 = 8.0;
/// Height of one label/control row (and of the controls inside it).
const SETTINGS_ROW_H: f32 = 28.0;
/// Space between a row's label and its control.
const SETTINGS_ROW_LABEL_GAP: f32 = 16.0;
const SETTINGS_ROW_LABEL_MIN_W: f32 = 160.0;
/// Narrowest label column inside the 300 px info column: the main column's
/// 160 px minimum would leave no room for the value there.
const SETTINGS_INFO_LABEL_MIN_W: f32 = 72.0;
/// Content width below which a row stacks its label above the control. This is a
/// width breakpoint; it is unrelated to the sidebar's 620 px *height* rule.
const SETTINGS_ROW_STACK_W: f32 = 620.0;
/// Content width at which the info column appears. Derived from the row
/// breakpoint, so the two thresholds cannot drift apart: the main column still
/// keeps its rows side by side beside the info column.
const SETTINGS_TWO_COLUMN_MIN_W: f32 =
    SETTINGS_ROW_STACK_W + SETTINGS_INFO_COL_W + SETTINGS_COLUMN_GAP;
/// Space above and below a divider rule.
const SETTINGS_DIVIDER_GAP: f32 = 7.0;
/// Row to the muted detail line under it.
const SETTINGS_DETAIL_GAP: f32 = 6.0;
/// A stacked row's label to the control under it.
const SETTINGS_STACK_LABEL_GAP: f32 = 6.0;
/// Every settings button shares one size, so the rows line up.
const SETTINGS_BUTTON_SIZE: Vec2 = Vec2::new(96.0, SETTINGS_ROW_H);
const SETTINGS_SWITCH_SIZE: Vec2 = Vec2::new(40.0, 22.0);
/// Wide text value column (licence, version): long values wrap instead of being
/// clipped, and `right_to_left` keeps the text flush with the other controls.
const SETTINGS_TEXT_COL_W: f32 = 200.0;
const SETTINGS_THEME_W: f32 = 240.0;
/// Reserved width of a status row's value column (the info column's readouts).
const SETTINGS_STATUS_W: f32 = 160.0;
/// Gap between the two controls of one control block (the key pill and its button).
const SETTINGS_CONTROL_GAP: f32 = 8.0;
/// Height of the key pill in a hotkey row: a control, not a button.
const SETTINGS_HOTKEY_PILL_H: f32 = 22.0;
/// The pill never gets narrower than this, so a short chord still reads as a key.
const SETTINGS_HOTKEY_PILL_MIN_W: f32 = 96.0;
/// Nor wider than this: a longer chord is truncated in the pill (the capture
/// dialog shows it in full) instead of eating the row's label column.
const SETTINGS_HOTKEY_PILL_MAX_W: f32 = 160.0;
/// Horizontal padding inside the key pill, both sides.
const SETTINGS_HOTKEY_PILL_PAD: f32 = 10.0;
const SETTINGS_HOTKEY_CLEAR_W: f32 = 64.0;
/// What a hotkey row's pill says before a chord is bound. The row's button is the
/// action ("Set"), so the pill only states the value.
const SETTINGS_HOTKEY_UNBOUND: &str = "Not set";
/// Reserved width of a hotkey row's control block: Clear, gap, the pill at its
/// widest, gap, Set/Change. The block is right-aligned, so its button ends on the
/// same edge as every other control.
const SETTINGS_HOTKEY_CTRL_W: f32 = SETTINGS_HOTKEY_CLEAR_W
    + SETTINGS_CONTROL_GAP
    + SETTINGS_HOTKEY_PILL_MAX_W
    + SETTINGS_CONTROL_GAP
    + SETTINGS_BUTTON_SIZE.x;
const SETTINGS_RULE_H: f32 = 1.0;
const SETTINGS_RAIL_ITEM_H: f32 = 34.0;
const SETTINGS_RAIL_ITEM_GAP: f32 = 3.0;
const SETTINGS_RAIL_SECTION_GAP: f32 = 8.0;
const SETTINGS_RAIL_RULE_GAP: f32 = 6.0;
/// Left inset of a rail item's glyph centre and of its text, shared by Back and
/// the tab items so the rail lines up.
const SETTINGS_RAIL_GLYPH_X: f32 = 18.0;
const SETTINGS_RAIL_TEXT_X: f32 = 34.0;
/// What the pinned About item needs at the bottom of the rail: the rule, the gap
/// under it and the item itself.
const SETTINGS_RAIL_FOOTER_H: f32 = SETTINGS_RULE_H + SETTINGS_RAIL_RULE_GAP + SETTINGS_RAIL_ITEM_H;

/// Width of the chip the drag ghost shows for a list row (a card-sized ghost
/// would be wider than the row it came from).
const ROW_DRAG_WIDTH: f32 = 220.0;

/// Narrowest row volume track worth showing; below this the rows are squashed
/// and the bar would be a stub, so it is dropped entirely.
const MIN_VOLUME_WIDTH: f32 = 80.0;

/// Inner margin of a modal body; the activity log tightens it to fit more rows.
const MODAL_MARGIN: i8 = 18;
const MODAL_MARGIN_COMPACT: i8 = 12;

/// Body width of a confirmation dialog (delete library, import, reset): wide
/// enough for the action row and a target combobox without wrapping.
const CONFIRM_MODAL_WIDTH: f32 = 460.0;

/// Body width of the per-sound trim dialog: the slider plus its numeric field.
const GAIN_MODAL_WIDTH: f32 = 380.0;
/// The trim dialog's numeric field: wide enough for a signed value with its unit.
const GAIN_FIELD_W: f32 = 96.0;
const GAIN_FIELD_H: f32 = 30.0;

/// Default file name an export offers.
const DEFAULT_BUNDLE_NAME: &str = "sounddeck-config.json";

/// Level-meter motion: instant attack, `METER_RELEASE_DB_PER_SEC` release, and a
/// peak that holds for `METER_PEAK_HOLD` before falling at its own rate.
const METER_FLOOR_DB: f32 = -60.0;
const METER_RELEASE_DB_PER_SEC: f32 = 24.0;
const METER_PEAK_RELEASE_DB_PER_SEC: f32 = 18.0;
const METER_PEAK_HOLD: Duration = Duration::from_millis(900);

/// Hard cap on rendered search matches; protects a pathological library from an
/// unbounded match list. The unfiltered board is never capped.
const MAX_SEARCH_RESULTS: usize = 500;

/// `ShellExecuteW`'s return value is a legacy error code, not a handle: any
/// value above this means the shell accepted the request.
const SHELL_EXECUTE_MIN_SUCCESS: usize = 32;

/// Hard cap on the activity log's memory; the oldest entry is dropped.
const MAX_STATUS_ENTRIES: usize = 200;

/// Hotkey pill text for a sound that has no binding yet.
const HOTKEY_UNBOUND_LABEL: &str = "Set hotkey";

/// One step of the per-sound trim dialog (FR-5.3.17): the slider snaps to it and
/// the numeric field rounds to it. The range itself lives with the audio engine,
/// where the trim is turned into a gain.
const GAIN_DIALOG_STEP_DB: f32 = 0.5;
/// The dialog's slider range: the engine's own limits, never a copy of them.
const GAIN_DIALOG_RANGE: std::ops::RangeInclusive<f32> = SOUND_GAIN_MIN_DB..=SOUND_GAIN_MAX_DB;

/// Debounce between the first dirty change and the write (FR-5.1.4).
const SAVE_DEBOUNCE: Duration = Duration::from_millis(700);

const DEVELOPER_NAME: &str = "Mantum";

/// Personal links shown under the credit line in Settings -> General -> Support.
/// Entries with an empty URL are skipped, so nothing renders until the URL is real.
const DEVELOPER_LINKS: &[(&str, &str)] = &[
    ("YouTube", "https://youtube.com/@mantu_um"),
    ("GitHub", "https://github.com/mantuoum"),
];

/// Settings -> General -> Support links. These assume the repository is called
/// `SoundDeck`; change the URLs (and `Cargo.toml`) if it ends up with another name.
const ABOUT_LINKS: &[(&str, &str)] = &[
    ("Issues", "https://github.com/mantuoum/SoundDeck/issues"),
    ("Releases", "https://github.com/mantuoum/SoundDeck/releases"),
];

const LICENSE_NAME: &str = "MIT";

#[derive(Clone, Copy, PartialEq, Eq)]
enum RamState {
    Off,
    On,
    Mixed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Playback,
    Appearance,
    Window,
    General,
}

impl SettingsTab {
    const ALL: [Self; 4] = [
        Self::Playback,
        Self::Appearance,
        Self::Window,
        Self::General,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::Appearance => "Appearance",
            Self::Window => "Window",
            Self::General => "General",
        }
    }
}

/// One audio file inside a bin. The card, the name and the hotkey belong to the
/// bin; a file keeps its own level, trim and preload flag. Its display name is
/// the file stem, derived from the path and never stored.
#[derive(Clone)]
pub struct Sound {
    pub id: u64,
    pub name: String,
    pub path: PathBuf,
    pub volume: f32,
    /// Per-sound trim in dB on top of `volume`, −12..=+12 (FR-5.3.17).
    pub gain_db: f32,
    /// Only meaningful inside a bin that has a hotkey: everything else always
    /// plays from disk.
    pub ram: bool,
    /// Path as the card tooltip and the activity log show it.
    pub path_label: String,
}

/// The triggerable unit: a card that owns a name and a hotkey and plays one of
/// its members per press, never the same one twice in a row.
pub struct Bin {
    pub id: u64,
    pub name: String,
    pub hotkey: Option<Hotkey>,
    pub library_id: u64,
    pub members: Vec<Sound>,
    /// Lower-cased name + every member's file name, built once so search never
    /// re-allocates.
    pub search_key: String,
    /// Hotkey pill text, built with the other cached labels so painting never
    /// formats it; `None` until the bin has a binding.
    pub hotkey_label: Option<String>,
    pub flash_until: Option<Instant>,
    /// The member this bin started most recently; drives the progress line and
    /// Stop.
    pub playing_member: Option<u64>,
    /// When that pick happened, so the card can show `now: <file>` for ~2 s after
    /// the voice ends.
    pub played_at: Option<Instant>,
}

#[derive(Clone, Debug)]
struct Library {
    id: u64,
    name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Success,
    Warning,
    Error,
}

impl StatusKind {
    fn color(self) -> Color32 {
        match self {
            Self::Info => theme::muted(),
            Self::Success => theme::accent(),
            Self::Warning => theme::amber(),
            Self::Error => theme::red(),
        }
    }
}

struct StatusEntry {
    kind: StatusKind,
    text: String,
    at: Instant,
}

/// Append one activity entry. A repeated message refreshes the newest entry
/// instead of stacking copies (UI-6), and the log stays at
/// [`MAX_STATUS_ENTRIES`] by dropping the oldest — one rule for every caller.
fn record_status(statuses: &mut VecDeque<StatusEntry>, kind: StatusKind, text: String) {
    let now = Instant::now();
    if let Some(last) = statuses.back_mut() {
        if last.text == text {
            last.kind = kind;
            last.at = now;
            return;
        }
    }
    statuses.push_back(StatusEntry {
        kind,
        text,
        at: now,
    });
    if statuses.len() > MAX_STATUS_ENTRIES {
        statuses.pop_front();
    }
}

#[derive(Clone, Copy)]
enum CaptureTarget {
    Bin(u64),
    StopAll,
}

struct CaptureState {
    target: CaptureTarget,
    current: Option<Hotkey>,
}

struct RenameState {
    target: RenameTarget,
    buffer: String,
    focus: bool,
}

/// Open per-file trim dialog. `db` is the pending value: the slider and the
/// numeric field both write it, and nothing reaches the file until OK
/// (FR-5.3.17). `text` is the field's buffer, which may hold what the user is
/// typing — including something that is not a number yet.
struct GainState {
    member_id: u64,
    db: f32,
    text: String,
    focus: bool,
}

impl GainState {
    fn new(member_id: u64, gain_db: f32) -> Self {
        // Snapped on open, so the dialog shows exactly the value OK would
        // commit: a hand-edited trim (off the step grid) is normalised on sight
        // rather than changing silently when the user presses OK.
        let db = snap_gain_db(gain_db);
        Self {
            member_id,
            db,
            text: format_gain_db(db),
            focus: true,
        }
    }

    /// The slider and the field are one value: whatever the slider landed on is
    /// what the field shows.
    fn set_db(&mut self, db: f32) {
        self.db = snap_gain_db(db);
        self.text = format_gain_db(self.db);
    }

    /// The field was edited. A number is taken (clamped and snapped); anything
    /// else leaves the pending value alone, so garbage never commits and never
    /// panics.
    fn edit_text(&mut self) {
        if let Some(db) = parse_gain_db(&self.text) {
            self.db = db;
        }
    }
}

#[derive(Clone, Copy)]
enum RenameTarget {
    Bin(u64),
    Library(u64),
}

struct DragState {
    /// The whole dragged block, in selection order. One card drags alone.
    ids: Vec<u64>,
    /// The card under the pointer, used for the ghost's name and pill.
    bin_id: u64,
    size: Vec2,
    name: String,
    hotkey: String,
}

/// A drag-select rectangle started on empty board space.
struct Marquee {
    start: Pos2,
    current: Pos2,
    /// Ctrl was held: keep the existing selection and add to it.
    additive: bool,
}

/// One step of undo. Anything that changes the board's shape (add, remove, merge,
/// group, move, import, library delete) replaces or clears this slot; volume,
/// gain, rename, hotkey and preload changes leave it alone.
enum Undo {
    /// One or more bins removed together (Delete, or the last member taking its
    /// bin with it).
    DeleteBins { bins: Vec<(Bin, usize)> },
    /// One member removed from a bin that still has others.
    RemoveMember {
        bin_id: u64,
        member: Sound,
        index: usize,
    },
    /// Sources merged into a target; `contributed` lists the member ids the
    /// target gained, and `borrowed_hotkey` is the chord the target took because
    /// it had none.
    Merge {
        target_id: u64,
        sources: Vec<UndoSource>,
        borrowed_hotkey: Option<Hotkey>,
    },
    /// Sources grouped into a brand-new bin.
    Group {
        new_bin_id: u64,
        sources: Vec<(Bin, usize)>,
    },
}

struct UndoSource {
    bin: Bin,
    index: usize,
    contributed: Vec<u64>,
}

/// The board's multi-selection: ordered ids plus the Shift+click anchor.
///
/// A `Vec` keeps the order visible to the user and avoids per-frame `HashSet`
/// allocation (AGENTS §6.4). The set is small, so `contains` is a linear scan.
#[derive(Default, Debug, PartialEq, Eq)]
struct Selection {
    ids: Vec<u64>,
    anchor: Option<u64>,
}

impl Selection {
    fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    fn contains(&self, id: u64) -> bool {
        self.ids.contains(&id)
    }

    /// The id when exactly one sound is selected (rename and other single-only
    /// actions use this).
    fn single(&self) -> Option<u64> {
        if self.ids.len() == 1 {
            self.ids.first().copied()
        } else {
            None
        }
    }

    /// The id Space plays: the anchor when it is still selected, else the first.
    fn focus(&self) -> Option<u64> {
        self.anchor
            .filter(|anchor| self.ids.contains(anchor))
            .or_else(|| self.ids.first().copied())
    }

    fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
    }

    /// A plain click: this sound only.
    fn set_single(&mut self, id: u64) {
        self.ids.clear();
        self.ids.push(id);
        self.anchor = Some(id);
    }

    /// Ctrl+click: add or remove one sound, and move the anchor to it.
    fn toggle(&mut self, id: u64) {
        if let Some(position) = self.ids.iter().position(|candidate| *candidate == id) {
            self.ids.remove(position);
        } else {
            self.ids.push(id);
        }
        self.anchor = Some(id);
    }

    /// Shift+click: replace the selection with the visible range from `anchor`
    /// to `id`. Without an anchor, behave like a plain pick.
    fn select_range(&mut self, order: &[u64], id: u64) {
        let Some(anchor) = self.anchor else {
            self.set_single(id);
            return;
        };
        let anchor_index = order.iter().position(|candidate| *candidate == anchor);
        let id_index = order.iter().position(|candidate| *candidate == id);
        let (Some(anchor_index), Some(id_index)) = (anchor_index, id_index) else {
            self.set_single(id);
            return;
        };
        let (low, high) = if anchor_index <= id_index {
            (anchor_index, id_index)
        } else {
            (id_index, anchor_index)
        };
        self.ids.clear();
        self.ids.extend_from_slice(&order[low..=high]);
    }

    /// Drop ids that a filter or tab switch hid. A vanished anchor moves to the
    /// last visible id so Shift+click still has a sensible origin.
    fn retain_visible(&mut self, visible: &[u64]) {
        self.ids.retain(|id| visible.contains(id));
        if let Some(anchor) = self.anchor {
            if !self.ids.contains(&anchor) {
                self.anchor = self.ids.last().copied();
            }
        }
    }

    /// Drop ids that left the board or this tab, keeping the rest.
    fn remove_ids(&mut self, gone: &[u64]) {
        self.ids.retain(|id| !gone.contains(id));
        if let Some(anchor) = self.anchor {
            if !self.ids.contains(&anchor) {
                self.anchor = self.ids.last().copied();
            }
        }
    }
}

/// How a click on a card changes the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectMode {
    /// A right-click on a card outside the selection: pick only it.
    Single,
    /// Ctrl+click: add or remove one sound.
    Toggle,
    /// Shift+click: take the visible range from the anchor.
    Range,
}

/// Buffers the board rebuilds from scratch every frame. Immediate mode throws
/// this data away at the end of the frame, so it must never be cached across
/// frames — but the allocations can be, which is all this is for.
#[derive(Default)]
struct BoardScratch {
    /// Indices into `App::bins` of the bins the current filter shows.
    filtered: Vec<usize>,
    /// Ids of those bins, for the one playback-state query per frame.
    ids: Vec<u64>,
    /// Member id -> bin id for the bins on screen, so a playing voice can be
    /// painted on its card without a scan per voice.
    owners: HashMap<u64, u64>,
    /// Bin id -> progress bar while one of its members plays.
    playing: HashMap<u64, Option<f32>>,
    /// Actions collected while painting, applied after the board is drawn.
    actions: Vec<Action>,
}

impl BoardScratch {
    fn clear(&mut self) {
        self.filtered.clear();
        self.ids.clear();
        self.owners.clear();
        self.playing.clear();
        self.actions.clear();
    }
}

/// What confirming the delete-library dialog does with the library's sounds.
#[derive(Clone, Copy)]
enum LibraryDeleteOutcome {
    Move(u64),
    Remove,
}

/// Open delete-library dialog. `target_id` is the library the move option sends
/// the sounds to (the first remaining one until the user picks another).
struct DeleteLibraryState {
    library_id: u64,
    target_id: u64,
}

/// A parsed, validated bundle waiting for the user to confirm the swap. Nothing
/// is applied until then; closing the dialog drops this and changes nothing.
struct ImportState {
    /// File name for the dialog and the log, never the whole path.
    name: String,
    bundle: storage::bundle::Bundle,
    bins: usize,
    sounds: usize,
    libraries: usize,
}

enum Action {
    /// Bin ids: the card is the triggerable unit.
    Play(u64),
    /// Ctrl+click / Shift+click on a card: change the selection, do not play.
    Select(u64, SelectMode),
    Stop(u64),
    Remove(u64),
    /// Remove every selected bin in one undoable batch.
    RemoveSelected,
    /// Group every selected bin into one new bin (Ctrl+G / context menu).
    GroupSelected,
    Rename(u64),
    SetHotkey(u64),
    ClearHotkey(u64),
    /// Toggle every member of a bin (the context menu's RAM action).
    ToggleRam(u64),
    /// Open the bin drawer (chip, context menu).
    EditBin(u64),
    /// The card's `N sounds` control: open or close its drawer.
    ToggleBinDrawer(u64),
    /// Append new files to an existing bin (editor's Add sounds…).
    AddSoundsToBin(u64),
    /// Remove one member; the last one takes the bin with it.
    RemoveMember {
        bin: u64,
        member: u64,
    },
    /// Play one member without touching the bag (editor row click).
    AuditionMember(u64),
    /// Flip one member's preload flag (editor toggle).
    ToggleMemberRam {
        bin: u64,
        member: u64,
    },
    MoveBin(u64, u64),
    /// Move every selected bin to `library_id`.
    MoveSelected(u64),
    DragStart {
        id: u64,
        size: Vec2,
    },
    DragStop,
    /// Member ids: per-file actions from the card's one-file shortcut or the
    /// bin editor.
    Reload(u64),
    Locate(u64),
    ShowInExplorer(u64),
    Volume(u64, f32),
    /// Opens the per-file trim dialog (FR-5.3.17).
    SetGain(u64),
}

/// The Playback page's readouts. Recomputing them every frame walks the whole
/// sound list and locks the playback registry, so they are cached and refreshed
/// only when something that can change them happens.
#[derive(Default)]
struct PlaybackStats {
    fresh: bool,
    ram: Option<RamState>,
    usage: policy::Usage,
    /// The cache line, formatted when the numbers change rather than per frame.
    label: String,
}

pub struct App {
    cfg: storage::Settings,
    bins: Vec<Bin>,
    libraries: Vec<Library>,
    active_library: u64,
    playback: Arc<Playback>,
    /// Shared with the hotkey thread: a press picks and plays there, so the bag
    /// and the preloaded member live outside the UI.
    bins_registry: Arc<Bins>,
    engine: Arc<Engine>,
    hotkeys: HotkeyService,
    devices: Vec<DeviceInfo>,
    /// The Windows default render endpoint from the last enumeration; the Monitor
    /// fallback when the configured device is gone.
    default_device: Option<String>,
    device_ready: [bool; 2],
    tray_available: bool,
    hidden: bool,
    /// Set when the window is restored from the tray so the OS-minimize
    /// detector cannot re-hide it on the same or the next frame.
    restored_at: Instant,
    /// Previous frame's minimized state, so only a real minimize transition
    /// hides the window (a stale level signal used to undo every restore).
    was_minimized: bool,
    /// Last time the Win32 minimize fallback ran; it is throttled to 4 Hz.
    minimize_checked_at: Instant,
    /// Repaint interval chosen for this frame, for `--stats`.
    last_interval_ms: u32,
    quit: bool,
    search: String,
    /// Debounced, lower-cased needle the list is actually filtered by.
    filter_needle: String,
    /// When the text box last changed; None means the filter is current.
    search_pending: Option<Instant>,
    focus_search: bool,
    /// The board's multi-selection. A plain click collapses it to one sound.
    selection: Selection,
    /// Reused per-frame buffers for the board (see [`BoardScratch`]).
    board_scratch: BoardScratch,
    /// Newest last; the oldest entry falls off the front at `MAX_STATUS_ENTRIES`.
    statuses: VecDeque<StatusEntry>,
    show_log: bool,
    show_settings: bool,
    /// The rect the board (or the settings body) was painted into this frame.
    /// Modals centre on it, so one opened from Settings is not pulled left by
    /// the rail that is not on screen (B13).
    content_rect: Rect,
    /// The board's scroll viewport this frame. Drops and overlays are clipped to
    /// it, so releasing a drag over the sidebar or status bar is a cancel, not a
    /// reorder.
    board_view: Rect,
    capture: Option<CaptureState>,
    /// Global stop-all binding, parsed from settings.
    stop_all: Option<Hotkey>,
    renaming: Option<RenameState>,
    /// Open per-file trim dialog; its value is pending until OK.
    gaining: Option<GainState>,
    /// The bin whose inline drawer is open (its members are edited in place).
    open_bin: Option<u64>,
    deleting: Option<DeleteLibraryState>,
    /// A validated config bundle awaiting confirmation (A5).
    importing: Option<ImportState>,
    /// "Reset all settings" confirmation is open (A6).
    confirm_reset: bool,
    drag: Option<DragState>,
    /// A drag-select rectangle on the board, started on empty space.
    marquee: Option<Marquee>,
    card_rects: Vec<(u64, Rect)>,
    row_rects: Vec<(u64, Rect)>,
    /// Library tabs painted this frame, for the drag-to-tab hit test (B11).
    tab_rects: Vec<(u64, Rect)>,
    /// Background shell calls (Show in Explorer) report a failure here, so the
    /// frame never waits on a dead network share.
    explorer_tx: Sender<String>,
    explorer_rx: Receiver<String>,
    undo: Option<Undo>,
    last_dir: Option<PathBuf>,
    /// Next ids for new bins and new members. Two spaces, both seeded past
    /// everything on the board.
    next_bin_id: u64,
    next_member_id: u64,
    /// When the current page (tab / layout) started fading in.
    page_fade: Instant,
    /// When the settings modal was opened, used for the backdrop/rise tween.
    settings_opened: Instant,
    settings_was_open: bool,
    /// Previous `modal_open()` value, so opening a dialog can drop text focus.
    modal_was_open: bool,
    settings_tab: SettingsTab,
    settings_tab_fade: Instant,
    /// Theme ids/names for the Appearance dropdown; rebuilt only on reload.
    theme_choices: Vec<(String, String)>,
    playback_stats: PlaybackStats,
    dirty: bool,
    save_failed: bool,
    last_save: Instant,
    last_settings_json: String,
    last_libraries_json: String,
    /// `(playing, total)` the tray tooltip was last built for; the text is only
    /// formatted when this changes.
    last_tip: Option<(usize, usize)>,
    next_tip: Instant,
    meter_db: [f32; 2],
    meter_peak_db: [f32; 2],
    meter_peak_at: [Instant; 2],
    loop_state: LoopState,
    loop_missing: bool,
    loop_checked_at: Instant,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        loaded: storage::Loaded,
        open_settings: bool,
    ) -> Self {
        let storage::Loaded {
            settings,
            libraries: stored_libraries,
            warnings,
        } = loaded;
        let mut cfg = settings;

        // Motion preferences: user toggle AND the OS animation preference.
        anim::set_user(cfg.animate_ui);
        anim::set_os(anim::os_animations_enabled());

        let mut statuses = VecDeque::new();
        // Same cap/de-dup rule as `log()`: startup repeats collapse instead of
        // stacking, so the activity log reads the same however it was filled.
        let mut push_status = |kind: StatusKind, text: String| {
            record_status(&mut statuses, kind, text);
        };

        for warning in warnings {
            push_status(StatusKind::Warning, warning);
        }

        // Themes are read from config/themes/*.json before anything is drawn.
        for warning in theme::install(&cc.egui_ctx, &cfg.theme) {
            push_status(StatusKind::Warning, warning);
        }
        let theme_was_corrected = !theme::available()
            .iter()
            .any(|(id, _)| theme::same_id(id, &cfg.theme));
        if theme_was_corrected {
            // `install` already fell back (and logged why); just persist the id in use.
            cfg.theme = "graphite".to_string();
        }
        // Read once: the Appearance dropdown draws from this list every frame.
        let theme_choices = theme::available();

        // The stop-all binding is stored as a label string like every other
        // hotkey; a hand-edited file must not take the app down, and a blocked
        // chord is never allowed (F5).
        let stop_all = match cfg.stop_all_hotkey.as_deref().map(parse_bindable) {
            Some(Ok(hotkey)) => Some(hotkey),
            Some(Err(err)) => {
                push_status(
                    StatusKind::Warning,
                    format!("Stop-all hotkey is invalid: {err}"),
                );
                cfg.stop_all_hotkey = None;
                None
            }
            None => None,
        };
        let (libraries, bins, board_warnings) =
            build_board(&stored_libraries, cfg.preload_hotkey_sounds);
        for warning in board_warnings {
            push_status(StatusKind::Warning, warning);
        }

        let active_library = cfg.active_library;

        let engine = Arc::new(Engine::new(
            cfg.monitor_volume,
            if cfg.link_volumes {
                cfg.monitor_volume
            } else {
                cfg.cable_volume
            },
            cfg.master_gain_db,
        ));
        engine.set_loop_volume(cfg.loop_volume);
        engine.set_loop_outputs(cfg.loop_on_monitor, cfg.loop_on_cable);
        link_output_volumes(&mut cfg);
        let playback = Arc::new(Playback::new(engine.clone()));
        playback.set_caps(caps_from_settings(&cfg));

        register_members(&playback, &bins);

        let devices_result = wasapi::list_devices();
        let mut devices = Vec::new();
        let default_device = match devices_result {
            Ok(list) => {
                devices = list.devices;
                list.default_id
            }
            Err(err) => {
                push_status(
                    StatusKind::Error,
                    format!("Could not list audio devices: {err}"),
                );
                None
            }
        };

        // The one resolution rule: stored id -> friendly name -> Windows default
        // -> first device (Monitor), plus a "cable"/"virtual" device for Cable.
        let selection = resolve_outputs(&devices, default_device.as_deref(), &mut cfg);
        let (monitor, cable) = (selection.monitor, selection.cable);
        if let Some(note) = selection.note {
            push_status(StatusKind::Info, note);
        }

        if devices.is_empty() {
            push_status(
                StatusKind::Warning,
                "No audio output devices were found. Plug one in and press Refresh.".into(),
            );
        }

        engine.set_routes(
            monitor.clone().map(|d| DeviceRoute {
                id: d.id,
                name: d.name,
            }),
            cable.clone().map(|d| DeviceRoute {
                id: d.id,
                name: d.name,
            }),
        );

        let icon_rgba = icon::decode_png(include_bytes!("../assets/icon.png"))
            .unwrap_or_else(|_| (vec![0, 0, 0, 255], 1, 1));
        let tray_icon = icon::resize_rgba(&icon_rgba.0, icon_rgba.1, icon_rgba.2, 32);
        // The pick must be reachable from the hook thread, exactly like playback.
        let bins_registry = Arc::new(Bins::new(playback.clone()));
        let hotkeys = HotkeyService::start(
            tray_icon,
            32,
            format!("{APP_NAME} - {} bins", bins.len()),
            playback.clone(),
            bins_registry.clone(),
            cc.egui_ctx.clone(),
        );

        let (explorer_tx, explorer_rx) = unbounded();
        let mut app = Self {
            cfg,
            bins,
            libraries,
            active_library,
            playback,
            bins_registry,
            engine,
            hotkeys,
            devices,
            default_device,
            device_ready: [false, false],
            tray_available: false,
            hidden: false,
            restored_at: since(10),
            was_minimized: false,
            minimize_checked_at: since(10),
            last_interval_ms: 0,
            quit: false,
            search: String::new(),
            filter_needle: String::new(),
            search_pending: None,
            focus_search: false,
            selection: Selection::default(),
            board_scratch: BoardScratch::default(),
            statuses,
            show_log: false,
            show_settings: open_settings,
            content_rect: Rect::ZERO,
            board_view: Rect::NOTHING,
            capture: None,
            stop_all,
            renaming: None,
            gaining: None,
            open_bin: None,
            deleting: None,
            importing: None,
            confirm_reset: false,
            drag: None,
            marquee: None,
            card_rects: Vec::new(),
            row_rects: Vec::new(),
            tab_rects: Vec::new(),
            explorer_tx,
            explorer_rx,
            undo: None,
            last_dir: None,
            next_bin_id: 1,
            next_member_id: 1,
            // Starts long finished so the first frame is fully opaque.
            page_fade: since(10),
            settings_opened: since(10),
            settings_was_open: false,
            modal_was_open: false,
            settings_tab: SettingsTab::Playback,
            settings_tab_fade: since(10),
            theme_choices,
            playback_stats: PlaybackStats::default(),
            dirty: theme_was_corrected,
            save_failed: false,
            last_save: Instant::now(),
            last_settings_json: String::new(),
            last_libraries_json: String::new(),
            last_tip: None,
            next_tip: Instant::now(),
            meter_db: [METER_FLOOR_DB; 2],
            meter_peak_db: [METER_FLOOR_DB; 2],
            meter_peak_at: [Instant::now(); 2],
            loop_state: LoopState::Idle,
            loop_missing: false,
            loop_checked_at: since(10),
        };

        // Fingerprints so a slider move never rewrites the library file.
        app.last_settings_json = storage::serialize_settings(&app.cfg).unwrap_or_default();
        let libraries = app.storage_libraries();
        app.last_libraries_json = storage::serialize_libraries(&libraries).unwrap_or_default();
        app.next_bin_id = app.bins.iter().map(|bin| bin.id).max().unwrap_or(0) + 1;
        app.next_member_id = app
            .bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .map(|member| member.id)
            .max()
            .unwrap_or(0)
            + 1;

        app.sync_active_library();
        app.log(StatusKind::Info, "Ready");
        app
    }

    // ---------------------------------------------------------------------
    // Events
    // ---------------------------------------------------------------------

    fn poll_events(&mut self, ctx: &egui::Context) {
        for event in self.playback.poll_events() {
            // Every load/refusal/eviction changes what the Playback page reports.
            self.invalidate_playback_stats();
            match event {
                PlaybackEvent::Loaded {
                    id,
                    duration,
                    bytes,
                    verbose,
                } => {
                    if verbose {
                        let label = self.owner_name(id);
                        self.log(
                            StatusKind::Success,
                            format!(
                                "Loaded \"{label}\" ({}, {})",
                                format_bytes(bytes),
                                format_duration(duration)
                            ),
                        );
                    }
                }
                PlaybackEvent::Failed {
                    id,
                    message,
                    missing,
                } => {
                    let label = self.owner_name(id);
                    let text = if missing {
                        format!("File missing for \"{label}\": {message}")
                    } else {
                        format!("Could not load \"{label}\": {message}")
                    };
                    self.log(StatusKind::Error, text);
                    if missing {
                        // The bag must stop offering a file that is gone.
                        if let Some(bin) = self.bin_of_member(id) {
                            let bin_id = bin.id;
                            self.bins_registry.mark_missing(bin_id, id);
                        }
                    }
                }
                PlaybackEvent::Refused { id, reason } => {
                    let label = self.owner_name(id);
                    // `Sound::ram` is the user's stored preference and the card
                    // already shows the refusal (`ram_chip`); flipping it here
                    // would silently rewrite the setting.
                    // The refusal owns its wording (`policy::Refusal::message`);
                    // the board only supplies the name the user knows.
                    self.log(StatusKind::Warning, reason.message(&label));
                }
                PlaybackEvent::Warning(message) => {
                    self.log(StatusKind::Warning, message);
                }
            }
            ctx.request_repaint();
        }

        for event in self.engine.poll_events() {
            match event {
                AudioEvent::DeviceStarted { slot, .. } => {
                    self.device_ready[slot.index()] = true;
                    ctx.request_repaint();
                }
                AudioEvent::DeviceError {
                    slot,
                    name,
                    message,
                } => {
                    self.device_ready[slot.index()] = false;
                    self.log(
                        StatusKind::Error,
                        format!("{} device \"{name}\" failed: {message}", slot.label()),
                    );
                }
                AudioEvent::Warning(message) => {
                    self.log(StatusKind::Warning, message);
                }
                AudioEvent::Stopped { slot, .. } => {
                    if self.device_ready[slot.index()] {
                        self.log(
                            StatusKind::Warning,
                            format!("{} device stopped", slot.label()),
                        );
                    }
                    self.device_ready[slot.index()] = false;
                }
            }
            ctx.request_repaint();
        }

        while let Some(event) = self.hotkeys.try_recv() {
            match event {
                ServiceEvent::StopAll => {
                    // Audio has already stopped on the hotkey thread; this is
                    // only the visible acknowledgement.
                    self.log(StatusKind::Info, "Stopped all sounds");
                    ctx.request_repaint();
                }
                ServiceEvent::Pressed(_id) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[hotkey] pressed bin {_id}");
                    // The pick and its flash arrive on the bin event channel, for
                    // clicks and hotkeys alike; this only wakes the frame.
                    ctx.request_repaint();
                }
                ServiceEvent::Tray(command) => {
                    self.handle_tray(command, ctx);
                }
                ServiceEvent::Show => {
                    // A second launch asked for the window (ENV-5). This is the
                    // only path that also clears `hidden` and re-adds the tab.
                    self.show_from_tray(ctx);
                }
                ServiceEvent::TrayReady(ok) => {
                    self.tray_available = ok;
                    if !ok {
                        self.log(
                            StatusKind::Warning,
                            "System tray unavailable; minimizing to the tray is off.",
                        );
                    }
                }
                ServiceEvent::Fatal(message) => {
                    self.log(StatusKind::Error, format!("Background services: {message}"));
                }
            }
        }

        // A background shell call (Show in Explorer) that failed: the frame
        // never waited for it, so this is where it gets its log line.
        while let Ok(message) = self.explorer_rx.try_recv() {
            self.log(StatusKind::Warning, message);
            ctx.request_repaint();
        }

        // The pick registry reports every trigger here, whichever thread made it.
        while let Some(event) = self.bins_registry.try_recv() {
            match event {
                BinEvent::Played { bin, member } => {
                    if let Some(entry) = self.bins.iter_mut().find(|entry| entry.id == bin) {
                        entry.flash_until = Some(Instant::now() + Duration::from_millis(420));
                        entry.playing_member = Some(member);
                        entry.played_at = Some(Instant::now());
                    }
                    ctx.request_repaint();
                }
                BinEvent::Empty { bin } => {
                    let label = self.bin_name(bin);
                    self.log(
                        StatusKind::Warning,
                        format!("\"{label}\" has no available sounds"),
                    );
                }
            }
        }
    }

    fn handle_tray(&mut self, command: TrayCommand, ctx: &egui::Context) {
        match command {
            TrayCommand::Toggle => {
                if self.hidden || main_window_minimized() {
                    self.show_from_tray(ctx);
                } else {
                    self.hide_to_tray(ctx);
                }
            }
            TrayCommand::StopAll => {
                self.engine.stop_all();
                self.log(StatusKind::Info, "Stopped all sounds");
                ctx.request_repaint();
            }
            TrayCommand::Quit => {
                self.quit = true;
                self.save_now();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn show_from_tray(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        self.restored_at = Instant::now();
        self.was_minimized = false;
        self.meter_db = [METER_FLOOR_DB; 2];
        self.meter_peak_db = [METER_FLOOR_DB; 2];
        crate::hotkeys::set_taskbar_tab(true);
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        // Viewport commands are applied after this frame, and winit can keep
        // reporting the window as minimized in the meantime. Restore it with
        // Win32 directly so the next frame sees a visible, unminimized window.
        crate::hotkeys::focus_main_window();
        ctx.request_repaint();
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.quit = true;
            self.save_now();
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.save_now();
        self.hidden = true;
        // Minimize instead of hiding: winit stops delivering paint events to a
        // hidden HWND, which leaves eframe spinning in `ControlFlow::Poll` at a
        // full core and freezes every tray/UI event. A minimized window keeps
        // receiving frames, so events still flow and the idle timer applies.
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        crate::hotkeys::set_taskbar_tab(false);
        self.log(StatusKind::Info, "Minimized to tray - hotkeys still work");
    }

    /// Hides to the tray only when the window actually becomes minimized.
    ///
    /// A level check is wrong here: after a restore winit can still report
    /// `minimized = true` for a frame, so the old code hid the window again
    /// immediately and the tray icon appeared dead.
    fn handle_os_minimize(&mut self, ctx: &egui::Context) {
        let mut minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));

        // Fallback for the custom title bar, where winit may miss the OS
        // minimize. EnumWindows is not free, so this runs at most 4x/second.
        let now = Instant::now();
        if !minimized
            && !self.hidden
            && self.cfg.minimize_to_tray
            && self.tray_available
            && now.duration_since(self.minimize_checked_at) > Duration::from_millis(250)
        {
            self.minimize_checked_at = now;
            minimized = main_window_minimized();
        }

        let became_minimized = minimized && !self.was_minimized;
        self.was_minimized = minimized;

        if became_minimized
            && !self.hidden
            && self.cfg.minimize_to_tray
            && self.tray_available
            && self.restored_at.elapsed() > Duration::from_millis(400)
        {
            self.hide_to_tray(ctx);
        }
    }

    // ---------------------------------------------------------------------
    // Commands
    // ---------------------------------------------------------------------

    fn handle_actions(&mut self, actions: &mut Vec<Action>, ctx: &egui::Context) {
        // An empty list means nothing changed. Requesting a frame here is what
        // kept the board at 60 fps (and a hidden window at 100% of a core).
        if actions.is_empty() {
            return;
        }
        for action in actions.drain(..) {
            match action {
                Action::Play(id) => self.play_bin(id),
                Action::Select(id, mode) => self.select_bin(id, mode),
                Action::Stop(id) => self.stop_bin(id),
                Action::Remove(id) => self.remove_bins(&[id]),
                Action::RemoveSelected => {
                    let ids = self.selection.ids.clone();
                    self.remove_bins(&ids);
                }
                Action::GroupSelected => {
                    let ids = self.selection.ids.clone();
                    self.group_bins(&ids);
                }
                Action::Rename(id) => {
                    if let Some(bin) = self.bins.iter().find(|bin| bin.id == id) {
                        self.renaming = Some(RenameState {
                            target: RenameTarget::Bin(id),
                            buffer: bin.name.clone(),
                            focus: true,
                        });
                    }
                }
                Action::SetHotkey(id) => {
                    if let Some(bin) = self.bins.iter().find(|bin| bin.id == id) {
                        self.capture = Some(CaptureState {
                            target: CaptureTarget::Bin(id),
                            current: bin.hotkey,
                        });
                    }
                }
                Action::ClearHotkey(id) => {
                    if self.clear_bin_hotkey(id).is_some() {
                        self.sync_active_library();
                        self.mark_dirty();
                    }
                }
                Action::ToggleRam(id) => self.toggle_bin_ram(id),
                Action::EditBin(id) => {
                    self.open_bin = Some(id);
                }
                Action::ToggleBinDrawer(id) => {
                    self.open_bin = if self.open_bin == Some(id) {
                        None
                    } else {
                        Some(id)
                    };
                }
                Action::AddSoundsToBin(id) => self.add_sounds_to_bin(id),
                Action::RemoveMember { bin, member } => self.remove_member(bin, member),
                Action::AuditionMember(id) => {
                    // Auditioning is a plain play: the bag, the last pick and the
                    // arm all stay where the user left them.
                    self.playback.play(id);
                }
                Action::ToggleMemberRam { bin, member } => {
                    self.toggle_member_ram(bin, member);
                }
                Action::MoveBin(id, library_id) => {
                    self.move_bins_to_library(&[id], library_id);
                }
                Action::MoveSelected(library_id) => {
                    let ids = self.selection.ids.clone();
                    self.move_bins_to_library(&ids, library_id);
                }
                Action::Reload(id) => {
                    self.playback.reload(id, true);
                }
                Action::Locate(id) => self.locate_member(id),
                Action::ShowInExplorer(id) => {
                    if let Some((name, path)) = self.member_name_path(id) {
                        self.show_in_explorer(name, path);
                    }
                }
                Action::Volume(id, volume) => self.set_member_volume(id, volume),
                Action::SetGain(id) => {
                    if let Some(member) = self.member(id) {
                        self.gaining = Some(GainState::new(id, member.gain_db));
                    }
                }
                Action::DragStart { id, size } => {
                    if self.search.trim().is_empty() {
                        if let Some(bin) = self.bins.iter().find(|bin| bin.id == id) {
                            // Dragging a selected card drags the whole selection;
                            // dragging another card picks it first.
                            if !self.selection.contains(id) {
                                self.selection.set_single(id);
                            }
                            let ids = self.selection.ids.clone();
                            self.drag = Some(DragState {
                                ids,
                                bin_id: id,
                                size,
                                name: bin.name.clone(),
                                hotkey: bin.hotkey.map(|h| h.label()).unwrap_or_default(),
                            });
                        }
                    }
                }
                Action::DragStop => {
                    if let Some(drag) = self.drag.take() {
                        let pointer = ctx.input(|i| i.pointer.interact_pos());
                        if let Some(pointer) = pointer {
                            let alt = ctx.input(|input| input.modifiers.alt);
                            let layout = match self.cfg.layout {
                                SoundLayout::Grid => ItemLayout::Grid,
                                SoundLayout::List => ItemLayout::List,
                            };
                            // Rects carry ids, so a list that shifted since the
                            // drag started still resolves to the right bin.
                            match drop_landing(
                                &self.tab_rects,
                                &self.card_rects,
                                &self.row_rects,
                                pointer,
                                alt,
                                layout,
                                self.board_view,
                            ) {
                                // A tab is the context menu's "Move to" (B11).
                                Some(DropLanding::Library(library_id)) => {
                                    self.move_bins_to_library(&drag.ids, library_id);
                                }
                                Some(DropLanding::Merge(target)) => {
                                    // Dropping a block on one of its own cards
                                    // changes nothing.
                                    if !drag.ids.contains(&target) {
                                        self.merge_bins_into(target, &drag.ids);
                                    }
                                }
                                Some(DropLanding::Insert { target, side }) => {
                                    self.reorder_bins(&drag.ids, target, side);
                                }
                                None => {}
                            }
                        }
                    }
                }
            }
        }
        ctx.request_repaint();
    }

    /// The one write path for a member's trim: clamp, hand the new product to a
    /// sounding voice, schedule the save. The dialog only supplies a dB value —
    /// the conversion stays in `engine::effective_gain` (FR-5.3.17).
    fn set_member_gain(&mut self, id: u64, gain_db: f32) {
        let Some(member) = self.member_mut(id) else {
            return;
        };
        member.gain_db = clamp_gain_db(gain_db);
        let gain_db = member.gain_db;
        // Same live path as a volume move: a sounding voice takes the new
        // product immediately.
        self.playback.set_gain(id, gain_db);
        self.mark_dirty();
    }

    /// The one write path for a member's level, shared by the card's volume bar
    /// and the bin editor.
    fn set_member_volume(&mut self, id: u64, volume: f32) {
        let Some(member) = self.member_mut(id) else {
            return;
        };
        member.volume = volume.clamp(0.0, 1.0);
        let volume = member.volume;
        self.playback.set_volume(id, volume);
        self.mark_dirty();
    }

    /// Hands one sound to Explorer, on a worker: resolving the shell item can
    /// stall on a dead network share and the frame never waits for it (B3).
    fn show_in_explorer(&self, name: String, path: PathBuf) {
        self.spawn_shell_call(format!("Show \"{name}\" in Explorer"), move || {
            shell_show_in_explorer(&path)
        });
    }

    /// Opens a folder in Explorer on a worker, for the same reason.
    fn open_folder_in_explorer(&self, path: PathBuf) {
        let label = format!("Open {}", path.display());
        self.spawn_shell_call(label, move || shell_open_folder(&path));
    }

    /// Runs one shell call off the UI thread. A failure comes back through the
    /// log channel; nothing is reported from the worker itself.
    fn spawn_shell_call(
        &self,
        label: String,
        job: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        let tx = self.explorer_tx.clone();
        let fail_tx = self.explorer_tx.clone();
        let fail_label = label.clone();
        let spawned = std::thread::Builder::new()
            .name("sounddeck-shell".to_string())
            .spawn(move || {
                if let Err(message) = job() {
                    // Only fails once the app is gone: nobody left to tell.
                    let _ = tx.send(format!("{label}: {message}"));
                }
            });
        if let Err(err) = spawned {
            let _ = fail_tx.send(format!("{fail_label}: {err}"));
        }
    }

    fn play_bin(&mut self, id: u64) {
        self.selection.set_single(id);
        self.trigger_bin(id);
    }

    /// The play half of `play_bin`, for a trigger that must leave the selection
    /// alone (Space plays the focused bin without collapsing a multi-selection).
    fn play_bin_focused(&mut self, id: u64) {
        self.trigger_bin(id);
    }

    /// One trigger path for clicks and Space. The registry owns the pick, the
    /// play and the preload; its event flashes the card and records the member
    /// the next time the frame polls.
    fn trigger_bin(&mut self, id: u64) {
        self.bins_registry.play(id);
    }

    /// Stop whichever member of the bin is sounding. A card's Stop is a bin
    /// action even though the voice belongs to one file.
    fn stop_bin(&mut self, id: u64) {
        let Some(bin) = self.bins.iter().find(|bin| bin.id == id) else {
            return;
        };
        match bin.playing_member {
            Some(member) => self.playback.stop_sound(member),
            // No recorded pick (a restart, an import): stop every member, which
            // is still the one sounding because playback is exclusive.
            None => {
                for member in &bin.members {
                    self.playback.stop_sound(member.id);
                }
            }
        }
    }

    /// Ctrl/Shift+click: change the selection without playing.
    fn select_bin(&mut self, id: u64, mode: SelectMode) {
        match mode {
            SelectMode::Single => self.selection.set_single(id),
            SelectMode::Toggle => self.selection.toggle(id),
            SelectMode::Range => {
                // The range follows what the user can see: the filtered list.
                let order: Vec<u64> = self
                    .board_scratch
                    .filtered
                    .iter()
                    .filter_map(|index| self.bins.get(*index))
                    .map(|bin| bin.id)
                    .collect();
                self.selection.select_range(&order, id);
            }
        }
    }

    /// Remove one or more bins as one undoable batch (files stay on disk).
    fn remove_bins(&mut self, ids: &[u64]) {
        let mut indices: Vec<usize> = self
            .bins
            .iter()
            .enumerate()
            .filter(|(_, bin)| ids.contains(&bin.id))
            .map(|(index, _)| index)
            .collect();
        if indices.is_empty() {
            return;
        }
        indices.sort_unstable();

        let mut removed: Vec<(Bin, usize)> = Vec::with_capacity(indices.len());
        // Remove from the highest index down, so earlier indices stay valid.
        for &index in indices.iter().rev() {
            let bin = self.bins.remove(index);
            for member in &bin.members {
                self.playback.remove(member.id);
            }
            removed.push((bin, index));
        }
        // The undo record is ascending by original index.
        removed.reverse();
        let bins = removed.len();
        let members: usize = removed.iter().map(|(bin, _)| bin.members.len()).sum();
        let label = if bins == 1 {
            format!(
                "\"{}\" ({} sound{})",
                removed[0].0.name,
                members,
                if members == 1 { "" } else { "s" }
            )
        } else {
            format!("{bins} bins ({members} sounds)")
        };

        self.selection.remove_ids(ids);
        self.undo = Some(Undo::DeleteBins { bins: removed });
        self.sync_active_library();
        self.mark_dirty();
        self.log(
            StatusKind::Warning,
            format!("Deleted {label} - Ctrl+Z to undo"),
        );
    }

    fn undo_remove(&mut self) {
        let Some(undo) = self.undo.take() else {
            self.log(StatusKind::Info, "Nothing to undo");
            return;
        };
        match undo {
            Undo::DeleteBins { bins } => {
                let ids = restore_bins(&mut self.bins, &self.playback, bins);
                if let Some(first) = ids.first() {
                    self.selection.set_single(*first);
                }
                self.sync_active_library();
                self.mark_dirty();
                if ids.len() == 1 {
                    self.log(
                        StatusKind::Success,
                        format!("Restored \"{}\"", self.bin_name(ids[0])),
                    );
                } else {
                    self.log(StatusKind::Success, format!("Restored {} bins", ids.len()));
                }
            }
            Undo::RemoveMember {
                bin_id,
                member,
                index,
            } => {
                let Some(bin) = self.bins.iter_mut().find(|bin| bin.id == bin_id) else {
                    return;
                };
                let index = index.min(bin.members.len());
                let name = member.name.clone();
                let bin_name = bin.name.clone();
                self.playback.register(
                    member.id,
                    member.path.clone(),
                    member.volume,
                    member.gain_db,
                );
                bin.members.insert(index, member);
                bin.refresh_labels();
                self.selection.set_single(bin_id);
                self.sync_active_library();
                self.mark_dirty();
                self.log(
                    StatusKind::Success,
                    format!("Restored \"{name}\" to \"{bin_name}\""),
                );
            }
            Undo::Merge {
                target_id,
                sources,
                borrowed_hotkey,
            } => self.undo_merge(target_id, sources, borrowed_hotkey),
            Undo::Group {
                new_bin_id,
                sources,
            } => self.undo_group(new_bin_id, sources),
        }
    }

    /// One Ctrl+Z after a merge: drop the members the target gained, put every
    /// source bin back at its old index, and give back a chord the target only
    /// borrowed.
    fn undo_merge(
        &mut self,
        target_id: u64,
        sources: Vec<UndoSource>,
        borrowed_hotkey: Option<Hotkey>,
    ) {
        let Some(target) = self.bins.iter_mut().find(|bin| bin.id == target_id) else {
            return;
        };
        if let Some(borrowed) = borrowed_hotkey {
            if target.hotkey == Some(borrowed) {
                target.hotkey = None;
                target.refresh_hotkey_label();
            }
        }
        for source in &sources {
            for id in &source.contributed {
                target.members.retain(|member| member.id != *id);
            }
        }
        target.refresh_labels();

        let mut sources = sources;
        sources.sort_by_key(|source| source.index);
        let mut ids = Vec::new();
        for source in sources {
            let index = source.index.min(self.bins.len());
            let id = source.bin.id;
            for member in &source.bin.members {
                self.playback.register(
                    member.id,
                    member.path.clone(),
                    member.volume,
                    member.gain_db,
                );
            }
            self.bins.insert(index, source.bin);
            ids.push(id);
        }
        if let Some(first) = ids.first() {
            self.selection.set_single(*first);
        }
        self.sync_active_library();
        self.mark_dirty();
        self.log(
            StatusKind::Success,
            format!("Merge undone - restored {} bin(s)", ids.len()),
        );
    }

    /// One Ctrl+Z after a group: the grouped bin disappears and its sources come
    /// back where they were.
    fn undo_group(&mut self, new_bin_id: u64, sources: Vec<(Bin, usize)>) {
        if let Some(index) = self.bins.iter().position(|bin| bin.id == new_bin_id) {
            self.bins.remove(index);
        }
        let mut sources = sources;
        sources.sort_by_key(|(_, index)| *index);
        let mut ids = Vec::new();
        for (bin, index) in sources {
            let index = index.min(self.bins.len());
            let id = bin.id;
            for member in &bin.members {
                self.playback.register(
                    member.id,
                    member.path.clone(),
                    member.volume,
                    member.gain_db,
                );
            }
            self.bins.insert(index, bin);
            ids.push(id);
        }
        if let Some(first) = ids.first() {
            self.selection.set_single(*first);
        }
        self.sync_active_library();
        self.mark_dirty();
        self.log(
            StatusKind::Success,
            format!("Grouping undone - restored {} bins", ids.len()),
        );
    }

    fn add_sounds_to_bin(&mut self, bin_id: u64) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Audio files", SUPPORTED_EXTENSIONS)
            .add_filter("All files", &["*"])
            .set_title("Add sounds to this bin");
        if let Some(dir) = self.last_dir.clone() {
            dialog = dialog.set_directory(dir);
        } else if let Some(bin) = self.bins.iter().find(|bin| bin.id == bin_id) {
            if let Some(parent) = bin.members.first().and_then(|member| member.path.parent()) {
                dialog = dialog.set_directory(parent);
            }
        }
        let Some(files) = dialog.pick_files() else {
            return;
        };
        if let Some(parent) = files.first().and_then(|path| path.parent()) {
            self.last_dir = Some(parent.to_path_buf());
        }
        self.append_files_to_bin(bin_id, files);
    }

    /// Append supported files (or one folder level) to an existing bin, skipping
    /// anything already on the board.
    fn append_files_to_bin(&mut self, bin_id: u64, paths: Vec<PathBuf>) {
        if paths.is_empty() || !self.bins.iter().any(|bin| bin.id == bin_id) {
            return;
        }
        let mut expanded: Vec<PathBuf> = Vec::new();
        for path in paths {
            if path.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&path) {
                    for entry in entries.flatten() {
                        let candidate = entry.path();
                        if candidate.is_file() && is_supported_file(&candidate) {
                            expanded.push(candidate);
                        }
                    }
                }
            } else {
                expanded.push(path);
            }
        }

        let mut claimed: HashSet<String> = self
            .bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .map(|member| canonical_key(&member.path))
            .collect();
        let mut next_member = free_member_id(&self.bins, self.next_member_id);
        let mut added = 0usize;
        let mut skipped = 0usize;
        let mut unsupported = 0usize;

        for path in expanded {
            if !path.is_file() || !is_supported_file(&path) {
                unsupported += 1;
                continue;
            }
            if !claim_unique(&mut claimed, &path) {
                skipped += 1;
                continue;
            }
            let id = next_member;
            next_member += 1;
            let name = display_name(&path);
            self.playback.register(id, path.clone(), 1.0, 0.0);
            if let Some(bin) = self.bins.iter_mut().find(|bin| bin.id == bin_id) {
                bin.members.push(Sound {
                    id,
                    name,
                    path,
                    volume: 1.0,
                    gain_db: 0.0,
                    ram: false,
                    path_label: String::new(),
                });
                bin.refresh_labels();
            }
            added += 1;
        }

        if added > 0 {
            self.next_member_id = next_member;
            self.undo = None;
            self.sync_active_library();
            self.mark_dirty();
            let label = self.bin_name(bin_id);
            self.log(
                StatusKind::Success,
                format!(
                    "Added {added} sound{} to \"{label}\"{}{}",
                    if added == 1 { "" } else { "s" },
                    if skipped > 0 {
                        format!(" - skipped {skipped} duplicate(s)")
                    } else {
                        String::new()
                    },
                    if unsupported > 0 {
                        format!(" - ignored {unsupported} unsupported file(s)")
                    } else {
                        String::new()
                    }
                ),
            );
        } else if skipped > 0 {
            self.log(
                StatusKind::Warning,
                format!("Already in your library ({skipped} duplicate(s))"),
            );
        } else if unsupported > 0 {
            self.log(
                StatusKind::Error,
                format!("No supported audio files found ({unsupported} ignored)"),
            );
        }
    }

    /// Remove one file from a bin. The bin is its only home, so the member leaves
    /// the board; the last member takes the bin and its hotkey with it.
    fn remove_member(&mut self, bin_id: u64, member_id: u64) {
        let Some(bin_index) = self.bins.iter().position(|bin| bin.id == bin_id) else {
            return;
        };
        let Some(member_index) = self
            .bins
            .get(bin_index)
            .and_then(|bin| bin.members.iter().position(|member| member.id == member_id))
        else {
            return;
        };
        let member = self.bins[bin_index].members.remove(member_index);
        self.playback.remove(member.id);

        if self.bins[bin_index].members.is_empty() {
            let bin = self.bins.remove(bin_index);
            let name = bin.name.clone();
            self.undo = Some(Undo::DeleteBins {
                bins: vec![(bin, bin_index)],
            });
            self.open_bin = None;
            self.log(
                StatusKind::Warning,
                format!("Deleted \"{name}\" - its last sound was removed"),
            );
        } else {
            let bin_name = self.bins[bin_index].name.clone();
            self.bins[bin_index].refresh_labels();
            self.undo = Some(Undo::RemoveMember {
                bin_id,
                member: member.clone(),
                index: member_index,
            });
            self.log(
                StatusKind::Info,
                format!("Removed \"{}\" from \"{bin_name}\"", member.name),
            );
        }
        self.sync_active_library();
        self.mark_dirty();
    }

    /// Flip one member's preload flag from the editor. Only the armed member is a
    /// fresh attempt (it may retry a refusal); the rest only change the flag.
    fn toggle_member_ram(&mut self, bin_id: u64, member_id: u64) {
        let active = self.active_library;
        let armed = self
            .bins_registry
            .snapshot()
            .get(&bin_id)
            .and_then(|runtime| runtime.armed);
        let (on, is_armed) = {
            let Some(bin) = self.bins.iter_mut().find(|bin| bin.id == bin_id) else {
                return;
            };
            if !ram_eligible(bin, active) {
                return;
            }
            let Some(member) = bin.members.iter_mut().find(|member| member.id == member_id) else {
                return;
            };
            member.ram = !member.ram;
            (member.ram, armed == Some(member_id))
        };
        if on && is_armed {
            self.playback.set_retain(member_id, true);
        }
        self.mark_dirty();
        self.refresh_bins();
    }

    fn open_file_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Audio files", SUPPORTED_EXTENSIONS)
            .add_filter("All files", &["*"])
            .set_title("Add sounds to SoundDeck");
        if let Some(dir) = self.last_dir.clone() {
            dialog = dialog.set_directory(dir);
        } else if let Some(bin) = self.bins.last() {
            if let Some(parent) = bin.members.first().and_then(|member| member.path.parent()) {
                dialog = dialog.set_directory(parent);
            }
        }
        if let Some(files) = dialog.pick_files() {
            if let Some(parent) = files.first().and_then(|p| p.parent()) {
                self.last_dir = Some(parent.to_path_buf());
            }
            self.add_files(files);
        }
    }

    // ---------------------------------------------------------------------
    // Loop track
    // ---------------------------------------------------------------------

    /// Re-check the loop file at most every two seconds. A cheap metadata call,
    /// enough to notice a file appearing or disappearing between actions.
    fn refresh_loop_missing(&mut self, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.loop_checked_at) < Duration::from_secs(2) {
            return;
        }
        self.loop_checked_at = now;
        self.loop_missing = self.cfg.loop_enabled
            && self
                .cfg
                .loop_path
                .as_deref()
                .map(|path| !model::resolve_path(path).is_file())
                .unwrap_or(false);
    }

    fn pick_loop_file(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Audio files", SUPPORTED_EXTENSIONS)
            .add_filter("All files", &["*"])
            .set_title("Choose a looping track");
        if let Some(stored) = self.cfg.loop_path.as_deref() {
            let current = model::resolve_path(stored);
            if let Some(parent) = current.parent().filter(|parent| parent.exists()) {
                dialog = dialog.set_directory(parent);
            }
        } else if let Some(dir) = self.last_dir.clone() {
            dialog = dialog.set_directory(dir);
        }

        let Some(path) = dialog.pick_file() else {
            return;
        };
        if let Some(parent) = path.parent() {
            self.last_dir = Some(parent.to_path_buf());
        }

        let stored = model::portable_path(&path);
        if self.cfg.loop_path.as_deref() == Some(stored.as_str()) {
            return;
        }
        let was_active = self.loop_state.is_active();
        let name = display_name(&path);
        self.cfg.loop_path = Some(stored);
        self.mark_dirty();
        self.loop_missing = false;
        self.loop_checked_at = since(10);

        if was_active {
            match self.engine.start_loop(path) {
                Ok(()) => self.log(StatusKind::Info, format!("Loop track: {name}")),
                Err(err) => self.log(StatusKind::Error, format!("Loop track: {err}")),
            }
        }
        self.loop_state = self.engine.loop_state();
        self.refresh_loop_missing(true);
    }

    fn toggle_loop(&mut self) {
        if self.loop_state.is_active() {
            self.engine.stop_loop();
            self.loop_state = LoopState::Idle;
            self.log(StatusKind::Info, "Loop track stopped");
            return;
        }

        let Some(stored) = self.cfg.loop_path.clone() else {
            return;
        };
        let path = model::resolve_path(&stored);
        let name = display_name(&path);
        match self.engine.start_loop(path) {
            Ok(()) => {
                self.loop_state = self.engine.loop_state();
                self.log(StatusKind::Info, format!("Loop track: {name}"));
            }
            Err(err) => {
                self.log(StatusKind::Error, format!("Loop track: {err}"));
            }
        }
        self.refresh_loop_missing(true);
    }

    fn set_loop_volume(&mut self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        if (self.cfg.loop_volume - volume).abs() < 1e-4 {
            return;
        }
        self.cfg.loop_volume = volume;
        self.engine.set_loop_volume(volume);
        self.mark_dirty();
    }

    fn locate_member(&mut self, id: u64) {
        let Some(member) = self.member(id) else {
            return;
        };
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Audio files", SUPPORTED_EXTENSIONS)
            .set_title("Locate sound file");
        if let Some(parent) = member.path.parent() {
            if parent.exists() {
                dialog = dialog.set_directory(parent);
            }
        }
        if let Some(path) = dialog.pick_file() {
            self.relink_member(id, path);
        }
    }

    fn relink_member(&mut self, id: u64, path: PathBuf) {
        if !is_supported_file(&path) {
            self.log(
                StatusKind::Error,
                format!("Unsupported audio file: {}", path.display()),
            );
            return;
        }
        // A relink is still a board-wide claim: the same file may not appear in
        // two bins.
        if self.path_claimed_except(id, &path) {
            self.log(
                StatusKind::Warning,
                format!("{} is already on the board", storage::io::file_label(&path)),
            );
            return;
        }
        let name = display_name(&path);
        if let Some(bin) = self
            .bins
            .iter_mut()
            .find(|bin| bin.members.iter().any(|member| member.id == id))
        {
            if let Some(member) = bin.members.iter_mut().find(|member| member.id == id) {
                member.path = path.clone();
                member.name = name.clone();
                member.refresh_labels();
            }
            bin.refresh_labels();
        }
        self.playback.set_path(id, path.clone(), true);
        // The file may have come back: let the registry see it as present.
        self.refresh_bins();
        self.mark_dirty();
        self.log(
            StatusKind::Success,
            format!("\"{name}\" linked to {}", path.display()),
        );
    }

    fn add_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let mut added = 0usize;
        let mut skipped = 0usize;
        let mut unsupported = 0usize;
        let mut last_id = None;

        let mut expanded: Vec<PathBuf> = Vec::new();
        for path in paths {
            if path.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&path) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file() && is_supported_file(&p) {
                            expanded.push(p);
                        }
                    }
                }
            } else {
                expanded.push(path);
            }
        }

        // One canonical key per file already on the board, then one per
        // candidate: the naive loop re-canonicalized every existing path once
        // per dropped file, which is O(files x library) syscalls.
        let mut claimed: HashSet<String> = self
            .bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .map(|member| canonical_key(&member.path))
            .collect();
        // One running id counter for the whole batch instead of a full scan per
        // file; each new file becomes its own one-file bin.
        let mut next_bin = free_bin_id(&self.bins, self.next_bin_id);
        let mut next_member = free_member_id(&self.bins, self.next_member_id);

        for path in expanded {
            if !path.is_file() || !is_supported_file(&path) {
                unsupported += 1;
                continue;
            }
            if !claim_unique(&mut claimed, &path) {
                skipped += 1;
                continue;
            }

            let bin_id = next_bin;
            next_bin += 1;
            let member_id = next_member;
            next_member += 1;
            let name = display_name(&path);
            let member = Sound {
                id: member_id,
                name: name.clone(),
                path: path.clone(),
                volume: 1.0,
                gain_db: 0.0,
                ram: false,
                path_label: path.display().to_string(),
            };
            self.playback.register(member_id, path, 1.0, 0.0);
            let mut bin = Bin {
                id: bin_id,
                name,
                hotkey: None,
                library_id: self.active_library,
                members: vec![member],
                search_key: String::new(),
                hotkey_label: None,
                flash_until: None,
                playing_member: None,
                played_at: None,
            };
            bin.refresh_labels();
            self.bins.push(bin);
            added += 1;
            last_id = Some(bin_id);
        }

        if added > 0 {
            self.next_bin_id = next_bin;
            self.next_member_id = next_member;
            if let Some(id) = last_id {
                self.selection.set_single(id);
            }
            // Adding anything invalidates a pending undo: a restore would land at
            // a stale index.
            self.undo = None;
            self.sync_active_library();
            self.mark_dirty();
            self.log(
                StatusKind::Success,
                format!(
                    "Added {added} sound{}{}{}",
                    if added == 1 { "" } else { "s" },
                    if skipped > 0 {
                        format!(
                            " - skipped {skipped} duplicate{}",
                            if skipped == 1 { "" } else { "s" }
                        )
                    } else {
                        String::new()
                    },
                    if unsupported > 0 {
                        format!(
                            " - ignored {unsupported} unsupported file{}",
                            if unsupported == 1 { "" } else { "s" }
                        )
                    } else {
                        String::new()
                    }
                ),
            );
        } else if skipped > 0 {
            self.log(
                StatusKind::Warning,
                format!(
                    "Already in your library ({skipped} duplicate{})",
                    if skipped == 1 { "" } else { "s" }
                ),
            );
        } else if unsupported > 0 {
            self.log(
                StatusKind::Error,
                format!("No supported audio files found ({unsupported} ignored)"),
            );
        }
    }

    /// The active library's bins in tab order, in the shape the chord rules
    /// want. Only the active library is registered (FR-5.7.7), so only it can
    /// conflict.
    fn chord_bins(&self) -> impl Iterator<Item = (u64, Option<Hotkey>)> + '_ {
        self.bins
            .iter()
            .filter(|bin| bin.library_id == self.active_library)
            .map(|bin| (bin.id, bin.hotkey))
    }

    /// The stop-all chord that is actually live, if the feature is enabled.
    fn stop_all_chord(&self) -> Option<Hotkey> {
        if self.cfg.stop_all_hotkey_enabled {
            self.stop_all
        } else {
            None
        }
    }

    /// How a chord conflict is worded in the capture dialog and the log.
    fn owner_label(&self, owner: ChordOwner) -> String {
        match owner {
            ChordOwner::StopAll => "Stop all".to_string(),
            ChordOwner::Sound(id) => format!("\"{}\"", self.bin_name(id)),
        }
    }

    fn sync_hotkeys(&mut self) {
        // One owner for the duplicate rules (FR-5.7.5): the stop-all chord beats
        // bins and the first bin in tab order beats later ones. Every loser is
        // unbound like a manual clear, logged, and the change is persisted.
        let mut changed = false;
        for id in duplicate_sounds(self.chord_bins(), self.stop_all_chord()) {
            if let Some((name, hotkey)) = self.clear_bin_hotkey(id) {
                self.log(
                    StatusKind::Warning,
                    format!(
                        "Hotkey {} is already in use; cleared for \"{name}\"",
                        hotkey.label()
                    ),
                );
                changed = true;
            }
        }
        let bindings: Vec<(u64, Hotkey)> = self
            .chord_bins()
            .filter_map(|(id, hotkey)| hotkey.map(|hotkey| (id, hotkey)))
            .collect();
        self.hotkeys.set_stop_all(self.stop_all_chord());
        self.hotkeys.set_bindings(bindings);
        self.hotkeys
            .set_focus_hotkeys(self.cfg.hotkeys_while_focused);
        if changed {
            self.mark_dirty();
        }
    }

    /// Drops a bin's hotkey and returns it with the bin's name, so the caller
    /// can explain the change. The one unbind path (FR-5.3.5): every member's
    /// preload flag goes off, not retained, no stale error.
    fn clear_bin_hotkey(&mut self, id: u64) -> Option<(String, Hotkey)> {
        let (name, hotkey, members) = {
            let bin = self.bins.iter_mut().find(|bin| bin.id == id)?;
            let hotkey = unbind(bin)?;
            let members: Vec<u64> = bin.members.iter().map(|member| member.id).collect();
            (bin.name.clone(), hotkey, members)
        };
        for member in members {
            self.playback.set_retain(member, false);
        }
        Some((name, hotkey))
    }

    /// Only the active library is live: its hotkeys are registered and only its
    /// bins may keep their next pick in RAM. Switching tabs swaps the whole set.
    fn sync_active_library(&mut self) {
        self.sync_hotkeys();
        for bin in &self.bins {
            for member in &bin.members {
                self.playback.ensure_lock(member.id);
            }
        }
        self.refresh_bins();
    }

    /// Push the board's current shape into the shared pick registry: membership,
    /// presence, the per-file preload flag and whether the bin may arm at all.
    /// One `info_map` serves every member.
    fn refresh_bins(&mut self) {
        let mut member_ids = Vec::new();
        for bin in &self.bins {
            member_ids.extend(bin.members.iter().map(|member| member.id));
        }
        let infos = self.playback.info_map(&member_ids);
        for bin in &self.bins {
            let members = bin
                .members
                .iter()
                .map(|member| MemberState {
                    id: member.id,
                    present: !infos.get(&member.id).map(is_missing).unwrap_or(false),
                    armable: member.ram,
                })
                .collect();
            let arm_allowed = ram_eligible(bin, self.active_library);
            self.bins_registry.set_bin(bin.id, members, arm_allowed);
        }
        let keep: Vec<u64> = self.bins.iter().map(|bin| bin.id).collect();
        self.bins_registry.retain_bins(&keep);
        self.bins_registry.arm_all();
        self.invalidate_playback_stats();
    }

    /// The Playback page's RAM state. Cached because the same refresh also
    /// locks the playback registry for the cache line; invalidated by
    /// [`App::invalidate_playback_stats`] rather than recomputed per frame.
    fn playback_stats(&mut self) -> Option<RamState> {
        if !self.playback_stats.fresh {
            let usage = self.playback.cache_usage();
            let caps = self.playback.caps();
            self.playback_stats.ram = self.ram_summary();
            self.playback_stats.usage = usage;
            self.playback_stats.label = format!(
                "{} of {} MB - {} of {} sounds",
                usage.bytes / (1024 * 1024),
                caps.total_bytes / (1024 * 1024),
                usage.sounds,
                caps.max_sounds
            );
            self.playback_stats.fresh = true;
        }
        self.playback_stats.ram
    }

    /// Call from anything that changes RAM eligibility, retention or the decoded
    /// cache: RAM toggles, tab switches, playback events, opening the screen.
    fn invalidate_playback_stats(&mut self) {
        self.playback_stats.fresh = false;
    }

    fn ram_summary(&self) -> Option<RamState> {
        let mut eligible = 0usize;
        let mut on = 0usize;
        for bin in &self.bins {
            if !ram_eligible(bin, self.active_library) {
                continue;
            }
            for member in &bin.members {
                eligible += 1;
                if member.ram {
                    on += 1;
                }
            }
        }
        if eligible == 0 {
            None
        } else if on == 0 {
            Some(RamState::Off)
        } else if on == eligible {
            Some(RamState::On)
        } else {
            Some(RamState::Mixed)
        }
    }

    fn toggle_global_ram(&mut self) {
        let target = !matches!(self.ram_summary(), Some(RamState::On));
        self.set_all_hotkey_ram(target);
    }

    fn set_all_hotkey_ram(&mut self, on: bool) {
        let active = self.active_library;
        let mut changed = false;
        for bin in &mut self.bins {
            // Inactive libraries and hotkey-less bins are never RAM-eligible;
            // their members keep following the sync path.
            if !ram_eligible(bin, active) {
                continue;
            }
            for member in &mut bin.members {
                if member.ram != on {
                    member.ram = on;
                    changed = true;
                }
            }
        }
        if changed || self.cfg.preload_hotkey_sounds != on {
            self.cfg.preload_hotkey_sounds = on;
            self.mark_dirty();
        }
        // The switch edits the default and re-arms the fronts; it does not keep
        // a whole bin resident.
        self.refresh_bins();
        self.invalidate_playback_stats();
    }

    /// The card's RAM chip: one click turns every member of the bin on or off.
    /// The bin editor exposes the per-file flags (U2).
    fn toggle_bin_ram(&mut self, id: u64) {
        let active = self.active_library;
        let Some(bin) = self.bins.iter_mut().find(|bin| bin.id == id) else {
            return;
        };
        if !ram_eligible(bin, active) {
            return;
        }
        let target = !bin.members.iter().all(|member| member.ram);
        for member in &mut bin.members {
            member.ram = target;
        }
        self.mark_dirty();
        self.refresh_bins();
        self.invalidate_playback_stats();
    }

    fn toggle_layout(&mut self) {
        self.cfg.layout = match self.cfg.layout {
            SoundLayout::Grid => SoundLayout::List,
            SoundLayout::List => SoundLayout::Grid,
        };
        self.page_fade = Instant::now();
        self.mark_dirty();
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Snapshot the runtime tabs/bins into their storage form.
    fn storage_libraries(&self) -> Vec<storage::LibraryConfig> {
        self.libraries
            .iter()
            .map(|library| storage::LibraryConfig {
                id: library.id,
                name: library.name.clone(),
                bins: self
                    .bins
                    .iter()
                    .filter(|bin| bin.library_id == library.id)
                    .map(|bin| storage::BinConfig {
                        id: bin.id,
                        name: bin.name.clone(),
                        hotkey: bin.hotkey.map(|hotkey| hotkey.label()),
                        sounds: bin
                            .members
                            .iter()
                            .map(|member| storage::SoundConfig {
                                id: member.id,
                                path: model::portable_path(&member.path),
                                volume: member.volume,
                                gain_db: member.gain_db,
                                ram: if bin.hotkey.is_some() {
                                    Some(member.ram)
                                } else {
                                    None
                                },
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// Write only the files whose content actually changed.
    fn persist(&mut self) -> bool {
        self.write_back_runtime_settings();
        let base = model::app_dir();
        let mut ok = true;

        let settings_json = match storage::serialize_settings(&self.cfg) {
            Ok(json) => json,
            Err(err) => {
                if !self.save_failed {
                    self.save_failed = true;
                    self.log(
                        StatusKind::Warning,
                        format!("Could not serialize settings: {err}"),
                    );
                }
                return false;
            }
        };
        if settings_json != self.last_settings_json {
            let path = storage::settings_path(&base);
            match storage::io::write_json_atomic(&path, &settings_json) {
                Ok(()) => self.last_settings_json = settings_json,
                Err(err) => {
                    ok = false;
                    if !self.save_failed {
                        self.save_failed = true;
                        self.log(
                            StatusKind::Warning,
                            format!("Could not save config/settings.json: {err}"),
                        );
                    }
                }
            }
        }

        let libraries = self.storage_libraries();
        let libraries_json = match storage::serialize_libraries(&libraries) {
            Ok(json) => json,
            Err(err) => {
                if !self.save_failed {
                    self.save_failed = true;
                    self.log(
                        StatusKind::Warning,
                        format!("Could not serialize libraries: {err}"),
                    );
                }
                return false;
            }
        };
        if libraries_json != self.last_libraries_json {
            let path = storage::libraries_path(&base);
            match storage::io::write_json_atomic(&path, &libraries_json) {
                Ok(()) => self.last_libraries_json = libraries_json,
                Err(err) => {
                    ok = false;
                    if !self.save_failed {
                        self.save_failed = true;
                        self.log(
                            StatusKind::Warning,
                            format!("Could not save config/libraries.json: {err}"),
                        );
                    }
                }
            }
        }

        ok
    }

    fn save_now(&mut self) {
        self.last_save = Instant::now();
        if self.persist() {
            self.dirty = false;
            self.save_failed = false;
        }
    }

    /// The two settings that live on `App` until a save: the active tab and the
    /// stop-all label. `persist` and the config export both stamp them, so a
    /// bundle carries what is actually on screen.
    fn write_back_runtime_settings(&mut self) {
        self.cfg.active_library = self.active_library;
        self.cfg.stop_all_hotkey = self.stop_all.map(|hotkey| hotkey.label());
    }

    // ---------------------------------------------------------------------
    // Config data (export / import / reset)
    // ---------------------------------------------------------------------

    /// Write settings + libraries to one versioned JSON bundle. Audio files are
    /// references and are never copied (FR-5.3.14).
    fn export_config(&mut self) {
        let dialog = rfd::FileDialog::new()
            .add_filter("SoundDeck configuration", &["json"])
            .set_title("Export configuration")
            .set_file_name(DEFAULT_BUNDLE_NAME)
            .set_directory(model::app_dir());
        let Some(path) = dialog.save_file() else {
            return;
        };

        // Writing over settings.json/libraries.json would replace the file the app
        // owns with a bundle it cannot load back; the same goes for the recovery
        // sidecars, which the next launch would promote or read as a backup.
        let base = model::app_dir();
        if is_own_config_file(&path, &base) {
            self.log(
                StatusKind::Warning,
                format!(
                    "Not exporting to {}: that is this app's own configuration",
                    storage::io::file_label(&path)
                ),
            );
            return;
        }

        self.write_back_runtime_settings();
        let libraries = self.storage_libraries();
        let result = storage::bundle::to_json(&self.cfg, &libraries)
            .and_then(|json| storage::io::write_text_atomic(&path, &json));
        match result {
            Ok(()) => self.log(
                StatusKind::Success,
                format!(
                    "Exported configuration to {}",
                    storage::io::file_label(&path)
                ),
            ),
            Err(err) => self.log(StatusKind::Error, format!("Export failed: {err}")),
        }
    }

    /// Pick a bundle, validate it and open the confirmation. A rejected file is
    /// only a log line: nothing on the board changes.
    fn import_config_dialog(&mut self) {
        let dialog = rfd::FileDialog::new()
            .add_filter("SoundDeck configuration", &["json"])
            .add_filter("All files", &["*"])
            .set_title("Import configuration")
            .set_directory(model::app_dir());
        let Some(path) = dialog.pick_file() else {
            return;
        };

        match storage::bundle::read(&path) {
            Ok(bundle) => {
                let sounds = bundle
                    .libraries
                    .iter()
                    .flat_map(|library| library.bins.iter())
                    .map(|bin| bin.sounds.len())
                    .sum();
                let bins = bundle
                    .libraries
                    .iter()
                    .map(|library| library.bins.len())
                    .sum();
                let libraries = bundle.libraries.len();
                self.importing = Some(ImportState {
                    name: storage::io::file_label(&path),
                    bundle,
                    bins,
                    sounds,
                    libraries,
                });
            }
            Err(err) => self.log(StatusKind::Error, err.message()),
        }
    }

    /// The import confirmation. Nothing is applied until Replace is pressed;
    /// closing (X, Esc, backdrop, Cancel) drops the bundle.
    fn import_modal(&mut self, ctx: &egui::Context) {
        let Some(ImportState {
            name,
            bundle,
            bins,
            sounds,
            libraries,
        }) = self.importing.take()
        else {
            return;
        };
        let mut close = false;
        let mut replace = false;
        let current_bins = self.bins.len();
        let current_sounds: usize = self.bins.iter().map(|bin| bin.members.len()).sum();
        let current_libraries = self.libraries.len();

        let content = self.content_rect;
        modal_shell(
            ctx,
            content,
            Id::unique("import_modal"),
            CONFIRM_MODAL_WIDTH,
            MODAL_MARGIN,
            &mut close,
            |ui, dismiss| {
                modal_header(
                    ui,
                    "Import configuration",
                    Id::unique("import_close"),
                    dismiss,
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "Replace the current board? You have {current_bins} bin{} \
                         ({current_sounds} sound{}) across {current_libraries} librar{}. \
                         This file has {bins} bin{} ({sounds} sound{}) across {libraries} librar{}.",
                        if current_bins == 1 { "" } else { "s" },
                        if current_sounds == 1 { "" } else { "s" },
                        if current_libraries == 1 { "y" } else { "ies" },
                        if bins == 1 { "" } else { "s" },
                        if sounds == 1 { "" } else { "s" },
                        if libraries == 1 { "y" } else { "ies" }
                    ))
                    .size(11.5)
                    .color(theme::text()),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "From {name}. Audio files are not copied or deleted."
                    ))
                    .size(10.5)
                    .color(theme::faint()),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if accent_button(ui, "Replace", Vec2::new(100.0, 32.0)).clicked() {
                        replace = true;
                    }
                    if ghost_button(ui, "Cancel", Vec2::new(90.0, 32.0)).clicked() {
                        *dismiss = true;
                    }
                });
            },
        );

        if replace {
            self.apply_import(ctx, bundle);
            return;
        }
        if !close {
            self.importing = Some(ImportState {
                name,
                bundle,
                bins,
                sounds,
                libraries,
            });
        }
    }

    /// Swap the whole board for an imported bundle: stop audio, retire the old
    /// registry entries, rebuild from the bundle's storage shapes, apply the
    /// settings and save. Audio files are untouched (FR-5.3.14).
    fn apply_import(&mut self, ctx: &egui::Context, bundle: storage::bundle::Bundle) {
        let storage::bundle::Bundle {
            settings,
            libraries,
        } = bundle;

        self.engine.stop_all();
        self.engine.stop_loop();
        self.loop_state = LoopState::Idle;

        let retired: Vec<u64> = self
            .bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .map(|member| member.id)
            .collect();
        for id in retired {
            self.playback.remove(id);
        }
        // An import resets the bags: no last pick and no arm survives it.
        self.bins_registry.clear();

        self.cfg = settings;
        let (new_libraries, new_bins, warnings) =
            build_board(&libraries, self.cfg.preload_hotkey_sounds);
        for warning in warnings {
            self.log(StatusKind::Warning, warning);
        }
        self.libraries = new_libraries;
        self.bins = new_bins;
        register_members(&self.playback, &self.bins);

        self.active_library = self.cfg.active_library;
        self.next_bin_id = self.bins.iter().map(|bin| bin.id).max().unwrap_or(0) + 1;
        self.next_member_id = self
            .bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .map(|member| member.id)
            .max()
            .unwrap_or(0)
            + 1;
        self.selection.clear();
        self.open_bin = None;
        self.undo = None;
        self.drag = None;
        self.search.clear();
        self.filter_needle.clear();
        self.search_pending = None;

        let (bin_count, library_count) = (self.bins.len(), self.libraries.len());
        self.apply_config(ctx);
        self.save_now();
        self.log(
            StatusKind::Success,
            format!(
                "Imported {bin_count} bin{} across {library_count} librar{}",
                if bin_count == 1 { "" } else { "s" },
                if library_count == 1 { "y" } else { "ies" }
            ),
        );
    }

    /// The "Reset all settings" confirmation. Libraries, sounds and audio files
    /// are never part of it.
    fn reset_modal(&mut self, ctx: &egui::Context) {
        if !self.confirm_reset {
            return;
        }
        let mut close = false;
        let mut confirm = false;

        let content = self.content_rect;
        modal_shell(
            ctx,
            content,
            Id::unique("reset_settings_modal"),
            CONFIRM_MODAL_WIDTH,
            MODAL_MARGIN,
            &mut close,
            |ui, dismiss| {
                modal_header(
                    ui,
                    "Reset all settings",
                    Id::unique("reset_settings_close"),
                    dismiss,
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Reset all settings? Libraries and sounds are not affected.")
                        .size(11.5)
                        .color(theme::text()),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ghost_button_colored(ui, "Reset all", Vec2::new(110.0, 32.0), theme::red())
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ghost_button(ui, "Cancel", Vec2::new(90.0, 32.0)).clicked() {
                        *dismiss = true;
                    }
                });
            },
        );

        if confirm {
            self.confirm_reset = false;
            self.reset_all_settings(ctx);
            return;
        }
        if close {
            self.confirm_reset = false;
        }
    }

    /// Every settings field back to its default. The config is saved at once so a
    /// crash right after cannot resurrect the old values.
    fn reset_all_settings(&mut self, ctx: &egui::Context) {
        self.cfg.reset_all();
        // The active tab is a settings field too: keep it on a tab that exists.
        let ids: Vec<u64> = self.libraries.iter().map(|library| library.id).collect();
        self.cfg.clamp_active_library(&ids);
        if self.active_library != self.cfg.active_library {
            self.engine.stop_all();
            self.active_library = self.cfg.active_library;
            self.page_fade = Instant::now();
            // The search and the selection belonged to the tab left behind.
            self.reset_view_state();
        }
        self.apply_config(ctx);
        self.save_now();
        self.log(StatusKind::Success, "All settings reset to defaults");
    }

    /// Push every `Settings` field into the runtime: motion, theme, output levels
    /// and gain, loop routing, endpoint resolution and the bound hotkeys. Used
    /// after an import and after a reset so both behave like a fresh start.
    ///
    /// The loop is never started here: a restart starts it stopped too.
    fn apply_config(&mut self, ctx: &egui::Context) {
        anim::set_user(self.cfg.animate_ui);

        // An unknown theme id falls back to Graphite, exactly as on load. Resolve
        // first so the fallback is logged instead of silently swapping the theme.
        for warning in theme::set_theme(&self.cfg.theme) {
            self.log(StatusKind::Warning, warning);
        }
        // Theme files can come and go while the app runs, so resolve against the
        // folder now rather than the Appearance dropdown's last snapshot — and
        // refresh that snapshot at the same time.
        self.theme_choices = theme::available();
        if !self
            .theme_choices
            .iter()
            .any(|(id, _)| theme::same_id(id, &self.cfg.theme))
        {
            self.cfg.theme = "graphite".to_string();
        }
        theme::apply_style(ctx);

        link_output_volumes(&mut self.cfg);
        self.engine
            .set_master(Slot::Monitor, self.cfg.monitor_volume);
        self.engine.set_master(Slot::Cable, self.cfg.cable_volume);
        self.engine.set_master_gain_db(self.cfg.master_gain_db);
        // A reset or import can change the RAM budget; re-derive the loader caps.
        self.playback.set_caps(caps_from_settings(&self.cfg));
        self.engine.set_loop_volume(self.cfg.loop_volume);
        self.engine
            .set_loop_outputs(self.cfg.loop_on_monitor, self.cfg.loop_on_cable);
        if !self.cfg.loop_enabled {
            self.engine.stop_loop();
            self.loop_state = LoopState::Idle;
        }
        self.loop_checked_at = since(10);
        self.refresh_loop_missing(true);

        let selection =
            resolve_outputs(&self.devices, self.default_device.as_deref(), &mut self.cfg);
        if let Some(note) = selection.note {
            self.log(StatusKind::Info, note);
        }
        self.apply_routes();

        // Stop-all is stored as a label like every other hotkey, and a blocked
        // chord is refused exactly as on load.
        self.stop_all = match self.cfg.stop_all_hotkey.as_deref().map(parse_bindable) {
            Some(Ok(hotkey)) => Some(hotkey),
            Some(Err(err)) => {
                self.log(
                    StatusKind::Warning,
                    format!("Stop-all hotkey is invalid: {err}"),
                );
                self.cfg.stop_all_hotkey = None;
                None
            }
            None => None,
        };

        self.invalidate_playback_stats();
        self.sync_active_library();
        self.mark_dirty();
    }

    fn log(&mut self, kind: StatusKind, text: impl Into<String>) {
        let text = text.into();
        #[cfg(debug_assertions)]
        eprintln!("[log] {text}");
        record_status(&mut self.statuses, kind, text);
    }

    /// The name a playback event and a refusal use: the owning bin's, so a
    /// refusal reads `"Laughs" is too big` rather than one file's name.
    fn owner_name(&self, member_id: u64) -> String {
        self.bin_of_member(member_id)
            .map(|bin| bin.name.clone())
            .unwrap_or_else(|| "Unknown sound".to_string())
    }

    fn bin_name(&self, id: u64) -> String {
        self.bins
            .iter()
            .find(|bin| bin.id == id)
            .map(|bin| bin.name.clone())
            .unwrap_or_else(|| "Unknown bin".to_string())
    }

    fn bin_of_member(&self, member_id: u64) -> Option<&Bin> {
        self.bins
            .iter()
            .find(|bin| bin.members.iter().any(|member| member.id == member_id))
    }

    fn member(&self, id: u64) -> Option<&Sound> {
        self.bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .find(|member| member.id == id)
    }

    fn member_mut(&mut self, id: u64) -> Option<&mut Sound> {
        self.bins
            .iter_mut()
            .find(|bin| bin.members.iter().any(|member| member.id == id))
            .and_then(|bin| bin.members.iter_mut().find(|member| member.id == id))
    }

    fn member_name_path(&self, id: u64) -> Option<(String, PathBuf)> {
        self.member(id)
            .map(|member| (member.name.clone(), member.path.clone()))
    }

    /// Whether another member already holds this file. The same board-wide rule
    /// as `add_files`, applied to a relink.
    fn path_claimed_except(&self, except_member: u64, path: &Path) -> bool {
        let key = canonical_key(path);
        self.bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .any(|member| member.id != except_member && canonical_key(&member.path) == key)
    }

    fn library_name(&self, id: u64) -> String {
        self.libraries
            .iter()
            .find(|library| library.id == id)
            .map(|library| library.name.clone())
            .unwrap_or_else(|| "Unknown library".to_string())
    }

    // ---------------------------------------------------------------------
    // Devices
    // ---------------------------------------------------------------------

    fn refresh_devices(&mut self) {
        match wasapi::list_devices() {
            Ok(list) => {
                self.devices = list.devices;
                self.default_device = list.default_id;
                // Stored endpoints are re-resolved by id then name so a device
                // that came back under a new id is picked up again, and the
                // stored labels follow a device Windows has renamed.
                let monitor = self.retune_slot(Slot::Monitor);
                let cable = self.retune_slot(Slot::Cable);
                if monitor || cable {
                    self.mark_dirty();
                }
                self.apply_routes();
                self.log(
                    StatusKind::Info,
                    format!("Found {} output device(s)", self.devices.len()),
                );
            }
            Err(err) => self.log(StatusKind::Error, format!("Device refresh failed: {err}")),
        }
    }

    /// Point one slot's stored endpoint at the device it resolves to now.
    ///
    /// Returns whether anything changed (the caller then saves). The id is only
    /// replaced when the stored one no longer exists — a name match on a
    /// re-plugged device — and a renamed device keeps its id and takes the new
    /// label, so the sidebar and Settings stop showing a stale name.
    fn retune_slot(&mut self, slot: Slot) -> bool {
        let (id, name) = slot_endpoint(&self.cfg, slot);
        let Some(found) = resolve_device(&self.devices, id.as_deref(), name.as_deref()) else {
            return false;
        };
        // Never retune a slot onto the endpoint the other slot owns: the router
        // would close it with a warning instead of playing (FR-5.5.2).
        if !device_is_free(&self.cfg, slot, &found.id) {
            return false;
        }
        let unchanged = id.as_deref() == Some(found.id.as_str())
            && name.as_deref() == Some(found.name.as_str());
        if unchanged {
            return false;
        }
        set_slot_endpoint(&mut self.cfg, slot, Some(found.id), Some(found.name));
        true
    }

    fn set_device(&mut self, slot: Slot, id: Option<String>) {
        // One endpoint cannot serve both slots: the second stream would either be
        // closed or double the mix. Refuse the choice and keep the device the slot
        // already has (FR-5.5.2).
        if let Some(chosen) = id.as_deref() {
            if !device_is_free(&self.cfg, slot, chosen) {
                let other = match slot {
                    Slot::Monitor => Slot::Cable,
                    Slot::Cable => Slot::Monitor,
                };
                let name = self
                    .devices
                    .iter()
                    .find(|device| device.id == chosen)
                    .map(|device| device.name.clone())
                    .unwrap_or_else(|| chosen.to_string());
                let (current_id, current_name) = slot_endpoint(&self.cfg, slot);
                let kept = match current_id {
                    Some(_) => match current_name {
                        Some(name) => format!("It stays on \"{name}\"."),
                        None => "It keeps its current device.".to_string(),
                    },
                    None if current_name.is_some() => "It stays silent.".to_string(),
                    None => "It has no device yet.".to_string(),
                };
                self.log(
                    StatusKind::Warning,
                    format!(
                        "\"{name}\" is already used by {}. {} {kept}",
                        other.label(),
                        slot.label()
                    ),
                );
                return;
            }
        }
        let silent = id.is_none();
        let name = id.as_ref().and_then(|id| {
            self.devices
                .iter()
                .find(|d| &d.id == id)
                .map(|d| d.name.clone())
        });
        // Picking "None (silent)" stores the choice, not an empty field, so it
        // survives a restart instead of being re-resolved to a device.
        let name = name.or_else(|| silent.then(|| SILENT_DEVICE_LABEL.to_string()));
        set_slot_endpoint(&mut self.cfg, slot, id, name);
        self.apply_routes();
        self.mark_dirty();
    }

    fn slot_volume(&self, slot: Slot) -> f32 {
        match slot {
            Slot::Monitor => self.cfg.monitor_volume,
            Slot::Cable => self.cfg.cable_volume,
        }
    }

    /// Apply a slot volume, mirroring it to the linked slot when link mode is on.
    fn set_slot_volume(&mut self, slot: Slot, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        let other = match slot {
            Slot::Monitor => Slot::Cable,
            Slot::Cable => Slot::Monitor,
        };
        let targets = if self.cfg.link_volumes {
            [Some(slot), Some(other)]
        } else {
            [Some(slot), None]
        };
        for target in targets.into_iter().flatten() {
            match target {
                Slot::Monitor => self.cfg.monitor_volume = volume,
                Slot::Cable => self.cfg.cable_volume = volume,
            }
            self.engine.set_master(target, volume);
        }
        self.mark_dirty();
    }

    fn apply_routes(&mut self) {
        // Resolve Monitor first, but keep its fallback off the endpoint Cable is
        // configured for: otherwise unplugging Monitor can make its substitute
        // steal Cable's device and the engine has to close Cable (FR-5.5.2).
        let cable_endpoint = slot_endpoint(&self.cfg, Slot::Cable).0.clone();
        let monitor = route_slot(
            &self.devices,
            self.default_device.as_deref(),
            Slot::Monitor,
            &self.cfg,
            cable_endpoint.as_deref(),
        );
        let cable = route_slot(
            &self.devices,
            self.default_device.as_deref(),
            Slot::Cable,
            &self.cfg,
            monitor.device.as_ref().map(|device| device.id.as_str()),
        );

        // A substitution is user-visible. It is not a silent fix-up.
        for (slot, route) in [(Slot::Monitor, &monitor), (Slot::Cable, &cable)] {
            if let Some(text) = &route.substituted {
                self.log(StatusKind::Warning, format!("{}: {text}", slot.label()));
            }
        }

        self.engine.set_routes(
            monitor.device.map(|d| DeviceRoute {
                id: d.id,
                name: d.name,
            }),
            cable.device.map(|d| DeviceRoute {
                id: d.id,
                name: d.name,
            }),
        );
        self.engine
            .set_master(Slot::Monitor, self.cfg.monitor_volume);
        self.engine.set_master(Slot::Cable, self.cfg.cable_volume);
        // A route the engine did not need to restart emits no event, so read the
        // real state instead of clearing the status and waiting for one.
        for slot in [Slot::Monitor, Slot::Cable] {
            self.device_ready[slot.index()] = self.engine.device_running(slot);
        }
    }

    // ---------------------------------------------------------------------
    // UI
    // ---------------------------------------------------------------------

    fn title_bar(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let bar_rect = ui.max_rect();
        let drag = ui.interact(
            bar_rect,
            Id::unique("titlebar_drag"),
            Sense::click_and_drag(),
        );
        let mut tabs_rect = Rect::NOTHING;

        ui.horizontal_centered(|ui| {
            let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
            paint_logo(ui.painter(), logo_rect);
            ui.add_space(2.0);
            ui.label(
                RichText::new(APP_NAME)
                    .font(theme::medium(20.0))
                    .color(theme::text()),
            );

            // Browser-style tabs live in the title bar, after the app name.
            let buttons_width = 3.0 * WINDOW_BUTTON_W;
            let tabs_width = (ui.available_width() - buttons_width - 10.0).max(90.0);
            ui.add_space(16.0);
            let tabs = ui.allocate_ui_with_layout(
                Vec2::new(tabs_width, 30.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    if self.show_settings {
                        ui.label(RichText::new("Settings").size(13.0).color(theme::muted()));
                    } else {
                        self.library_bar(ui, tabs_width);
                    }
                },
            );
            tabs_rect = tabs.response.rect;

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Caption buttons sit side by side with no gap, so a hover fills
                // its cell edge to edge.
                ui.spacing_mut().item_spacing.x = 0.0;
                if window_button(
                    ui,
                    WindowButton::Close,
                    self.cfg.minimize_to_tray && self.tray_available,
                ) {
                    self.quit = true;
                    self.save_now();
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                if window_button(
                    ui,
                    WindowButton::Maximize,
                    self.cfg.minimize_to_tray && self.tray_available,
                ) {
                    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
                if window_button(
                    ui,
                    WindowButton::Minimize,
                    self.cfg.minimize_to_tray && self.tray_available,
                ) {
                    if self.cfg.minimize_to_tray && self.tray_available {
                        self.hide_to_tray(ctx);
                    } else {
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    }
                }
            });
        });

        // Dragging or double-clicking a tab must not move/maximize the window.
        let over_tabs = ctx
            .pointer_interact_pos()
            .map(|pos| tabs_rect.contains(pos))
            .unwrap_or(false);
        if drag.drag_started() && !over_tabs {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag.double_clicked() && !over_tabs {
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
    }

    fn side_panel(&mut self, ui: &mut Ui) {
        // The window starts at 960x540, so the sidebar needs a tighter rhythm
        // on short windows or the pinned footer ends up below the fold.
        let compact = ui.available_height() < 620.0;
        let gap = if compact { 0.35 } else { 1.0 };
        // On the 960x540 default size the device captions would eat the room the
        // pinned footer needs; they reappear when the window is taller.
        let hide_device_labels = compact;
        // Pinned footer: the Settings button, the peak meter and the credit.
        // Devices, gain, stop-all and loop all live in the scroll area above it,
        // so a short window scrolls instead of hiding a widget.
        let meter_reserve = if compact { 36.0 } else { 49.0 };
        let reserve = (if compact { 44.0 } else { 84.0 }) + meter_reserve;
        let content_height = (ui.available_height() - reserve).max(120.0);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), content_height),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().interact_size.y = 28.0;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Pin the content to the panel: a child that sizes to its
                        // text (the device combo) must not widen every row after it.
                        // Reserve the floating scroll bar's lane so the handle never
                        // covers the combo arrow or a card border.
                        let content_width = scroll_content_width(ui);
                        ui.set_width(content_width);
                        let full = Vec2::new(content_width, 32.0);
                        let load = accent_button(ui, "Load sounds", full);
                        if load.clicked() {
                            self.open_file_dialog();
                        }
                        load.on_hover_text(
                            "Add sounds - one card per file (Ctrl+O)\n\
                             Ctrl+Shift+O adds the chosen files as one bin",
                        )
                        .context_menu(|ui| {
                            if ui.button("Add sounds as one bin...").clicked() {
                                self.add_sounds_as_one_bin();
                                ui.close();
                            }
                        });
                        ui.add_space(4.0 * gap);
                        self.layout_selector(ui);

                        ui.add_space(6.0 * gap);
                        section_line(ui);
                        ui.add_space(4.0 * gap);

                        if !hide_device_labels {
                            ui.label(RichText::new("Monitor").size(12.5).color(theme::muted()));
                        }
                        self.device_selector(ui, Slot::Monitor);
                        ui.add_space(2.0);
                        self.device_volume(ui, Slot::Monitor);

                        ui.add_space(2.0 * gap);
                        let link_rect = ui
                            .allocate_exact_size(
                                Vec2::new(ui.available_width(), 24.0),
                                Sense::hover(),
                            )
                            .0;
                        paint_link_row(ui, link_rect, self.cfg.link_volumes);
                        let link_resp = ui.interact(
                            Rect::from_center_size(link_rect.center(), Vec2::new(80.0, 24.0)),
                            Id::unique("link_volumes"),
                            Sense::click(),
                        );
                        if link_resp.clicked() {
                            self.cfg.link_volumes = !self.cfg.link_volumes;
                            if self.cfg.link_volumes {
                                let volume = self.slot_volume(Slot::Monitor);
                                self.set_slot_volume(Slot::Cable, volume);
                            }
                            self.mark_dirty();
                        }
                        link_resp.on_hover_text("Link monitor and cable volumes");

                        ui.add_space(2.0 * gap);
                        if !hide_device_labels {
                            ui.label(RichText::new("Cable").size(12.5).color(theme::muted()));
                        }
                        self.device_selector(ui, Slot::Cable);
                        ui.add_space(2.0);
                        self.device_volume(ui, Slot::Cable);

                        if self.cfg.show_gain_slider {
                            ui.add_space(4.0 * gap);
                            let mut gain_db = self.cfg.master_gain_db;
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Gain").size(11.5).color(theme::muted()));
                                // Readout on the right, slider filling what is left
                                // (same rule as the volume rows).
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format_gain_db(gain_db))
                                            .size(10.5)
                                            .color(theme::muted())
                                            .monospace(),
                                    );
                                    ui.spacing_mut().slider_width = ui.available_width();
                                    let response = theme::accent_slider(ui, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut gain_db, MASTER_GAIN_RANGE)
                                                .step_by(0.5)
                                                .show_value(false)
                                                .trailing_fill(true),
                                        )
                                    });
                                    // A slider only senses drags, so its response never
                                    // reports a secondary click; the hit test is "pointer
                                    // over the slider" plus the raw click event (B9).
                                    let reset = response.hovered()
                                        && ui.input(|i| i.pointer.secondary_clicked());
                                    if reset {
                                        gain_db = MASTER_GAIN_NEUTRAL_DB;
                                        ui.ctx().request_repaint();
                                    }
                                    let changed = response.changed();
                                    response.on_hover_text(
                                        "Master gain - both outputs. Right-click to reset.",
                                    );
                                    if changed || reset {
                                        self.cfg.master_gain_db = gain_db;
                                        self.engine.set_master_gain_db(gain_db);
                                        self.mark_dirty();
                                    }
                                });
                            });
                        }

                        if self.cfg.stop_all_hotkey_enabled {
                            ui.add_space(6.0 * gap);
                            self.stop_all_card(ui);
                        }
                        if self.cfg.loop_enabled {
                            ui.add_space(6.0 * gap);
                            self.loop_card(ui, compact);
                        }

                        ui.add_space(6.0 * gap);
                    });
            },
        );

        // Meter, Settings and the credit stay pinned below the scroll area.
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), reserve),
            Layout::bottom_up(Align::Min),
            |ui| {
                let full = Vec2::new(ui.available_width(), 32.0);
                if ghost_button(ui, "Settings", full)
                    .on_hover_text("Playback, audio, themes, about (Ctrl+,)")
                    .clicked()
                {
                    self.open_settings(ui.ctx());
                }
                ui.add_space(6.0);
                self.level_meter(ui, compact);
                if !compact {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Developed by {DEVELOPER_NAME}"))
                            .font(theme::medium(12.5))
                            .color(theme::faint()),
                    );
                    ui.add_space(2.0);
                }
            },
        );
    }

    /// Sidebar widget: stop everything now. The stop-all key is set in Settings
    /// (Playback -> Hotkeys), so the card is one click target and nothing else.
    ///
    /// The card is drawn by hand rather than with a `Label`, because the whole
    /// body has to be one click target: a label only senses its own text, which
    /// left most of the card dead (B7). It is hand-painted rather than a `Frame`
    /// for the same reason the loop card is: a `Frame` paints its fill before
    /// the content exists, so it cannot react to a hover in the same frame, and
    /// the two cards must share one hover treatment (G1).
    fn stop_all_card(&mut self, ui: &mut Ui) {
        let size = Vec2::new(ui.available_width(), STOP_ALL_CARD_H);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        ui.painter().rect(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            anim::hover_fill(ui, Id::unique("stop_all_card"), rect),
            Stroke::new(1.0_f32, theme::border_soft()),
            StrokeKind::Inside,
        );
        ui.painter().text(
            rect.left_center() + Vec2::new(STOP_ALL_PAD_X, 0.0),
            Align2::LEFT_CENTER,
            "Stop all",
            theme::ui_font(12.0),
            theme::text(),
        );
        let stopped = response.clicked();
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Stop every playing sound now");

        if stopped {
            self.engine.stop_all();
            self.log(StatusKind::Info, "Stopped all sounds");
        }
    }

    /// Pill-shaped Box/List segmented control.
    fn layout_selector(&mut self, ui: &mut Ui) {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::field(),
            Stroke::new(1.0_f32, theme::border_soft()),
            StrokeKind::Inside,
        );
        let inner = rect.shrink(3.0);
        let half = inner.width() * 0.5;
        let target = if self.cfg.layout == SoundLayout::Grid {
            0.0
        } else {
            1.0
        };
        let pos = anim::tween(ui, Id::unique("layout_pill"), target, 0.09);
        let smear = anim::tween(ui, Id::unique("layout_pill_smear"), target, 0.16);
        let pill = Rect::from_min_size(
            Pos2::new(inner.left() + pos * half, inner.top()),
            Vec2::new(half, inner.height()),
        );
        let smear_pill = Rect::from_min_size(
            Pos2::new(inner.left() + smear * half, inner.top()),
            Vec2::new(half, inner.height()),
        );
        painter.rect_filled(
            smear_pill,
            CornerRadius::same(theme::RADIUS_SM),
            theme::mix(theme::panel(), theme::accent(), 70.0 / 255.0),
        );
        painter.rect_filled(pill, CornerRadius::same(theme::RADIUS_SM), theme::accent());

        for (index, layout) in [SoundLayout::Grid, SoundLayout::List]
            .into_iter()
            .enumerate()
        {
            let segment = Rect::from_min_size(
                Pos2::new(inner.left() + index as f32 * half, inner.top()),
                Vec2::new(half, inner.height()),
            );
            let active = self.cfg.layout == layout;
            let response = ui.interact(
                segment,
                Id::unique(("layout_segment", index)),
                Sense::click(),
            );
            if !active && response.hovered() {
                painter.rect_filled(
                    segment,
                    CornerRadius::same(theme::RADIUS_SM),
                    theme::mix(theme::panel(), theme::text(), 10.0 / 255.0),
                );
            }
            let color = if active {
                Color32::WHITE
            } else {
                let hover =
                    anim::hover(ui, Id::unique(("layout_hover", index)), response.hovered());
                let base = theme::muted();
                theme::mix(base, theme::text(), hover * 0.4)
            };
            let label = match layout {
                SoundLayout::Grid => "Box",
                SoundLayout::List => "List",
            };
            let font = if active {
                theme::medium(12.5)
            } else {
                theme::ui_font(12.5)
            };
            let text_width = painter
                .layout_no_wrap(label.to_owned(), font.clone(), color)
                .size()
                .x;
            let group_width = 10.0 + 6.0 + text_width;
            let start = segment.center().x - group_width * 0.5;
            let icon_rect = Rect::from_center_size(
                Pos2::new(start + 5.0, segment.center().y),
                Vec2::splat(10.0),
            );
            match layout {
                SoundLayout::Grid => paint_box_icon(painter, icon_rect, color),
                SoundLayout::List => paint_list_icon(painter, icon_rect, color),
            }
            painter.text(
                Pos2::new(start + 16.0, segment.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
                color,
            );
            if response.clicked() && !active {
                self.cfg.layout = layout;
                self.mark_dirty();
            }
            response.on_hover_text(label);
        }
    }

    fn device_selector(&mut self, ui: &mut Ui, slot: Slot) {
        let (current_id, name) = match slot {
            Slot::Monitor => (
                self.cfg.monitor_device.clone(),
                self.cfg.monitor_name.clone(),
            ),
            Slot::Cable => (self.cfg.cable_device.clone(), self.cfg.cable_name.clone()),
        };
        let fallback = "Select device".to_string();
        let selected_text = name.unwrap_or(fallback);
        let mut chosen: Option<Option<String>> = None;
        let mut refresh = false;

        // The field does not need the whole sidebar: a fixed maximum keeps the
        // arrow beside the name instead of across a wide empty band.
        let width = (ui.available_width() - 20.0).clamp(160.0, 236.0);
        // `ComboBox::width` is a minimum, not a maximum: a long device name would
        // make the button wider than the panel and push every row below it past
        // the right edge. Truncate the button label to the space it has.
        let selected_label = theme::truncate(
            ui.painter(),
            &selected_text,
            theme::ui_font(13.5),
            (width - 40.0).max(24.0),
        );
        let combo = ComboBox::from_id_salt(("device", slot.index()))
            .width(width)
            .truncate()
            .selected_text(RichText::new(selected_label).size(13.5))
            .show_ui(ui, |ui| {
                ui.set_min_width(width - 20.0);
                if ui
                    .selectable_label(current_id.is_none(), SILENT_DEVICE_LABEL)
                    .clicked()
                {
                    chosen = Some(None);
                    ui.close();
                }
                ui.separator();
                for device in &self.devices {
                    let active = current_id.as_deref() == Some(device.id.as_str());
                    // `ComboBox::width` is a minimum, so an untruncated item
                    // widens the popup past the sidebar.
                    let label = theme::truncate(
                        ui.painter(),
                        &device.name,
                        theme::ui_font(13.5),
                        (ui.available_width() - 24.0).max(40.0),
                    );
                    if ui.selectable_label(active, label).clicked() {
                        chosen = Some(Some(device.id.clone()));
                        ui.close();
                    }
                }
                if self.devices.is_empty() {
                    ui.label(RichText::new("No output devices").color(theme::faint()));
                }
                ui.separator();
                if ui.button("Refresh devices").clicked() {
                    refresh = true;
                    ui.close();
                }
            });
        combo.response.on_hover_text(selected_text);

        if let Some(choice) = chosen {
            self.set_device(slot, choice);
        } else if refresh {
            self.refresh_devices();
        }
    }

    fn device_volume(&mut self, ui: &mut Ui, slot: Slot) {
        let mut position = volume::to_position(self.slot_volume(slot));
        ui.horizontal(|ui| {
            // The readout claims its natural width on the right and the slider
            // fills the rest. Sizing the slider from a guessed reserve left the
            // row wider than the panel, which pushed every later card in the
            // scroll area past the right margin (B4).
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(volume::percent_text(position))
                        .size(11.0)
                        .color(theme::muted())
                        .monospace(),
                );
                ui.spacing_mut().slider_width = ui.available_width();
                let changed = theme::accent_slider(ui, |ui| {
                    ui.add(
                        egui::Slider::new(&mut position, 0.0..=1.0)
                            .show_value(false)
                            .trailing_fill(true),
                    )
                })
                .changed();
                if changed {
                    self.set_slot_volume(slot, volume::from_position(position));
                }
            });
        });
    }

    /// Background loop player. Drawn only when enabled in Settings.
    fn loop_card(&mut self, ui: &mut Ui, compact: bool) {
        let path = self.cfg.loop_path.as_deref().map(model::resolve_path);
        let name = path
            .as_ref()
            .map(|path| display_name(path))
            .unwrap_or_else(|| "No loop file".to_string());
        let active = self.loop_state.is_active();
        let error = self.loop_state.error().map(str::to_string);
        let missing = path.is_some() && self.loop_missing;
        let has_file = path.is_some() && !missing;
        let playable = has_file && error.is_none();
        let retry = has_file && error.is_some();
        let height = if compact { 44.0 } else { 84.0 };
        let (rect, card_response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let painter = ui.painter();

        let fill = anim::hover_fill(ui, Id::unique("loop_card"), rect);
        let fill = if active {
            theme::mix(fill, theme::accent(), 0.08)
        } else {
            fill
        };
        let border = if missing || error.is_some() {
            theme::alpha(theme::red(), 150)
        } else if active {
            theme::alpha(theme::accent(), 150)
        } else {
            theme::border_soft()
        };
        painter.rect(
            rect,
            CornerRadius::same(theme::RADIUS_LG),
            fill,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );

        let (transport_rect, pick_rect) = if compact {
            (
                Rect::from_min_size(
                    Pos2::new(rect.left() + 7.0, rect.top() + 2.0),
                    Vec2::splat(22.0),
                ),
                Rect::from_min_size(
                    Pos2::new(rect.right() - 23.0, rect.top() + 5.0),
                    Vec2::splat(16.0),
                ),
            )
        } else {
            (
                Rect::from_min_size(
                    Pos2::new(rect.left() + 10.0, rect.top() + 30.0),
                    Vec2::new(78.0, 26.0),
                ),
                Rect::from_min_size(
                    Pos2::new(rect.right() - 26.0, rect.top() + 10.0),
                    Vec2::splat(16.0),
                ),
            )
        };

        let transport = ui.interact(
            transport_rect,
            Id::unique("loop_transport"),
            if playable || retry || active {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let pick = ui.interact(pick_rect, Id::unique("loop_pick"), Sense::click());

        // Transport button: filled accent while playing, outlined otherwise.
        let (bg, fg, stroke) = if active {
            (theme::accent(), theme::bg(), theme::accent())
        } else if playable || retry {
            (theme::field(), theme::text(), theme::border())
        } else {
            (theme::field(), theme::faint(), theme::border_soft())
        };
        let bg = if transport.hovered() && (playable || retry || active) {
            theme::mix(bg, theme::text(), 0.08)
        } else {
            bg
        };
        painter.rect(
            transport_rect,
            CornerRadius::same(theme::RADIUS_MD),
            bg,
            Stroke::new(1.0_f32, stroke),
            StrokeKind::Inside,
        );
        let press = anim::press(
            ui,
            Id::unique("loop_transport_press"),
            transport.is_pointer_button_down_on(),
        );
        press_overlay(painter, transport_rect.shrink(1.5), theme::RADIUS_MD, press);

        let icon_rect = Rect::from_center_size(
            Pos2::new(transport_rect.left() + 14.0, transport_rect.center().y),
            Vec2::splat(12.0),
        );
        if active {
            paint_stop_icon(painter, icon_rect, fg);
        } else {
            paint_play_icon(painter, icon_rect, fg);
        }
        if !compact {
            painter.text(
                Pos2::new(transport_rect.left() + 25.0, transport_rect.center().y),
                Align2::LEFT_CENTER,
                if active {
                    "Stop"
                } else if retry {
                    "Retry"
                } else {
                    "Play"
                },
                theme::ui_font(11.5),
                fg,
            );
        }

        // Pick / Locate.
        let pick_hover = anim::hover(ui, Id::unique("loop_pick_hover"), pick.hovered());
        if pick_hover > 0.01 {
            painter.rect_filled(
                pick_rect.expand(3.0),
                CornerRadius::same(theme::RADIUS_MD),
                theme::mix(theme::card(), theme::accent(), 16.0 * pick_hover / 255.0),
            );
        }
        paint_folder_icon(
            painter,
            pick_rect,
            if pick.hovered() {
                theme::accent()
            } else {
                theme::muted()
            },
        );

        // FILE / LOOP badge.
        let name_left = if compact {
            rect.left() + 62.0
        } else {
            rect.left() + 52.0
        };
        let name_right = pick_rect.left() - 6.0;
        if compact {
            painter.text(
                Pos2::new(rect.left() + 37.0, rect.top() + 13.0),
                Align2::LEFT_CENTER,
                "LOOP",
                theme::ui_font(7.5),
                theme::accent(),
            );
        } else {
            let badge = Rect::from_min_size(
                Pos2::new(rect.left() + 10.0, rect.top() + 11.0),
                Vec2::new(34.0, 14.0),
            );
            painter.rect(
                badge,
                CornerRadius::same(theme::RADIUS_SM),
                theme::alpha(theme::accent(), 16),
                Stroke::new(1.0_f32, theme::alpha(theme::accent(), 70)),
                StrokeKind::Inside,
            );
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                "LOOP",
                theme::ui_font(8.5),
                theme::accent(),
            );
        }

        let name_color = if missing || error.is_some() {
            theme::red()
        } else if playable || active {
            theme::text()
        } else {
            theme::faint()
        };
        let shown = if compact {
            if missing {
                "File missing"
            } else {
                error.as_deref().unwrap_or(name.as_str())
            }
        } else {
            name.as_str()
        };
        let name_width = (name_right - name_left).max(20.0);
        let font = theme::ui_font(if compact { 11.0 } else { 11.5 });
        painter.text(
            Pos2::new(name_left, rect.top() + if compact { 13.0 } else { 18.0 }),
            Align2::LEFT_CENTER,
            theme::truncate(painter, shown, font, name_width),
            theme::ui_font(if compact { 11.0 } else { 11.5 }),
            name_color,
        );

        if !compact {
            let status = if missing {
                "File missing".to_string()
            } else {
                match &self.loop_state {
                    LoopState::Idle => "Ready".to_string(),
                    LoopState::Playing => "Playing".to_string(),
                    LoopState::Error(message) => message.clone(),
                }
            };
            let status_color = if missing || error.is_some() {
                theme::red()
            } else if active {
                theme::accent()
            } else {
                theme::faint()
            };
            let status_left = transport_rect.right() + 9.0;
            let status_width = (rect.right() - 10.0 - status_left).max(20.0);
            painter.text(
                Pos2::new(status_left, transport_rect.center().y),
                Align2::LEFT_CENTER,
                theme::truncate(painter, &status, theme::ui_font(10.5), status_width),
                theme::ui_font(10.5),
                status_color,
            );
        }

        // Loop level, independent of the Monitor/Cable volumes.
        let volume_rect = if compact {
            Rect::from_min_max(
                Pos2::new(rect.left() + 7.0, rect.top() + 27.0),
                Pos2::new(rect.right() - 7.0, rect.top() + 43.0),
            )
        } else {
            Rect::from_min_max(
                Pos2::new(rect.left() + 8.0, rect.top() + 59.0),
                Pos2::new(rect.right() - 8.0, rect.top() + 79.0),
            )
        };
        volume::bar(
            ui,
            volume_rect,
            Id::unique("loop_volume"),
            self.cfg.loop_volume,
            |volume| self.set_loop_volume(volume),
            compact,
        );

        let transport = transport.on_hover_text(if active {
            "Stop the looping track"
        } else if retry {
            "Try loading the loop file again"
        } else {
            "Play the looping track"
        });
        let pick = pick.on_hover_text(if missing {
            "Locate the loop file"
        } else {
            "Choose a loop file"
        });
        if pick.clicked() {
            self.pick_loop_file();
            ui.ctx().request_repaint();
        }
        if transport.clicked() && (playable || retry || active) {
            self.toggle_loop();
            ui.ctx().request_repaint();
        }
        if let Some(text) = error
            .clone()
            .or_else(|| path.as_ref().map(|path| path.display().to_string()))
        {
            card_response.on_hover_text(text);
        }
    }

    /// Compact two-output peak meter with a dBFS scale.
    fn level_meter(&self, ui: &mut Ui, compact: bool) {
        let width = ui.available_width();
        let label_w = 48.0;
        let bar_left = label_w;
        let bar_right = width;
        let row_h = 15.0;
        // The dB scale is the first thing to go on short windows.
        let scale_h = if compact { 0.0 } else { 14.0 };
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(width, row_h * 2.0 + scale_h), Sense::hover());
        let painter = ui.painter();

        for (slot, label) in ["Monitor", "Cable"].iter().enumerate() {
            let y = rect.top() + slot as f32 * row_h;
            painter.text(
                Pos2::new(rect.left(), y + row_h * 0.5),
                Align2::LEFT_CENTER,
                *label,
                theme::ui_font(10.5),
                theme::muted(),
            );
            let bar = Rect::from_min_max(
                Pos2::new(rect.left() + bar_left, y + 3.0),
                Pos2::new(rect.left() + bar_right, y + 11.0),
            );
            draw_level_bar(painter, bar, self.meter_db[slot], self.meter_peak_db[slot]);
        }

        if compact {
            return;
        }

        let scale_y = rect.top() + row_h * 2.0 + 1.0;
        for db in [-60.0, -48.0, -36.0, -24.0, -12.0, 0.0] {
            let x = level_x(
                Rect::from_min_max(
                    Pos2::new(rect.left() + bar_left, scale_y),
                    Pos2::new(rect.left() + bar_right, scale_y),
                ),
                db,
            )
            .round();
            painter.line_segment(
                [Pos2::new(x, scale_y), Pos2::new(x, scale_y + 3.0)],
                Stroke::new(1.0_f32, theme::alpha(theme::faint(), 120)),
            );
            let align = if db <= -60.0 {
                Align2::LEFT_TOP
            } else if db >= 0.0 {
                Align2::RIGHT_TOP
            } else {
                Align2::CENTER_TOP
            };
            painter.text(
                Pos2::new(x, scale_y + 2.0),
                align,
                format!("{}", db as i32),
                theme::ui_font(8.5),
                theme::faint(),
            );
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            // Borrowed, not cloned: this runs once per frame while the newest
            // line usually has not changed at all.
            let latest = self.statuses.back();
            let (kind, text) = match latest {
                Some(entry) => (entry.kind, entry.text.as_str()),
                None => (StatusKind::Info, "Ready"),
            };
            status_dot(ui, kind.color());
            // Reserve the button's cell first: a truncating label placed before
            // a right-to-left block takes the whole row, so the button used to
            // vanish behind the panel edge on a long message.
            let button_w = ui
                .painter()
                .layout_no_wrap(
                    "Activity log".to_owned(),
                    theme::ui_font(11.5),
                    theme::muted(),
                )
                .size()
                .x
                + ui.spacing().button_padding.x * 2.0
                + 4.0;
            let label_w = (ui.available_width() - button_w - ui.spacing().item_spacing.x).max(0.0);
            // A full-size cell, left-aligned: `add_sized` centres its child,
            // which floated the status message into the middle of the row.
            ui.allocate_ui_with_layout(
                Vec2::new(label_w, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(text).size(12.5).color(kind.color()))
                            .truncate(),
                    );
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tiny_button(ui, "Activity log").clicked() {
                    self.show_log = true;
                }
            });
        });
    }

    fn main_page(&mut self, ui: &mut Ui) {
        let fade = if anim::enabled() {
            anim::ease_out(self.page_fade.elapsed().as_secs_f32() / 0.09)
        } else {
            1.0
        };
        if fade < 1.0 {
            ui.ctx().request_repaint();
        }
        ui.set_opacity(fade);
        self.toolbar(ui);
        ui.add_space(6.0);

        // The board's per-frame buffers live on `App`; taking them out lets the
        // paint closures borrow the board immutably while filling them, and the
        // next frame reuses the same allocations.
        let mut scratch = std::mem::take(&mut self.board_scratch);
        scratch.clear();

        self.filtered_indices(&mut scratch.filtered);

        // Membership first: the member -> bin map is what lets a playing voice be
        // painted on its card, and it also lists the members whose state the
        // frame needs.
        let mut member_ids: Vec<u64> = Vec::new();
        for &index in &scratch.filtered {
            let bin = &self.bins[index];
            scratch.ids.push(bin.id);
            for member in &bin.members {
                scratch.owners.insert(member.id, bin.id);
                member_ids.push(member.id);
            }
        }
        // A search or tab switch must not leave selected ids the user cannot see.
        self.selection.retain_visible(&scratch.ids);

        // `Some(progress)` while a voice plays; the inner option is the bar, which
        // stays `None` until the stream's duration is known.
        for voice in &self.engine.active() {
            let Some(&bin_id) = scratch.owners.get(&voice.sound_id) else {
                continue;
            };
            scratch
                .playing
                .entry(bin_id)
                .and_modify(|known| {
                    if let Some(progress) = voice.progress {
                        *known = Some(known.unwrap_or(0.0).max(progress));
                    }
                })
                .or_insert(voice.progress);
        }

        let infos = self.playback.info_map(&member_ids);
        let runtimes = self.bins_registry.snapshot();

        let mut rects: Vec<(u64, Rect)> = Vec::new();
        let mut rows: Vec<(u64, Rect)> = Vec::new();
        let allow_drag = self.search.trim().is_empty();
        let capture_id = self
            .capture
            .as_ref()
            .and_then(|capture| match capture.target {
                CaptureTarget::Bin(id) => Some(id),
                CaptureTarget::StopAll => None,
            });

        let mut board_view = Rect::NOTHING;
        let mut drawer_rect = None;
        if self.bins.is_empty()
            || !self
                .bins
                .iter()
                .any(|bin| bin.library_id == self.active_library)
        {
            self.empty_state(ui);
        } else if scratch.filtered.is_empty() {
            self.no_results(ui);
        } else {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    board_view = ui.clip_rect();
                    ui.set_width(ui.available_width());
                    match self.cfg.layout {
                        SoundLayout::Grid => {
                            drawer_rect = draw_grid(
                                ui,
                                &self.bins,
                                &self.libraries,
                                &scratch.filtered,
                                &infos,
                                &runtimes,
                                &scratch.playing,
                                allow_drag,
                                capture_id,
                                &self.selection,
                                self.cfg.show_ram_state,
                                self.open_bin,
                                &mut rects,
                                &mut scratch.actions,
                            )
                        }
                        SoundLayout::List => {
                            drawer_rect = draw_list(
                                ui,
                                &self.bins,
                                &self.libraries,
                                &scratch.filtered,
                                &infos,
                                &runtimes,
                                &scratch.playing,
                                allow_drag,
                                capture_id,
                                &self.selection,
                                self.cfg.show_ram_state,
                                self.open_bin,
                                &mut rows,
                                &mut scratch.actions,
                            )
                        }
                    }
                    ui.add_space(10.0);
                });
        }

        if let Some(open) = self.open_bin {
            // A drawer whose card is hidden (tab switch, filter, delete) must
            // not keep painting below an unrelated row.
            let visible = scratch
                .filtered
                .iter()
                .any(|&index| self.bins[index].id == open);
            if !visible {
                self.open_bin = None;
            }
        }

        if !board_view.is_negative() {
            let hit_rects: &[(u64, Rect)] = match self.cfg.layout {
                SoundLayout::Grid => &rects,
                SoundLayout::List => &rows,
            };
            self.marquee_input(ui, board_view, hit_rects, drawer_rect);
        }
        self.board_view = board_view;

        self.card_rects = rects;
        self.row_rects = rows;
        // Hand the buffers back before handling actions: a Shift-range action
        // reads the filtered order out of `board_scratch`.
        self.board_scratch = scratch;
        let mut actions = std::mem::take(&mut self.board_scratch.actions);
        self.handle_actions(&mut actions, ui.ctx());
        self.board_scratch.actions = actions;

        // Drop files overlay is drawn in update(); this only consumes the drop.
        // On a card the files join that bin; anywhere else each file becomes its
        // own one-file bin. A modal backdrop blocks clicks but not raw file-drop
        // input, so a dialog must not let a drop mutate the board behind it.
        if self.modal_open() {
            return;
        }
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            let pointer = ui
                .ctx()
                .input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()));
            let target = pointer.and_then(|pointer| {
                self.card_rects
                    .iter()
                    .chain(self.row_rects.iter())
                    .find(|(_, rect)| rect.contains(pointer))
                    .map(|(id, _)| *id)
            });
            match target {
                Some(bin_id) => self.append_files_to_bin(bin_id, dropped),
                None => self.add_files(dropped),
            }
        }
    }

    /// Starts, tracks and finishes a drag-select on empty board space.
    ///
    /// A press that lands on a card or row is left alone, so click-to-play and
    /// drag-to-reorder are untouched. The hit test uses this frame's rects.
    fn marquee_input(&mut self, ui: &Ui, view: Rect, rects: &[(u64, Rect)], drawer: Option<Rect>) {
        // A dialog owns the pointer: a marquee behind it would select the cards
        // the dialog covers.
        if self.modal_open() {
            self.marquee = None;
            return;
        }
        let ctx = ui.ctx();
        let pointer = ctx.pointer_latest_pos();
        if self.marquee.is_none() {
            if let Some(position) = pointer {
                let pressed = ctx.input(|input| input.pointer.primary_pressed());
                let on_item = rects.iter().any(|(_, rect)| rect.contains(position))
                    || drawer.map(|rect| rect.contains(position)).unwrap_or(false);
                if pressed && view.contains(position) && !on_item {
                    self.marquee = Some(Marquee {
                        start: position,
                        current: position,
                        additive: ctx.input(|input| input.modifiers.ctrl),
                    });
                }
            }
        }
        let Some(marquee) = &mut self.marquee else {
            return;
        };
        if let Some(position) = pointer {
            marquee.current = position;
        }
        let rectangle = Rect::from_two_pos(marquee.start, marquee.current);
        let released = ctx.input(|input| input.pointer.primary_released());
        if released {
            let hits: Vec<u64> = rects
                .iter()
                .filter(|(_, rect)| rectangle.intersects(*rect))
                .map(|(id, _)| *id)
                .collect();
            if !marquee.additive {
                self.selection.clear();
            }
            for id in hits {
                if !self.selection.contains(id) {
                    self.selection.ids.push(id);
                }
            }
            self.selection.anchor = self.selection.ids.last().copied();
            self.marquee = None;
        } else {
            // Paint only the part inside the board: dragging up from the grid
            // must not draw the selection rectangle over the search field.
            let visible = rectangle.intersect(view);
            if visible.is_positive() {
                ui.painter().rect_filled(
                    visible,
                    CornerRadius::same(0),
                    theme::mix(theme::panel(), theme::accent(), 24.0 / 255.0),
                );
                ui.painter().rect_stroke(
                    visible,
                    CornerRadius::same(0),
                    Stroke::new(1.0_f32, theme::accent()),
                    StrokeKind::Inside,
                );
            }
            ctx.request_repaint();
        }
    }

    fn library_bar(&mut self, ui: &mut Ui, width: f32) {
        let mut switch_to = None;
        let mut rename = None;
        let mut delete = None;
        let mut add = false;

        // A card drag highlights the tab it would move the bin into (UI-5).
        // The source library is looked up once, not per tab.
        let drag_source = self.drag.as_ref().and_then(|drag| {
            self.bins
                .iter()
                .find(|bin| bin.id == drag.bin_id)
                .map(|bin| bin.library_id)
        });
        let drag_pointer = match drag_source {
            Some(_) => ui.ctx().input(|input| input.pointer.interact_pos()),
            None => None,
        };
        // Reuse the buffer: tabs are repainted every frame.
        let mut tabs = std::mem::take(&mut self.tab_rects);
        tabs.clear();

        let tabs_width = (width - 32.0).max(60.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(tabs_width, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("library_tabs")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .auto_shrink([true, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for library in &self.libraries {
                                    let active = library.id == self.active_library;
                                    let width = library_tab_width(ui, &library.name, active);
                                    let (rect, response) = ui.allocate_exact_size(
                                        Vec2::new(width, 28.0),
                                        Sense::click(),
                                    );
                                    tabs.push((library.id, rect));
                                    let hover = anim::hover(
                                        ui,
                                        Id::unique(("tab_hover", library.id)),
                                        response.hovered(),
                                    );
                                    // Its own tab is a no-op drop, so it never lights up.
                                    let drop_hover = drag_source
                                        .is_some_and(|source| source != library.id)
                                        && drag_pointer
                                            .is_some_and(|pointer| rect.contains(pointer));
                                    paint_library_tab(
                                        ui.painter(),
                                        rect,
                                        &library.name,
                                        active,
                                        hover,
                                        drop_hover,
                                    );
                                    if response.clicked() {
                                        switch_to = Some(library.id);
                                    }
                                    let can_delete = self.libraries.len() > 1;
                                    response.context_menu(|ui| {
                                        if ui.button("Rename...").clicked() {
                                            rename = Some(library.id);
                                            ui.close();
                                        }
                                        if can_delete
                                            && ui
                                                .button(RichText::new("Delete").color(theme::red()))
                                                .on_hover_text(
                                                    "Choose whether its sounds move or go",
                                                )
                                                .clicked()
                                        {
                                            delete = Some(library.id);
                                            ui.close();
                                        }
                                    });
                                }
                            });
                        });
                },
            );
            if plus_button(ui) {
                add = true;
            }
        });

        self.tab_rects = tabs;

        if let Some(id) = switch_to {
            self.switch_library(id);
        }
        if let Some(id) = rename {
            if let Some(library) = self.libraries.iter().find(|l| l.id == id) {
                self.renaming = Some(RenameState {
                    target: RenameTarget::Library(id),
                    buffer: library.name.clone(),
                    focus: true,
                });
            }
        }
        if let Some(id) = delete {
            self.delete_library(id);
        }
        if add {
            self.add_library();
        }
    }

    /// Drops the per-tab view state (search text and its filter, selection) and
    /// re-derives what the board shows for the now-active library: bindings, RAM
    /// retention, and the pending save. Callers that also change the active
    /// library set it first.
    fn reset_view_state(&mut self) {
        self.search.clear();
        // The filter lags the box by a debounce: leaving either behind shows one
        // frame of the old haystack.
        self.filter_needle.clear();
        self.search_pending = None;
        self.selection.clear();
        self.sync_active_library();
        self.mark_dirty();
    }

    fn switch_library(&mut self, id: u64) {
        if id == self.active_library || !self.libraries.iter().any(|l| l.id == id) {
            return;
        }
        self.engine.stop_all();
        self.active_library = id;
        self.page_fade = Instant::now();
        self.reset_view_state();
        self.log(
            StatusKind::Info,
            format!(
                "Switched to \"{}\"",
                self.libraries
                    .iter()
                    .find(|l| l.id == id)
                    .map(|l| l.name.clone())
                    .unwrap_or_default()
            ),
        );
    }

    fn add_library(&mut self) {
        let id = self.libraries.iter().map(|l| l.id).max().unwrap_or(0) + 1;
        let name = format!("Library {}", self.libraries.len() + 1);
        self.libraries.push(Library {
            id,
            name: name.clone(),
        });
        self.active_library = id;
        self.reset_view_state();
        self.renaming = Some(RenameState {
            target: RenameTarget::Library(id),
            buffer: name,
            focus: true,
        });
    }

    /// Deletes a library (FR-5.2.3). The last remaining library is refused here, so
    /// the dialog can always offer somewhere to move its bins. A library with no
    /// bins has nothing to move or remove, so it is applied straight away instead
    /// of asking a question with one possible answer.
    fn delete_library(&mut self, id: u64) {
        if self.libraries.len() <= 1 {
            self.log(StatusKind::Warning, "At least one library is required");
            return;
        }
        if !self.libraries.iter().any(|library| library.id == id) {
            return;
        }
        if !self.bins.iter().any(|bin| bin.library_id == id) {
            self.confirm_delete_library(id, LibraryDeleteOutcome::Remove);
            return;
        }
        let target_id = self
            .libraries
            .iter()
            .find(|library| library.id != id)
            .map(|library| library.id);
        let Some(target_id) = target_id else {
            return;
        };
        self.deleting = Some(DeleteLibraryState {
            library_id: id,
            target_id,
        });
    }

    /// Applies a delete: move the sounds to `target`, or drop them from the board.
    /// Neither touches the audio files (FR-5.3.14). Also the path an empty library
    /// takes, straight from `delete_library` and without a dialog.
    fn confirm_delete_library(&mut self, id: u64, outcome: LibraryDeleteOutcome) {
        let Some(fallback) = self
            .libraries
            .iter()
            .find(|library| library.id != id)
            .map(|library| library.id)
        else {
            self.log(StatusKind::Warning, "At least one library is required");
            return;
        };
        let Some(index) = self.libraries.iter().position(|library| library.id == id) else {
            return;
        };
        let removed = self.libraries.remove(index);
        let label = removed.name;
        let was_active = self.active_library == removed.id;
        if was_active {
            self.engine.stop_all();
        }

        // A pending undo is a snapshot of another board: deleting a library
        // invalidates it rather than trying to re-home its bins.
        self.undo = None;

        let (kind, summary) = match outcome {
            LibraryDeleteOutcome::Move(target) => {
                // The combo can point at a library deleted between frames; fall
                // back to the one every branch of the dialog is guaranteed.
                let target = if self.libraries.iter().any(|library| library.id == target) {
                    target
                } else {
                    fallback
                };
                let mut moved = 0usize;
                for bin in &mut self.bins {
                    if bin.library_id == id {
                        bin.library_id = target;
                        moved += 1;
                    }
                }
                if was_active {
                    self.active_library = target;
                }
                (
                    StatusKind::Info,
                    Some(format!(
                        "moved {moved} bin{} to \"{}\"",
                        if moved == 1 { "" } else { "s" },
                        self.library_name(target)
                    )),
                )
            }
            LibraryDeleteOutcome::Remove => {
                let doomed: Vec<u64> = self
                    .bins
                    .iter()
                    .filter(|bin| bin.library_id == id)
                    .map(|bin| bin.id)
                    .collect();
                let count = doomed.len();
                let mut member_ids = Vec::new();
                for bin in self.bins.iter().filter(|bin| doomed.contains(&bin.id)) {
                    member_ids.extend(bin.members.iter().map(|member| member.id));
                }
                self.bins.retain(|bin| bin.library_id != id);
                for member_id in member_ids {
                    self.playback.remove(member_id);
                }
                self.selection.clear();
                if was_active {
                    self.active_library = fallback;
                }
                // Nothing was lost when the library was empty, so that case is
                // informational; a real removal stays a warning.
                let kind = if count == 0 {
                    StatusKind::Info
                } else {
                    StatusKind::Warning
                };
                (kind, library_removal_note(count))
            }
        };

        if was_active {
            self.reset_view_state();
        } else {
            self.sync_active_library();
            self.mark_dirty();
        }
        self.log(kind, library_deleted_line(&label, summary.as_deref()));
    }

    /// The delete-library dialog (FR-5.2.3): the sound count, the move target, and
    /// the two irreversible choices plus cancel. Nothing is deleted until the user
    /// picks; closing (X, Esc, backdrop) leaves the library untouched.
    fn delete_library_modal(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.deleting.take() else {
            return;
        };
        let Some(library) = self
            .libraries
            .iter()
            .find(|library| library.id == state.library_id)
            .cloned()
        else {
            return;
        };
        let targets: Vec<Library> = self
            .libraries
            .iter()
            .filter(|target| target.id != library.id)
            .cloned()
            .collect();
        let Some(first) = targets.first() else {
            return;
        };
        if !targets.iter().any(|target| target.id == state.target_id) {
            state.target_id = first.id;
        }
        let selected_name = targets
            .iter()
            .find(|target| target.id == state.target_id)
            .map(|target| target.name.clone())
            .unwrap_or_default();
        let count = self
            .bins
            .iter()
            .filter(|bin| bin.library_id == library.id)
            .count();

        let mut close = false;
        let mut outcome = None;
        let content = self.content_rect;
        modal_shell(
            ctx,
            content,
            Id::unique("delete_library_modal"),
            CONFIRM_MODAL_WIDTH,
            MODAL_MARGIN,
            &mut close,
            |ui, dismiss| {
                let title = format!(
                    "Delete \"{}\" - {count} bin{}",
                    library.name,
                    if count == 1 { "" } else { "s" }
                );
                modal_header(ui, &title, Id::unique("delete_library_close"), dismiss);
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Move the bins to another library or remove them from the board. \
                         Audio files stay on disk.",
                    )
                    .size(11.5)
                    .color(theme::muted()),
                );
                ui.add_space(10.0);
                settings_value(ui, "Move to", 190.0, |ui| {
                    ComboBox::from_id_salt("delete_library_target")
                        .width(190.0)
                        .truncate()
                        .selected_text(
                            RichText::new(theme::truncate(
                                ui.painter(),
                                &selected_name,
                                theme::ui_font(13.5),
                                160.0,
                            ))
                            .size(13.5),
                        )
                        .show_ui(ui, |ui| {
                            ui.set_min_width(170.0);
                            for target in &targets {
                                let label = theme::truncate(
                                    ui.painter(),
                                    &target.name,
                                    theme::ui_font(13.5),
                                    (ui.available_width() - 20.0).max(40.0),
                                );
                                if ui
                                    .selectable_label(target.id == state.target_id, label)
                                    .clicked()
                                {
                                    state.target_id = target.id;
                                    ui.close();
                                }
                            }
                        });
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if accent_button(ui, "Move bins", Vec2::new(120.0, 32.0)).clicked() {
                        outcome = Some(LibraryDeleteOutcome::Move(state.target_id));
                    }
                    if ghost_button_colored(ui, "Delete bins", Vec2::new(120.0, 32.0), theme::red())
                        .clicked()
                    {
                        outcome = Some(LibraryDeleteOutcome::Remove);
                    }
                    if ghost_button(ui, "Cancel", Vec2::new(90.0, 32.0)).clicked() {
                        *dismiss = true;
                    }
                });
            },
        );

        if let Some(outcome) = outcome {
            self.confirm_delete_library(library.id, outcome);
            return;
        }
        if !close {
            self.deleting = Some(state);
        }
    }

    /// Moves a whole dragged block to the target card's slot, respecting the
    /// dropped half. Dropping the block on one of its own cards changes nothing.
    fn reorder_bins(&mut self, ids: &[u64], target: u64, side: DropSide) {
        if move_bins_block(&mut self.bins, ids, target, side) {
            if let Some(first) = ids.first() {
                self.selection.set_single(*first);
            }
            self.undo = None;
            self.mark_dirty();
        }
    }

    /// Merge every source bin into `target` (design §10). The target keeps its
    /// name and hotkey; if it has none it takes the first source chord in tab
    /// order. One undo step.
    fn merge_bins_into(&mut self, target_id: u64, source_ids: &[u64]) {
        let Some(outcome) = merge_into(&mut self.bins, target_id, source_ids) else {
            return;
        };
        self.undo = Some(Undo::Merge {
            target_id,
            sources: outcome.sources,
            borrowed_hotkey: outcome.borrowed_hotkey,
        });
        self.selection.set_single(target_id);
        self.sync_active_library();
        self.mark_dirty();
        for line in outcome.lines {
            self.log(StatusKind::Info, line);
        }
    }

    /// Group two or more selected bins into one new bin (design §23). The new bin
    /// takes the first selected bin's name, position and hotkey; one undo step.
    fn group_bins(&mut self, ids: &[u64]) {
        let new_id = free_bin_id(&self.bins, self.next_bin_id);
        let Some(outcome) = group_into(&mut self.bins, ids, new_id) else {
            return;
        };
        self.next_bin_id = new_id.saturating_add(1);
        self.undo = Some(Undo::Group {
            new_bin_id: new_id,
            sources: outcome.sources,
        });
        self.selection.set_single(new_id);
        self.sync_active_library();
        self.mark_dirty();
        let name = self.bin_name(new_id);
        self.log(
            StatusKind::Info,
            format!("Grouped {} bins into \"{name}\"", outcome.count),
        );
        self.renaming = Some(RenameState {
            target: RenameTarget::Bin(new_id),
            buffer: name,
            focus: true,
        });
    }

    /// Pick any number of files and make one new bin from them (design §23). The
    /// name comes from their common folder, or `New bin`.
    fn add_sounds_as_one_bin(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Audio files", SUPPORTED_EXTENSIONS)
            .add_filter("All files", &["*"])
            .set_title("Add sounds as one bin");
        if let Some(dir) = self.last_dir.clone() {
            dialog = dialog.set_directory(dir);
        }
        let Some(files) = dialog.pick_files() else {
            return;
        };
        if let Some(parent) = files.first().and_then(|path| path.parent()) {
            self.last_dir = Some(parent.to_path_buf());
        }
        self.add_files_as_one_bin(files);
    }

    fn add_files_as_one_bin(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let mut expanded: Vec<PathBuf> = Vec::new();
        for path in paths {
            if path.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&path) {
                    for entry in entries.flatten() {
                        let candidate = entry.path();
                        if candidate.is_file() && is_supported_file(&candidate) {
                            expanded.push(candidate);
                        }
                    }
                }
            } else {
                expanded.push(path);
            }
        }

        let mut claimed: HashSet<String> = self
            .bins
            .iter()
            .flat_map(|bin| bin.members.iter())
            .map(|member| canonical_key(&member.path))
            .collect();
        let mut next_member = free_member_id(&self.bins, self.next_member_id);
        let mut members = Vec::new();
        let mut skipped = 0usize;
        for path in expanded {
            if !path.is_file() || !is_supported_file(&path) {
                continue;
            }
            if !claim_unique(&mut claimed, &path) {
                skipped += 1;
                continue;
            }
            let id = next_member;
            next_member += 1;
            let name = display_name(&path);
            self.playback.register(id, path.clone(), 1.0, 0.0);
            members.push(Sound {
                id,
                name,
                path,
                volume: 1.0,
                gain_db: 0.0,
                ram: false,
                path_label: String::new(),
            });
        }
        if members.is_empty() {
            self.log(
                StatusKind::Warning,
                format!("Already in your library ({skipped} duplicate(s))"),
            );
            return;
        }

        let name = common_parent_name(&members).unwrap_or_else(|| "New bin".to_string());
        let bin_id = free_bin_id(&self.bins, self.next_bin_id);
        self.next_bin_id = bin_id.saturating_add(1);
        self.next_member_id = next_member;
        let count = members.len();
        let mut bin = Bin {
            id: bin_id,
            name: name.clone(),
            hotkey: None,
            library_id: self.active_library,
            members,
            search_key: String::new(),
            hotkey_label: None,
            flash_until: None,
            playing_member: None,
            played_at: None,
        };
        bin.refresh_labels();
        self.bins.push(bin);
        self.selection.set_single(bin_id);
        self.undo = None;
        self.sync_active_library();
        self.mark_dirty();
        self.log(
            StatusKind::Success,
            format!(
                "Added {count} sound{} as \"{name}\"{}",
                if count == 1 { "" } else { "s" },
                if skipped > 0 {
                    format!(" - skipped {skipped} duplicate(s)")
                } else {
                    String::new()
                }
            ),
        );
    }

    /// Moves every bin to `library_id` with the context menu's semantics.
    fn move_bins_to_library(&mut self, ids: &[u64], library_id: u64) {
        let Some(library) = self.libraries.iter().find(|l| l.id == library_id) else {
            return;
        };
        let label = library.name.clone();
        let active = self.active_library;
        let mut moved = 0usize;
        let mut names: Vec<String> = Vec::new();
        let mut playing: Vec<u64> = Vec::new();
        for bin in self.bins.iter_mut() {
            if !ids.contains(&bin.id) || bin.library_id == library_id {
                continue;
            }
            bin.library_id = library_id;
            moved += 1;
            names.push(bin.name.clone());
            playing.extend(bin.members.iter().map(|member| member.id));
        }
        if moved == 0 {
            return;
        }
        // A move changes the board's shape; a pending undo would restore bins at
        // stale indices.
        self.undo = None;
        if library_id != active {
            for member in playing {
                self.engine.stop_sound(member);
            }
            self.selection.remove_ids(ids);
        }
        self.mark_dirty();
        self.sync_active_library();
        if moved == 1 {
            self.log(
                StatusKind::Info,
                format!("Moved \"{}\" to \"{label}\"", names[0]),
            );
        } else {
            self.log(
                StatusKind::Info,
                format!("Moved {moved} bins to \"{label}\""),
            );
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        // One content width for the whole board, so the RAM pill ends exactly
        // where the grid's last column does (B4).
        let content_width = board_content_width(ui);
        ui.allocate_ui_with_layout(
            Vec2::new(content_width, 34.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                // Zero item spacing so the widths add up exactly and the pill
                // ends flush with the search field's right edge.
                ui.spacing_mut().item_spacing.x = 0.0;
                // The pill is optional: with RAM state hidden the field gets the
                // whole row instead of leaving a 174 px hole.
                let show_pill = self.cfg.show_ram_state;
                let pill_width = if show_pill { 164.0 } else { 0.0 };
                let gap = if show_pill { 10.0 } else { 0.0 };
                let search_width = search_field_width(content_width, pill_width, gap);
                let response = ui
                    .scope(|ui| {
                        // Match the RAM pill: fields and pills share one radius.
                        let radius = CornerRadius::same(theme::RADIUS_XL);
                        let widgets = &mut ui.visuals_mut().widgets;
                        widgets.inactive.corner_radius = radius;
                        widgets.hovered.corner_radius = radius;
                        widgets.active.corner_radius = radius;
                        ui.add_sized(
                            [search_width, 32.0],
                            TextEdit::singleline(&mut self.search)
                                .hint_text("Search bins...")
                                .margin(Margin {
                                    left: 12,
                                    right: 10,
                                    top: 2,
                                    bottom: 2,
                                })
                                .text_color(theme::text())
                                .align(Align2::LEFT_CENTER),
                        )
                    })
                    .inner;
                if self.focus_search {
                    response.request_focus();
                    self.focus_search = false;
                }

                if self.cfg.show_ram_state {
                    ui.add_space(gap);
                    let state = self.ram_summary();
                    let (label, color, enabled) = match state {
                        None => ("No hotkeys".to_string(), theme::faint(), false),
                        Some(RamState::On) => {
                            ("Hotkey sounds: RAM".to_string(), theme::accent(), true)
                        }
                        Some(RamState::Off) => {
                            ("Hotkey sounds: DISK".to_string(), theme::muted(), true)
                        }
                        Some(RamState::Mixed) => {
                            ("Hotkey sounds: MIXED".to_string(), theme::purple(), true)
                        }
                    };
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(pill_width, 28.0), Sense::hover());
                    let response = ui.interact(
                        rect,
                        Id::unique("ram_status_pill"),
                        if enabled {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
                    let painter = ui.painter();
                    painter.rect(
                        rect,
                        CornerRadius::same(theme::RADIUS_XL),
                        theme::alpha(color, 16),
                        Stroke::new(1.0_f32, theme::alpha(color, 70)),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        theme::ui_font(11.5),
                        color,
                    );
                    if enabled && response.clicked() {
                        self.toggle_global_ram();
                    }
                    response.on_hover_text(match state {
                        None => "Assign a hotkey to a sound first",
                        Some(RamState::On) => "Click to play hotkey sounds from disk",
                        Some(RamState::Off) => "Click to load hotkey sounds into RAM",
                        Some(RamState::Mixed) => "Mixed. Click to load all hotkey sounds into RAM",
                    });
                }
            },
        );
    }

    /// Fill `out` with the indices of the bins the board shows, in tab order.
    /// The buffer belongs to the caller so a frame does not allocate a new one.
    fn filtered_indices(&self, out: &mut Vec<usize>) {
        out.clear();
        let needle = self.filter_needle.trim();
        // The cap is a search affordance: without a needle every bin in the tab
        // must be painted, or the ones past it are invisible and unplayable.
        let searching = !needle.is_empty();
        for (index, bin) in self.bins.iter().enumerate() {
            if bin.library_id != self.active_library {
                continue;
            }
            if searching && !bin.search_key.contains(needle) {
                continue;
            }
            out.push(index);
            if searching && out.len() >= MAX_SEARCH_RESULTS {
                break;
            }
        }
    }
    fn empty_state(&mut self, ui: &mut Ui) {
        let available = ui.available_size();
        ui.allocate_ui_with_layout(available, Layout::top_down(Align::Center), |ui| {
            let width = (available.x - 24.0).min(680.0);
            let height = (available.y * 0.5).clamp(180.0, 300.0);
            ui.add_space(((available.y - height) * 0.5).max(0.0));
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
            let painter = ui.painter();
            painter.rect_filled(
                rect,
                CornerRadius::same(theme::RADIUS_XL),
                theme::alpha(theme::card(), 55),
            );
            painter.rect_stroke(
                rect,
                CornerRadius::same(theme::RADIUS_XL),
                Stroke::new(
                    1.0_f32,
                    if response.hovered() {
                        theme::alpha(theme::accent(), 160)
                    } else {
                        theme::border_soft()
                    },
                ),
                StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Drag sounds in to add them here",
                theme::medium(30.0),
                theme::text(),
            );
            if response.clicked() {
                self.open_file_dialog();
            }
            response.on_hover_cursor(egui::CursorIcon::PointingHand);
        });
    }

    fn no_results(&mut self, ui: &mut Ui) {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(format!("No bins match \"{}\"", self.search.trim()))
                    .size(20.0)
                    .color(theme::muted()),
            );
            ui.add_space(4.0);
            if ghost_button(ui, "Clear search", Vec2::new(130.0, 30.0)).clicked() {
                self.search.clear();
            }
        });
    }

    fn modals(&mut self, ctx: &egui::Context) {
        self.capture_modal(ctx);
        self.rename_modal(ctx);
        self.gain_modal(ctx);
        self.delete_library_modal(ctx);
        self.import_modal(ctx);
        self.reset_modal(ctx);
        self.log_modal(ctx);
    }

    // ---------------------------------------------------------------------
    // Settings screen
    // ---------------------------------------------------------------------

    fn select_settings_tab(&mut self, tab: SettingsTab, ctx: &egui::Context) {
        if self.settings_tab != tab {
            self.settings_tab = tab;
            self.settings_tab_fade = Instant::now();
            ctx.request_repaint();
        }
    }

    fn settings_rail(&mut self, ui: &mut Ui) {
        let open = if anim::enabled() {
            let t = anim::ease_out(self.settings_opened.elapsed().as_secs_f32() / 0.09);
            if t < 1.0 {
                ui.ctx().request_repaint();
            }
            t
        } else {
            1.0
        };
        ui.set_opacity(open);

        if settings_back(ui) {
            self.close_settings(ui.ctx());
        }
        ui.add_space(SETTINGS_RAIL_SECTION_GAP);
        for tab in SettingsTab::ALL
            .into_iter()
            .filter(|tab| *tab != SettingsTab::General)
        {
            if settings_nav_item(ui, tab, self.settings_tab == tab) {
                self.select_settings_tab(tab, ui.ctx());
            }
            ui.add_space(SETTINGS_RAIL_ITEM_GAP);
        }

        // General pinned to the bottom; everything else is a normal tab.
        ui.add_space((ui.available_height() - SETTINGS_RAIL_FOOTER_H).max(SETTINGS_GROUP_GAP));
        settings_rule(ui);
        ui.add_space(SETTINGS_RAIL_RULE_GAP);
        if settings_nav_item(
            ui,
            SettingsTab::General,
            self.settings_tab == SettingsTab::General,
        ) {
            self.select_settings_tab(SettingsTab::General, ui.ctx());
        }
    }

    fn settings_content(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let open = if anim::enabled() {
            anim::ease_out(self.settings_opened.elapsed().as_secs_f32() / 0.09)
        } else {
            1.0
        };
        let tab_fade = if anim::enabled() {
            let t = anim::ease_out(self.settings_tab_fade.elapsed().as_secs_f32() / 0.09);
            if t < 1.0 {
                ctx.request_repaint();
            }
            t
        } else {
            1.0
        };
        ui.set_opacity(open * tab_fade);

        let tab = self.settings_tab;
        settings_header(ui, tab);
        ui.add_space(SETTINGS_GROUP_GAP);

        egui::ScrollArea::vertical()
            .id_salt(("settings_scroll", tab.title()))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.scope(|ui| {
                    // The same gutter rule as the board, so a floating scroll bar
                    // never covers the content's right edge.
                    ui.set_width(board_content_width(ui).min(SETTINGS_CONTENT_MAX_W));
                    match tab {
                        SettingsTab::Playback => self.settings_page_playback(ui),
                        SettingsTab::Appearance => self.settings_page_appearance(ctx, ui),
                        SettingsTab::Window => self.settings_page_window(ui),
                        SettingsTab::General => self.settings_page_general(ui),
                    }
                    ui.add_space(SETTINGS_GROUP_GAP);
                });
            });
    }

    /// The settings body for one tab: the editable main column, plus the tab's
    /// read-only info/status column when the content is wide enough for both.
    /// One place owns the two-column split, so every tab switches at the same
    /// width; below the breakpoint the info panels stack under the main column
    /// instead of disappearing.
    fn settings_columns(
        &mut self,
        ui: &mut Ui,
        main: fn(&mut Self, &mut Ui),
        info: fn(&mut Self, &mut Ui),
    ) {
        let width = ui.available_width();
        if !settings_two_columns(width) {
            main(self, ui);
            info(self, ui);
            return;
        }
        let main_width = settings_main_width(width);
        ui.horizontal_top(|ui| {
            // The gap is explicit, so the column geometry is the consts' alone.
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.vertical(|ui| {
                ui.set_width(main_width);
                main(self, ui);
            });
            ui.add_space(SETTINGS_COLUMN_GAP);
            ui.vertical(|ui| {
                ui.set_width(SETTINGS_INFO_COL_W);
                info(self, ui);
            });
        });
    }

    fn settings_page_playback(&mut self, ui: &mut Ui) {
        self.settings_columns(
            ui,
            Self::settings_playback_main,
            Self::settings_playback_info,
        );
    }

    /// Playback's editable column: Looping, Memory, Hotkeys.
    fn settings_playback_main(&mut self, ui: &mut Ui) {
        settings_group(ui, "Looping", |ui| {
            let mut enabled = self.cfg.loop_enabled;
            if settings_toggle(
                ui,
                Id::unique("settings_loop_enabled"),
                "Loop a track",
                &mut enabled,
                false,
                true,
            ) {
                self.set_loop_enabled(enabled);
            }
            if self.cfg.loop_enabled {
                settings_divider(ui);
                self.loop_file_row(ui);
                settings_divider(ui);
                let mut monitor = self.cfg.loop_on_monitor;
                if settings_toggle(
                    ui,
                    Id::unique("settings_loop_monitor"),
                    "Send to Monitor",
                    &mut monitor,
                    false,
                    true,
                ) {
                    self.cfg.loop_on_monitor = monitor;
                    self.engine
                        .set_loop_outputs(self.cfg.loop_on_monitor, self.cfg.loop_on_cable);
                    self.mark_dirty();
                }
                settings_divider(ui);
                let mut cable = self.cfg.loop_on_cable;
                if settings_toggle(
                    ui,
                    Id::unique("settings_loop_cable"),
                    "Send to Cable",
                    &mut cable,
                    false,
                    true,
                ) {
                    self.cfg.loop_on_cable = cable;
                    self.engine
                        .set_loop_outputs(self.cfg.loop_on_monitor, self.cfg.loop_on_cable);
                    self.mark_dirty();
                }
            }
        });

        settings_group(ui, "Memory", |ui| {
            let ram = self.playback_stats();
            // The row is the stored default plus a bulk apply to every
            // RAM-eligible sound in the active library. With nothing eligible it
            // still edits the default for the next hotkey sound, so it is never
            // disabled. A partly loaded board shows the half-knob; a click loads
            // everything.
            let mixed = matches!(ram, Some(RamState::Mixed));
            let mut on = match ram {
                Some(RamState::On) => true,
                Some(RamState::Off | RamState::Mixed) => false,
                None => self.cfg.preload_hotkey_sounds,
            };
            if settings_toggle(
                ui,
                Id::unique("settings_ram"),
                "Load hotkey sounds into RAM",
                &mut on,
                mixed,
                true,
            ) {
                self.set_all_hotkey_ram(on);
            }
            settings_divider(ui);
            let mut show_state = self.cfg.show_ram_state;
            if settings_toggle(
                ui,
                Id::unique("settings_show_ram"),
                "Show RAM state",
                &mut show_state,
                false,
                true,
            ) {
                self.cfg.show_ram_state = show_state;
                self.mark_dirty();
            }

            settings_divider(ui);
            // The budget is the single limit the loader reads. Changing it trims
            // the cache in place, so the readout below is honest next frame.
            let mut budget = self.cfg.ram_budget_mb;
            let mut budget_changed = false;
            let budget_label = format!("RAM budget ({budget} MB)");
            settings_value(ui, &budget_label, SETTINGS_THEME_W, |ui| {
                budget_changed = theme::accent_slider(ui, |ui| {
                    ui.add(
                        egui::Slider::new(
                            &mut budget,
                            model::RAM_BUDGET_MIN_MB..=model::RAM_BUDGET_MAX_MB,
                        )
                        .step_by(8.0)
                        .show_value(false),
                    )
                })
                .changed();
            });
            if budget_changed {
                self.cfg.ram_budget_mb = budget;
                self.playback.set_caps(policy::Caps::from_budget_mb(budget));
                self.invalidate_playback_stats();
                self.mark_dirty();
            }
            let usage = self.playback_stats.usage;
            settings_detail(
                ui,
                format!(
                    "Using {} of {} MB",
                    usage.bytes / (1024 * 1024),
                    self.cfg.ram_budget_mb
                ),
            );
        });

        settings_group(ui, "Hotkeys", |ui| {
            let mut enabled = self.cfg.stop_all_hotkey_enabled;
            if settings_toggle(
                ui,
                Id::unique("settings_stop_all"),
                "Stop-all hotkey",
                &mut enabled,
                false,
                true,
            ) {
                self.cfg.stop_all_hotkey_enabled = enabled;
                self.sync_active_library();
                self.mark_dirty();
            }
            if self.cfg.stop_all_hotkey_enabled {
                settings_divider(ui);
                match settings_hotkey_row(ui, "Key", self.stop_all, "stop_all") {
                    HotkeyRowAction::Capture => {
                        self.capture = Some(CaptureState {
                            target: CaptureTarget::StopAll,
                            current: self.stop_all,
                        });
                    }
                    HotkeyRowAction::Clear => {
                        self.stop_all = None;
                        self.sync_active_library();
                        self.mark_dirty();
                        self.log(StatusKind::Info, "Stop-all hotkey cleared");
                    }
                    HotkeyRowAction::None => {}
                }
            }
            settings_divider(ui);
            let mut while_focused = self.cfg.hotkeys_while_focused;
            if settings_toggle_hinted(
                ui,
                Id::unique("settings_focus_hotkeys"),
                "Trigger while focused",
                &mut while_focused,
                false,
                true,
                Some(
                    "Fire a bin hotkey even while SoundDeck's own window is focused. \
                     Off by default, so typing in search or rename cannot trigger a bin.",
                ),
            ) {
                self.cfg.hotkeys_while_focused = while_focused;
                self.hotkeys.set_focus_hotkeys(while_focused);
                self.mark_dirty();
            }
        });
    }

    /// Playback's info column: the RAM cache readout.
    fn settings_playback_info(&mut self, ui: &mut Ui) {
        settings_group(ui, "Cache", |ui| {
            // Refreshes the cached readout when the main column has not run yet.
            let ram = self.playback_stats();
            let (preload, color) = match ram {
                Some(RamState::On) => ("On", theme::accent()),
                Some(RamState::Mixed) => ("Partly", theme::amber()),
                Some(RamState::Off) => ("Off", theme::muted()),
                None => ("None", theme::faint()),
            };
            settings_status_row(ui, "Preload", preload, color);
            settings_divider(ui);
            settings_status_row(ui, "RAM cache", &self.playback_stats.label, theme::muted());
        });
    }

    /// The loop file's row and its status line, on the shared row geometry: the
    /// picker is the row's control, and the file name plus state is the detail
    /// under it.
    fn loop_file_row(&mut self, ui: &mut Ui) {
        let path = self.cfg.loop_path.as_deref().map(model::resolve_path);
        let name = path.as_ref().map(|path| display_name(path));
        let state = self.loop_state.clone();
        let error = state.error().map(str::to_string);
        let missing = path.is_some() && self.loop_missing;
        let (status, color) = if missing {
            ("Missing", theme::red())
        } else if let Some(message) = &error {
            (message.as_str(), theme::red())
        } else if state.is_active() {
            ("Playing", theme::accent())
        } else if path.is_some() {
            ("Ready", theme::muted())
        } else {
            ("No file chosen", theme::faint())
        };
        // A file's name and its state on one line; with no file the state says it.
        let detail = match &name {
            Some(name) => format!("{name} - {status}"),
            None => status.to_string(),
        };

        settings_value(ui, "Loop file", SETTINGS_BUTTON_SIZE.x, |ui| {
            if ghost_button(
                ui,
                if missing { "Locate" } else { "Choose" },
                SETTINGS_BUTTON_SIZE,
            )
            .clicked()
            {
                self.pick_loop_file();
            }
        });
        settings_detail_colored(ui, detail, color);
    }

    fn settings_page_appearance(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        settings_group(ui, "Theme", |ui| {
            settings_value(ui, "Theme", SETTINGS_THEME_W, |ui| {
                self.theme_picker(ctx, ui, SETTINGS_THEME_W);
            });
            settings_divider(ui);
            settings_value(ui, "Theme files", SETTINGS_BUTTON_SIZE.x, |ui| {
                if ghost_button(ui, "Reload", SETTINGS_BUTTON_SIZE)
                    .on_hover_text("Re-read config/themes/*.json")
                    .clicked()
                {
                    self.reload_themes(ctx);
                }
            });
        });

        settings_group(ui, "Animation", |ui| {
            let mut animate = self.cfg.animate_ui;
            if settings_toggle(
                ui,
                Id::unique("settings_animate"),
                "Animate the interface",
                &mut animate,
                false,
                true,
            ) {
                self.cfg.animate_ui = animate;
                anim::set_user(animate);
                self.mark_dirty();
            }
        });
    }

    fn settings_page_window(&mut self, ui: &mut Ui) {
        settings_group(ui, "System tray", |ui| {
            let mut minimize = self.cfg.minimize_to_tray;
            if settings_toggle(
                ui,
                Id::unique("settings_minimize_to_tray"),
                "Minimize to tray",
                &mut minimize,
                false,
                self.tray_available,
            ) {
                self.cfg.minimize_to_tray = minimize;
                self.mark_dirty();
            }
        });

        settings_group(ui, "Sidebar", |ui| {
            let mut show_gain = self.cfg.show_gain_slider;
            if settings_toggle(
                ui,
                Id::unique("settings_show_gain"),
                "Show master gain",
                &mut show_gain,
                false,
                true,
            ) {
                self.cfg.show_gain_slider = show_gain;
                self.mark_dirty();
            }
        });

        settings_group(ui, "Tab navigation", |ui| {
            let mut cycle = self.cfg.cycle_tabs_ctrl_tab;
            if settings_toggle_hinted(
                ui,
                Id::unique("settings_cycle_tabs"),
                "Cycle tabs with Ctrl+Tab",
                &mut cycle,
                false,
                true,
                Some(
                    "Ctrl+Tab goes to the next library, Ctrl+Shift+Tab to the previous one. \
                     Off by default, so the chords stay free for other apps.",
                ),
            ) {
                self.cfg.cycle_tabs_ctrl_tab = cycle;
                self.mark_dirty();
            }
        });
    }

    fn settings_page_general(&mut self, ui: &mut Ui) {
        self.settings_columns(ui, Self::settings_general_main, Self::settings_general_info);
    }

    /// General's editable column: Configuration, then Reset near the bottom.
    fn settings_general_main(&mut self, ui: &mut Ui) {
        settings_group(ui, "Configuration", |ui| {
            settings_value(ui, "Config folder", SETTINGS_BUTTON_SIZE.x, |ui| {
                if ghost_button(ui, "Open", SETTINGS_BUTTON_SIZE).clicked() {
                    self.open_folder_in_explorer(model::config_dir());
                }
            });
            settings_divider(ui);
            settings_value(ui, "Export configuration", SETTINGS_BUTTON_SIZE.x, |ui| {
                if ghost_button(ui, "Export", SETTINGS_BUTTON_SIZE)
                    .on_hover_text("Save settings and libraries as one JSON file")
                    .clicked()
                {
                    self.export_config();
                }
            });
            settings_divider(ui);
            settings_value(ui, "Import configuration", SETTINGS_BUTTON_SIZE.x, |ui| {
                if ghost_button(ui, "Import", SETTINGS_BUTTON_SIZE)
                    .on_hover_text("Replace the board from an exported file")
                    .clicked()
                {
                    self.import_config_dialog();
                }
            });
        });

        // The only reset: every settings field back to its default, confirmed.
        // Libraries, sounds and audio files are never part of it.
        settings_group(ui, "Reset", |ui| {
            settings_value(ui, "Reset all settings", SETTINGS_BUTTON_SIZE.x, |ui| {
                if ghost_button_colored(ui, "Reset", SETTINGS_BUTTON_SIZE, theme::red())
                    .on_hover_text("Settings only - libraries and sounds stay")
                    .clicked()
                {
                    self.confirm_reset = true;
                }
            });
        });
    }

    /// General's info column: app identity, licence, accessibility note and the
    /// project links with the author credit. The column is narrower than the row
    /// stack breakpoint, so its rows stay inline.
    fn settings_general_info(&mut self, ui: &mut Ui) {
        settings_group(ui, "About", |ui| {
            settings_value_inline(ui, APP_NAME, SETTINGS_TEXT_COL_W, |ui| {
                ui.label(
                    RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .size(11.0)
                        .color(theme::faint()),
                );
            });
            settings_divider(ui);
            settings_value_inline(ui, "License", SETTINGS_TEXT_COL_W, |ui| {
                ui.label(RichText::new(LICENSE_NAME).size(11.5).color(theme::muted()));
            });
            // The accessibility gap is stated where users look for app info,
            // not only in the README (SPEC NFR-8.6.3).
            settings_detail(
                ui,
                "No screen-reader support yet - README > Accessibility lists the keyboard coverage.",
            );
        });

        settings_group(ui, "Support", |ui| {
            for (index, (label, url)) in ABOUT_LINKS
                .iter()
                .filter(|(_, url)| !url.is_empty())
                .enumerate()
            {
                if index > 0 {
                    settings_divider(ui);
                }
                settings_value_inline(ui, label, SETTINGS_BUTTON_SIZE.x, |ui| {
                    if ghost_button(ui, "Open", SETTINGS_BUTTON_SIZE).clicked() {
                        open_url(url);
                    }
                });
            }
            settings_divider(ui);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Made by {DEVELOPER_NAME}"))
                        .size(10.5)
                        .color(theme::faint()),
                );
                for (label, url) in DEVELOPER_LINKS.iter().filter(|(_, url)| !url.is_empty()) {
                    ui.label(RichText::new("·").size(10.5).color(theme::faint()));
                    if link_label(ui, label, url) {
                        open_url(url);
                    }
                }
            });
        });
    }

    fn set_loop_enabled(&mut self, enabled: bool) {
        if self.cfg.loop_enabled == enabled {
            return;
        }
        self.cfg.loop_enabled = enabled;
        if !enabled {
            self.engine.stop_loop();
            self.loop_state = LoopState::Idle;
            self.loop_missing = false;
        }
        self.loop_checked_at = since(10);
        self.refresh_loop_missing(true);
        self.mark_dirty();
    }

    fn theme_picker(&mut self, ctx: &egui::Context, ui: &mut Ui, width: f32) {
        let mut selected = self.cfg.theme.clone();
        // The list is read once per reload, not per frame.
        let current_name = self
            .theme_choices
            .iter()
            .find(|(id, _)| theme::same_id(id, &self.cfg.theme))
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| selected.clone());
        ComboBox::from_id_salt("settings_theme")
            .width(width)
            .truncate()
            .selected_text(theme::truncate(
                ui.painter(),
                &current_name,
                theme::ui_font(13.5),
                (width - 30.0).max(24.0),
            ))
            .show_ui(ui, |ui| {
                for (id, name) in &self.theme_choices {
                    let label = theme::truncate(
                        ui.painter(),
                        name,
                        theme::ui_font(13.5),
                        (ui.available_width() - 20.0).max(40.0),
                    );
                    if ui
                        .selectable_label(theme::same_id(&selected, id), label)
                        .clicked()
                    {
                        selected = id.clone();
                        ui.close();
                    }
                }
            });
        if selected != self.cfg.theme {
            self.cfg.theme = selected;
            for warning in theme::set_theme(&self.cfg.theme) {
                self.log(StatusKind::Warning, warning);
            }
            theme::apply_style(ctx);
            self.mark_dirty();
            ctx.request_repaint();
        }
    }

    fn reload_themes(&mut self, ctx: &egui::Context) {
        for warning in theme::reload() {
            self.log(StatusKind::Warning, warning);
        }
        self.theme_choices = theme::available();
        // Re-resolve before the membership check: a colour edit must repaint from
        // the freshly parsed file, and a vanished id must say so before the app
        // quietly corrects it to Graphite.
        for warning in theme::set_theme(&self.cfg.theme) {
            self.log(StatusKind::Warning, warning);
        }
        if !self
            .theme_choices
            .iter()
            .any(|(id, _)| theme::same_id(id, &self.cfg.theme))
        {
            self.cfg.theme = "graphite".to_string();
        }
        theme::apply_style(ctx);
        self.mark_dirty();
        ctx.request_repaint();
    }

    fn capture_modal(&mut self, ctx: &egui::Context) {
        let Some(mut capture) = self.capture.take() else {
            return;
        };
        let mut save = false;
        let mut clear = false;

        // Read the keyboard directly so the global hotkey wins over widgets. The
        // events are walked inside the closure: cloning the frame's event list
        // bought nothing when only the resulting chord matters.
        let (escape, mut picked) = ctx.input(|input| {
            let mut escape = false;
            let mut picked: Option<Option<Hotkey>> = None;
            for event in &input.events {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                if *key == Key::Escape {
                    escape = true;
                    continue;
                }
                if (*key == Key::Backspace || *key == Key::Delete)
                    && mods_from_egui(modifiers).is_empty()
                {
                    picked = Some(None);
                    continue;
                }
                if let Some(hotkey) = Hotkey::from_egui(*key, modifiers) {
                    picked = Some(Some(hotkey));
                }
            }
            (escape, picked)
        });
        // The shell consumes Win chords (`Win+X`) before this window sees a key
        // event, so egui reports nothing at all for them: fall back to the
        // physical keyboard, which is what the hook matches against (B8).
        if picked.is_none() {
            picked = held_chord().map(Some);
        }
        let mut close = escape;
        if let Some(picked) = picked {
            capture.current = picked;
        }

        let (title, subject) = match capture.target {
            CaptureTarget::Bin(id) => ("Set hotkey", format!("\"{}\"", self.bin_name(id))),
            CaptureTarget::StopAll => (
                "Set stop-all hotkey",
                "Stops every playing sound".to_string(),
            ),
        };
        // A taken chord cannot be saved (FR-5.7.5). `chord_owner` owns the rules,
        // so the dialog, the rebind and the stop-all path all agree.
        let conflict = capture.current.and_then(|hotkey| {
            let editing = match capture.target {
                CaptureTarget::Bin(id) => ChordOwner::Sound(id),
                CaptureTarget::StopAll => ChordOwner::StopAll,
            };
            chord_owner(
                self.chord_bins(),
                self.stop_all_chord(),
                hotkey,
                Some(editing),
            )
            .map(|owner| self.owner_label(owner))
        });
        // A blocked chord is never allowed (F5): the dialog refuses it with the
        // one message, and the load path unbinds one a hand-edited config let in.
        let blocked = capture.current.and_then(blocked_reason);

        let content = self.content_rect;
        modal_shell(
            ctx,
            content,
            Id::unique("capture_modal"),
            400.0,
            MODAL_MARGIN,
            &mut close,
            |ui, dismiss| {
                modal_header(ui, title, Id::unique("capture_close"), dismiss);
                ui.label(RichText::new(subject).size(13.0).color(theme::muted()));
                ui.add_space(12.0);

                let box_rect =
                    Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), 96.0));
                let painter = ui.painter();
                painter.rect_filled(
                    box_rect,
                    CornerRadius::same(theme::RADIUS_MD),
                    theme::field(),
                );
                painter.rect_stroke(
                    box_rect,
                    CornerRadius::same(theme::RADIUS_MD),
                    Stroke::new(1.0_f32, theme::border()),
                    StrokeKind::Inside,
                );
                let label = capture
                    .current
                    .map(|h| h.label())
                    .unwrap_or_else(|| "Press a key combination...".to_string());
                let color = if capture.current.is_some() {
                    theme::accent()
                } else {
                    theme::faint()
                };
                painter.text(
                    box_rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    theme::ui_font(26.0),
                    color,
                );
                ui.allocate_space(box_rect.size());

                ui.add_space(6.0);
                if let Some(blocked) = &blocked {
                    ui.label(RichText::new(blocked).size(12.5).color(theme::red()));
                } else if let Some(conflict) = &conflict {
                    ui.label(
                        RichText::new(format!("Already used by {conflict}"))
                            .size(12.5)
                            .color(theme::red()),
                    );
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let can_save = conflict.is_none() && blocked.is_none();
                    if accent_button_enabled(ui, "Save", Vec2::new(100.0, 32.0), can_save).clicked()
                        && can_save
                    {
                        save = true;
                    }
                    if ghost_button(ui, "Cancel", Vec2::new(100.0, 32.0))
                        .on_hover_text("Esc")
                        .clicked()
                    {
                        *dismiss = true;
                    }
                    if ghost_button(ui, "Clear", Vec2::new(84.0, 32.0)).clicked() {
                        clear = true;
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Press `Esc` to cancel")
                        .size(10.5)
                        .color(theme::faint()),
                );
                ui.add_space(2.0);
            },
        );

        if close {
            return;
        }
        if save {
            let mut log_line = None;
            match capture.target {
                CaptureTarget::Bin(id) => {
                    if let Some(hotkey) = capture.current {
                        // A fresh binding starts every member with the global RAM
                        // preference.
                        let preload = self.cfg.preload_hotkey_sounds;
                        if let Some(bin) = self.bins.iter_mut().find(|bin| bin.id == id) {
                            if bin.hotkey.is_none() {
                                for member in &mut bin.members {
                                    member.ram = preload;
                                }
                            }
                            bin.hotkey = Some(hotkey);
                            bin.refresh_hotkey_label();
                            log_line = Some(format!(
                                "Hotkey {} assigned to \"{}\"",
                                hotkey.label(),
                                bin.name
                            ));
                        }
                    } else if let Some((name, _)) = self.clear_bin_hotkey(id) {
                        log_line = Some(format!("Hotkey cleared for \"{name}\""));
                    }
                }
                CaptureTarget::StopAll => {
                    self.stop_all = capture.current;
                    log_line = Some(match capture.current {
                        Some(hotkey) => format!("Stop-all hotkey set to {}", hotkey.label()),
                        None => "Stop-all hotkey cleared".to_string(),
                    });
                }
            }
            if let Some(line) = log_line {
                self.log(StatusKind::Info, line);
            }
            self.sync_active_library();
            self.mark_dirty();
            return;
        }
        if clear {
            match capture.target {
                CaptureTarget::Bin(id) => {
                    if let Some((name, _)) = self.clear_bin_hotkey(id) {
                        self.log(StatusKind::Info, format!("Hotkey cleared for \"{name}\""));
                    }
                }
                CaptureTarget::StopAll => {
                    self.stop_all = None;
                    self.log(StatusKind::Info, "Stop-all hotkey cleared");
                }
            }
            self.sync_active_library();
            self.mark_dirty();
            return;
        }
        self.capture = Some(capture);
    }

    fn rename_modal(&mut self, ctx: &egui::Context) {
        let Some(mut renaming) = self.renaming.take() else {
            return;
        };
        let mut close = false;
        let mut commit = false;
        let is_library = matches!(renaming.target, RenameTarget::Library(_));
        let title = if is_library {
            "Rename library"
        } else {
            "Rename bin"
        };

        let content = self.content_rect;
        modal_shell(
            ctx,
            content,
            Id::unique("rename_modal"),
            380.0,
            MODAL_MARGIN,
            &mut close,
            |ui, dismiss| {
                modal_header(ui, title, Id::unique("rename_close"), dismiss);
                ui.add_space(8.0);
                let response = ui.add_sized(
                    [ui.available_width(), 34.0],
                    TextEdit::singleline(&mut renaming.buffer),
                );
                if renaming.focus {
                    response.request_focus();
                    renaming.focus = false;
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    commit = true;
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if accent_button(ui, "Save", Vec2::new(90.0, 32.0)).clicked() {
                        commit = true;
                    }
                    if ghost_button(ui, "Cancel", Vec2::new(90.0, 32.0)).clicked() {
                        *dismiss = true;
                    }
                });
            },
        );

        if commit {
            let name = renaming.buffer.trim().to_string();
            if name.is_empty() {
                self.log(StatusKind::Warning, "Name cannot be empty");
                self.renaming = Some(renaming);
                return;
            }
            match renaming.target {
                RenameTarget::Bin(id) => {
                    let mut old_name = None;
                    if let Some(bin) = self.bins.iter_mut().find(|bin| bin.id == id) {
                        old_name = Some(std::mem::replace(&mut bin.name, name));
                        bin.refresh_labels();
                    }
                    if let Some(old) = old_name {
                        self.log(StatusKind::Info, format!("Renamed \"{old}\""));
                    }
                }
                RenameTarget::Library(id) => {
                    let duplicate = self.libraries.iter().any(|library| {
                        library.id != id && library.name.eq_ignore_ascii_case(&name)
                    });
                    if duplicate {
                        self.log(
                            StatusKind::Warning,
                            format!("A library named \"{name}\" already exists"),
                        );
                        self.renaming = Some(renaming);
                        return;
                    }
                    let mut old_name = None;
                    if let Some(library) = self.libraries.iter_mut().find(|l| l.id == id) {
                        old_name = Some(std::mem::replace(&mut library.name, name));
                    }
                    if let Some(old) = old_name {
                        self.log(StatusKind::Info, format!("Renamed library \"{old}\""));
                    }
                }
            }
            self.mark_dirty();
            return;
        }
        if !close {
            self.renaming = Some(renaming);
        }
    }

    /// The per-file trim dialog (FR-5.3.17). A value editor, not a live control:
    /// the slider and the numeric field only edit `GainState::db`, and OK is the
    /// one thing that reaches the file — Cancel, Esc, the header X and a backdrop
    /// click leave the trim untouched.
    fn gain_modal(&mut self, ctx: &egui::Context) {
        let Some(mut gain) = self.gaining.take() else {
            return;
        };
        // A bin can leave the board while the dialog is open (undo, import swap):
        // there is nothing to trim then, so the dialog just closes.
        let Some(name) = self
            .member(gain.member_id)
            .map(|member| member.name.clone())
        else {
            return;
        };

        let mut close = false;
        let mut commit = false;

        let content = self.content_rect;
        modal_shell(
            ctx,
            content,
            Id::unique("gain_modal"),
            GAIN_MODAL_WIDTH,
            MODAL_MARGIN,
            &mut close,
            |ui, dismiss| {
                modal_header(ui, "Set gain", Id::unique("gain_close"), dismiss);
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(RichText::new(name).size(13.0).color(theme::muted()))
                        .truncate(),
                );
                ui.add_space(10.0);

                // Slider and field are one value: whichever moves, `gain.db`
                // follows. Nothing is applied while dragging.
                let mut db = gain.db;
                ui.spacing_mut().slider_width = ui.available_width() - 4.0;
                let slider = theme::accent_slider(ui, |ui| {
                    ui.add(
                        egui::Slider::new(&mut db, GAIN_DIALOG_RANGE)
                            .step_by(GAIN_DIALOG_STEP_DB as f64)
                            .fixed_decimals(1)
                            .show_value(false),
                    )
                });
                if slider.changed() {
                    gain.set_db(db);
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Gain").size(12.5).color(theme::muted()));
                    let field = ui.add_sized(
                        [GAIN_FIELD_W, GAIN_FIELD_H],
                        TextEdit::singleline(&mut gain.text).align(Align2::RIGHT_CENTER),
                    );
                    if gain.focus {
                        field.request_focus();
                        gain.focus = false;
                    }
                    if field.changed() {
                        gain.edit_text();
                    }
                    // Leaving the field rewrites it from the pending value, so
                    // what stays on screen is always a value OK would commit.
                    if field.lost_focus() {
                        gain.text = format_gain_db(gain.db);
                        if ui.input(|i| i.key_pressed(Key::Enter)) {
                            commit = true;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{} to {}, {} dB steps",
                        format_gain_db(SOUND_GAIN_MIN_DB),
                        format_gain_db(SOUND_GAIN_MAX_DB),
                        GAIN_DIALOG_STEP_DB
                    ))
                    .size(11.5)
                    .color(theme::faint()),
                );

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if accent_button(ui, "OK", Vec2::new(90.0, 32.0)).clicked() {
                        commit = true;
                    }
                    if ghost_button(ui, "Cancel", Vec2::new(90.0, 32.0)).clicked() {
                        *dismiss = true;
                    }
                });
            },
        );

        if commit {
            // A number in the field wins (the user may have typed and pressed OK
            // without leaving it); otherwise the pending slider value stands.
            let db = parse_gain_db(&gain.text).unwrap_or(gain.db);
            self.set_member_gain(gain.member_id, db);
            return;
        }
        if !close {
            self.gaining = Some(gain);
        }
    }

    fn log_modal(&mut self, ctx: &egui::Context) {
        if !self.show_log {
            return;
        }
        let mut close = false;
        // Paint straight from the log: copying every entry into a fresh list each
        // frame was the whole cost of this dialog.
        let statuses = &self.statuses;
        let content = self.content_rect;
        modal_shell(
            ctx,
            content,
            Id::unique("log_modal"),
            520.0,
            MODAL_MARGIN_COMPACT,
            &mut close,
            |ui, dismiss| {
                modal_header(ui, "Activity log", Id::unique("log_close"), dismiss);
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(380.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if statuses.is_empty() {
                            ui.label(RichText::new("No activity yet.").color(theme::faint()));
                        }
                        for entry in statuses.iter().rev() {
                            let secs = entry.at.elapsed().as_secs();
                            let when = if secs < 60 {
                                format!("{secs}s ago")
                            } else {
                                format!("{}m ago", secs / 60)
                            };
                            let when_w = ui
                                .painter()
                                .layout_no_wrap(when.clone(), theme::ui_font(10.0), theme::faint())
                                .size()
                                .x
                                + ui.spacing().item_spacing.x;
                            ui.horizontal_top(|ui| {
                                status_dot(ui, entry.kind.color());
                                let label_w =
                                    (ui.available_width() - when_w - ui.spacing().item_spacing.x)
                                        .max(0.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(label_w, 18.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&entry.text).size(12.5).color(
                                                    if entry.kind == StatusKind::Error {
                                                        theme::red()
                                                    } else {
                                                        theme::text()
                                                    },
                                                ),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(when).size(10.0).color(theme::faint()));
                                });
                            });
                            ui.add_space(2.0);
                        }
                    });
            },
        );
        if close {
            self.show_log = false;
        }
    }

    /// The merge/insertion hint while a card drag is live (design §9): the target
    /// card tints with `+N`, or a line shows where the block will land. `Alt`
    /// always shows the line.
    fn drag_target(&self, ctx: &egui::Context) {
        let Some(drag) = &self.drag else {
            return;
        };
        let Some(pointer) = ctx.pointer_latest_pos() else {
            return;
        };
        let alt = ctx.input(|input| input.modifiers.alt);
        let layout = match self.cfg.layout {
            SoundLayout::Grid => ItemLayout::Grid,
            SoundLayout::List => ItemLayout::List,
        };
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("drag_target")));
        match drop_landing(
            &self.tab_rects,
            &self.card_rects,
            &self.row_rects,
            pointer,
            alt,
            layout,
            self.board_view,
        ) {
            Some(DropLanding::Merge(target)) if !drag.ids.contains(&target) => {
                if let Some((_, rect)) = self
                    .card_rects
                    .iter()
                    .chain(self.row_rects.iter())
                    .find(|(id, _)| *id == target)
                {
                    // A list row's surface radius is MD; the shared overlay must
                    // not bulge past its corners.
                    let radius = CornerRadius::same(match layout {
                        ItemLayout::Grid => theme::RADIUS_LG,
                        ItemLayout::List => theme::RADIUS_MD,
                    });
                    painter.rect_filled(*rect, radius, theme::alpha(theme::accent(), 36));
                    painter.rect_stroke(
                        *rect,
                        radius,
                        Stroke::new(2.0_f32, theme::accent()),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        format!("+{}", drag.ids.len()),
                        theme::medium(22.0),
                        theme::text(),
                    );
                }
            }
            Some(DropLanding::Insert { target, side }) => {
                if let Some((_, rect)) = self
                    .card_rects
                    .iter()
                    .chain(self.row_rects.iter())
                    .find(|(id, _)| *id == target)
                {
                    let (start, end, offset) = match (layout, side) {
                        (ItemLayout::Grid, DropSide::Before) => {
                            (rect.left_top(), rect.left_bottom(), Vec2::new(-4.0, 0.0))
                        }
                        (ItemLayout::Grid, DropSide::After) => {
                            (rect.right_top(), rect.right_bottom(), Vec2::new(4.0, 0.0))
                        }
                        (ItemLayout::List, DropSide::Before) => {
                            (rect.left_top(), rect.right_top(), Vec2::new(0.0, -3.0))
                        }
                        (ItemLayout::List, DropSide::After) => {
                            (rect.left_bottom(), rect.right_bottom(), Vec2::new(0.0, 3.0))
                        }
                    };
                    let clamp = |point: Pos2| {
                        Pos2::new(
                            point.x.clamp(
                                self.board_view.left(),
                                (self.board_view.right() - 7.0).max(self.board_view.left()),
                            ),
                            point
                                .y
                                .clamp(self.board_view.top(), self.board_view.bottom()),
                        )
                    };
                    painter.line_segment(
                        [clamp(start + offset), clamp(end + offset)],
                        Stroke::new(3.0_f32, theme::accent()),
                    );
                }
            }
            _ => {}
        }
        // Only a live drag needs another frame. A stale `drag` (release outside
        // the undecorated window, where no `drag_stopped` event arrives) would
        // otherwise request repaints forever and break the idle cadence.
        if ctx.input(|i| i.pointer.primary_down()) {
            ctx.request_repaint();
        }
    }

    fn drag_ghost(&mut self, ctx: &egui::Context) {
        let Some(drag) = &self.drag else {
            return;
        };
        let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        if !ctx.input(|i| i.pointer.primary_down()) {
            return;
        }
        let size = Vec2::new(drag.size.x.min(260.0), 64.0);
        let rect = Rect::from_min_size(pointer + Vec2::new(12.0, 12.0), size);
        let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("drag_ghost")));
        painter.rect(
            rect,
            CornerRadius::same(theme::RADIUS_LG),
            theme::alpha(theme::card_hover(), 235),
            Stroke::new(1.0_f32, theme::accent()),
            StrokeKind::Inside,
        );
        painter.text(
            rect.left_top() + Vec2::new(12.0, 22.0),
            Align2::LEFT_CENTER,
            &drag.name,
            theme::ui_font(17.0),
            theme::text(),
        );
        if !drag.hotkey.is_empty() {
            painter.text(
                rect.left_bottom() + Vec2::new(12.0, -16.0),
                Align2::LEFT_CENTER,
                &drag.hotkey,
                theme::ui_font(12.0),
                theme::muted(),
            );
        }
    }

    fn draw_drop_overlay(&mut self, ctx: &egui::Context) {
        if self.show_settings || self.modal_open() {
            return;
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if !hovering || self.drag.is_some() {
            return;
        }
        let screen = ctx.content_rect();
        let painter =
            ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("drop_overlay")));
        painter.rect_filled(screen, CornerRadius::ZERO, theme::alpha(theme::bg(), 220));
        painter.rect_stroke(
            screen.shrink(18.0),
            CornerRadius::same(theme::RADIUS_XL),
            Stroke::new(2.0_f32, theme::accent()),
            StrokeKind::Inside,
        );
        painter.text(
            screen.center() - Vec2::new(0.0, 10.0),
            Align2::CENTER_CENTER,
            "Drop to add sounds",
            theme::ui_font(34.0),
            theme::text(),
        );
        painter.text(
            screen.center() + Vec2::new(0.0, 28.0),
            Align2::CENTER_CENTER,
            "Drop on a card to add to that bin, or anywhere else for new bins",
            theme::ui_font(15.0),
            theme::muted(),
        );
    }

    fn handle_resize(&mut self, ctx: &egui::Context) {
        use eframe::egui::viewport::ResizeDirection;
        use eframe::egui::CursorIcon;

        // A modal owns the pointer too: no edge resize may start behind it.
        if self.modal_open() {
            return;
        }
        let Some(pos) = ctx.pointer_hover_pos() else {
            return;
        };
        let screen = ctx.content_rect();
        let margin = 6.0;
        // The window buttons are flush with the right edge, so the close button's
        // last pixels sat inside the resize band and could swallow its release.
        let over_window_buttons = pos.y <= screen.top() + TITLEBAR_HEIGHT
            && pos.x >= screen.right() - 3.0 * WINDOW_BUTTON_W;
        let left = pos.x <= screen.left() + margin;
        let right = !over_window_buttons && pos.x >= screen.right() - margin;
        let top = pos.y <= screen.top() + margin;
        let bottom = pos.y >= screen.bottom() - margin;
        if !(left || right || top || bottom) {
            return;
        }

        let (direction, cursor) = match (left, right, top, bottom) {
            (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
            (_, true, true, _) => (ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
            (true, _, _, true) => (ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
            (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
            (true, _, _, _) => (ResizeDirection::West, CursorIcon::ResizeHorizontal),
            (_, true, _, _) => (ResizeDirection::East, CursorIcon::ResizeHorizontal),
            (_, _, true, _) => (ResizeDirection::North, CursorIcon::ResizeVertical),
            (_, _, _, true) => (ResizeDirection::South, CursorIcon::ResizeVertical),
            _ => return,
        };
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }

    /// Whether a modal owns the keyboard and the pointer. Every one of them sits
    /// above the board, so shortcuts and pointer work must stand down.
    fn modal_open(&self) -> bool {
        self.capture.is_some()
            || self.renaming.is_some()
            || self.gaining.is_some()
            || self.deleting.is_some()
            || self.importing.is_some()
            || self.confirm_reset
            || self.show_log
    }

    fn global_shortcuts(&mut self, ctx: &egui::Context) {
        // A modal owns the keyboard; each one handles its own keys. The activity
        // log is a modal too, so its Esc goes through the same topmost-only path.
        if self.modal_open() {
            return;
        }
        // An open context menu or ComboBox popup owns the board shortcuts: Delete
        // and Ctrl+G must not act on the selection behind the menu.
        if ctx.any_popup_open() {
            return;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::Comma)) {
            if self.show_settings {
                self.close_settings(ctx);
            } else {
                self.open_settings(ctx);
            }
            return;
        }

        // Whether a text field owns the keyboard. Everything below that changes
        // the board is suppressed while that is true; only quitting and the
        // settings toggle above stay available. A focused button or card does not
        // count: egui focuses every clickable widget under Tab, and treating that
        // as "typing" silently disabled Delete/Space/F2 with no visible focus.
        let typing = ctx.text_edit_focused();

        // Esc is a universal "back": leave the current overlay, then cancel a
        // drag, clear a search, and only then stop playback. An open popup was
        // already left to egui above.
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.show_settings {
                self.close_settings(ctx);
            } else if self.open_bin.is_some() {
                self.open_bin = None;
            } else if self.drag.is_some() {
                self.drag = None;
            } else if !self.search.is_empty() {
                self.search.clear();
            } else if !self.selection.is_empty() && !typing {
                self.selection.clear();
            } else if !typing {
                self.engine.stop_all();
                self.log(StatusKind::Info, "Stopped all sounds");
            }
            ctx.request_repaint();
            return;
        }

        // Quitting is always available (except inside a modal, handled above).
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::Q)) {
            self.quit = true;
            self.save_now();
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }

        if self.show_settings || typing {
            return;
        }

        // Ctrl+Tab / Ctrl+Shift+Tab cycle the library tabs (F2). Off by
        // default: while it is off the chords are never consumed, so they keep
        // whatever meaning the focused app or egui gives them.
        if self.cfg.cycle_tabs_ctrl_tab {
            // Most specific first: `consume_key` ignores extra Shift, so
            // Ctrl+Shift+Tab would otherwise be eaten by the Ctrl+Tab match.
            let (previous, next) = ctx.input_mut(|input| {
                (
                    input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
                    input.consume_key(Modifiers::CTRL, Key::Tab),
                )
            });
            let step = match (next, previous) {
                (true, _) => 1,
                (_, true) => -1,
                _ => 0,
            };
            if step != 0 {
                if let Some(id) = cycle_library(&self.libraries, self.active_library, step) {
                    // The tab-click path, not a copy of it.
                    self.switch_library(id);
                }
                // egui reads Tab for focus navigation at the start of the pass,
                // before `update` runs, so the chord we just consumed has
                // already queued a "focus the next widget" move. Left alone it
                // lands on the first clickable widget, which then paints its
                // active skin and makes the next press look like typing — the
                // chord died until the window was clicked (G3). Parking the
                // focus on an id no widget owns cancels the grant; `update`
                // clears it again once the pass has painted.
                ctx.memory_mut(|memory| memory.request_focus(Id::unique(TAB_FOCUS_BLOCK)));
                return;
            }
        }

        let (open, open_one, find, toggle_layout, undo, delete, space, f2, group) =
            ctx.input(|i| {
                (
                    i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(Key::O),
                    i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(Key::O),
                    i.modifiers.ctrl && i.key_pressed(Key::F),
                    i.modifiers.ctrl && i.key_pressed(Key::L),
                    i.modifiers.ctrl && i.key_pressed(Key::Z),
                    i.key_pressed(Key::Delete),
                    i.key_pressed(Key::Space),
                    i.key_pressed(Key::F2),
                    i.modifiers.ctrl && i.key_pressed(Key::G),
                )
            });

        if open {
            self.open_file_dialog();
        }
        if open_one {
            self.add_sounds_as_one_bin();
        }
        if group {
            let ids = self.selection.ids.clone();
            self.group_bins(&ids);
        }
        if find {
            self.focus_search = true;
        }
        if toggle_layout {
            self.toggle_layout();
        }
        if undo {
            self.undo_remove();
        }
        if delete {
            let ids = self.selection.ids.clone();
            self.remove_bins(&ids);
        }
        if space {
            if let Some(id) = self.selection.focus() {
                // Space plays what is focused; only a plain click collapses the
                // selection to one bin (SPEC §7).
                self.play_bin_focused(id);
            }
        }
        if f2 {
            if let Some(id) = self.selection.single() {
                if let Some(bin) = self.bins.iter().find(|bin| bin.id == id) {
                    self.renaming = Some(RenameState {
                        target: RenameTarget::Bin(id),
                        buffer: bin.name.clone(),
                        focus: true,
                    });
                }
            }
        }
    }

    fn open_settings(&mut self, ctx: &egui::Context) {
        self.show_settings = true;
        self.settings_opened = Instant::now();
        self.settings_tab_fade = Instant::now();
        self.focus_search = false;
        ctx.memory_mut(|memory| memory.stop_text_input());
        ctx.request_repaint();
    }

    fn close_settings(&mut self, ctx: &egui::Context) {
        self.show_settings = false;
        self.focus_search = false;
        ctx.memory_mut(|memory| memory.stop_text_input());
        self.page_fade = Instant::now();
        ctx.request_repaint();
    }

    fn tick(&mut self, ctx: &egui::Context) {
        self.poll_loop_state();
        self.refresh_loop_missing(false);
        self.save_debounced();
        self.update_tray_tip();

        // Meter motion needs ~30 fps; idle settles to one frame per second.
        let levels = self.engine.take_levels();
        let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.2);
        let now = Instant::now();
        for slot in [Slot::Monitor, Slot::Cable] {
            let index = slot.index();
            let (Some(&level), Some(db), Some(peak_db), Some(peak_at)) = (
                levels.get(index),
                self.meter_db.get_mut(index),
                self.meter_peak_db.get_mut(index),
                self.meter_peak_at.get_mut(index),
            ) else {
                continue;
            };
            smooth_meter(db, peak_db, peak_at, level, dt, now);
        }

        let interval = self.repaint_interval();
        self.last_interval_ms = interval.as_millis() as u32;
        ctx.request_repaint_after(interval);
    }

    /// The per-frame work that must keep running with the window hidden:
    /// loop errors, the save debounce and the tray tooltip. Meter smoothing and
    /// painting are deliberately absent.
    fn hidden_tick(&mut self, ctx: &egui::Context) {
        self.poll_loop_state();
        self.refresh_loop_missing(false);
        self.save_debounced();
        self.update_tray_tip();
        // Drop whatever the device produced, so showing again never flashes a
        // stale peak.
        let _ = self.engine.take_levels();
        let interval = self.repaint_interval();
        self.last_interval_ms = interval.as_millis() as u32;
        ctx.request_repaint_after(interval);
    }

    /// One place decides when the next frame is due. `request_repaint()` from a
    /// real event always wins; this only covers idle motion and the hidden case.
    fn repaint_interval(&self) -> Duration {
        const ANIM: Duration = Duration::from_millis(33);
        const SETTINGS_AUDIO: Duration = Duration::from_millis(100);
        const IDLE: Duration = Duration::from_millis(1000);

        if self.hidden {
            return IDLE;
        }

        let now = Instant::now();
        let flashing = self
            .bins
            .iter()
            .any(|bin| bin.flash_until.map(|until| until > now).unwrap_or(false));
        let fading = self.page_fade.elapsed() < Duration::from_millis(90)
            || self.settings_opened.elapsed() < Duration::from_millis(90)
            || self.settings_tab_fade.elapsed() < Duration::from_millis(90);
        let moving = self.engine.is_playing()
            || self.meter_db.iter().any(|db| *db > -59.5)
            || self.meter_peak_db.iter().any(|db| *db > -59.5);

        let interval = match (
            self.show_settings && !flashing,
            moving || flashing || fading,
        ) {
            (_, false) => IDLE,
            (true, true) => SETTINGS_AUDIO,
            (false, true) => ANIM,
        };
        // A pending change must land within 700 ms of the change (FR-5.1.4),
        // so the idle cadence must not stretch it to a full second. The deadline
        // runs from the last save, which is never later than the change itself.
        if self.dirty {
            let remaining = SAVE_DEBOUNCE.saturating_sub(self.last_save.elapsed());
            return interval.min(remaining.max(Duration::from_millis(1)));
        }
        interval
    }

    fn poll_loop_state(&mut self) {
        let previous_loop = self.loop_state.clone();
        self.loop_state = self.engine.loop_state();
        stats::set_loop(match self.loop_state {
            LoopState::Idle => 0,
            LoopState::Playing => 1,
            LoopState::Error(_) => 2,
        });
        if let LoopState::Error(message) = &self.loop_state {
            if !matches!(previous_loop, LoopState::Error(_)) {
                let message = message.clone();
                self.log(StatusKind::Error, format!("Loop track: {message}"));
            }
        }
    }

    fn save_debounced(&mut self) {
        if self.dirty && self.last_save.elapsed() > SAVE_DEBOUNCE {
            self.save_now();
        }
    }

    fn update_tray_tip(&mut self) {
        let now = Instant::now();
        if now < self.next_tip {
            return;
        }
        self.next_tip = now + Duration::from_secs(3);
        // The voice list is tiny and can briefly hold one id twice (a retrigger
        // before the fade-out finishes), so each id counts once. Counting the
        // ids directly beats building a set per call.
        let active = self.engine.active();
        let mut playing = 0usize;
        for (index, voice) in active.iter().enumerate() {
            if !active[..index]
                .iter()
                .any(|earlier| earlier.sound_id == voice.sound_id)
            {
                playing += 1;
            }
        }
        let total = self.bins.len();
        let state = (playing, total);
        if self.last_tip == Some(state) {
            return;
        }
        self.last_tip = Some(state);
        let tip = if playing > 0 {
            format!("{APP_NAME} - {playing} playing")
        } else {
            format!("{APP_NAME} - {total} bins")
        };
        self.hotkeys.set_tooltip(tip);
    }
}

impl eframe::App for App {
    /// Non-paint work: events, shortcuts, timers, saves. eframe calls this even
    /// while the window is hidden, and painting is not allowed here.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        // Detect the settings screen opening so its fade starts from zero.
        if self.show_settings && !self.settings_was_open {
            self.settings_opened = Instant::now();
            self.settings_tab_fade = Instant::now();
            self.focus_search = false;
            self.invalidate_playback_stats();
            ctx.memory_mut(|memory| memory.stop_text_input());
        }
        self.settings_was_open = self.show_settings;

        // A dialog owns the keyboard. egui's Modal does not clear text focus, so
        // a focused search field would keep receiving keystrokes behind it (and
        // behind the capture dialog, bind a chord *and* type into search). The
        // rename/gain modals are excluded: their own TextEdit took the focus when
        // they painted, so stopping text input here would break those dialogs.
        let modal = self.modal_open();
        if modal && !self.modal_was_open && self.renaming.is_none() && self.gaining.is_none() {
            ctx.memory_mut(|memory| memory.stop_text_input());
        }
        self.modal_was_open = modal;

        // Debounce filtering: typing must never re-scan the whole library per
        // keystroke, and a huge library must never block the frame.
        let typed = self.search.trim().to_lowercase();
        if typed.is_empty() {
            self.filter_needle.clear();
            self.search_pending = None;
        } else if typed != self.filter_needle {
            match self.search_pending {
                Some(started) if started.elapsed() >= Duration::from_millis(120) => {
                    self.filter_needle = typed;
                    self.search_pending = None;
                }
                Some(_) => ctx.request_repaint_after(Duration::from_millis(60)),
                None => {
                    self.search_pending = Some(Instant::now());
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
            }
        } else {
            self.search_pending = None;
        }
        self.poll_events(ctx);
        self.handle_close_request(ctx);
        if self.quit {
            return;
        }
        // The custom title bar hides decorations, so honor an OS minimize as
        // well (taskbar button, Win+D) when the user asked to minimize to tray.
        self.handle_os_minimize(ctx);

        // Nothing on screen: eframe calls `ui` for the root viewport while
        // minimized in this version, so keep the logic-only path explicit.
        if self.hidden {
            self.hidden_tick(ctx);
            stats::record_frame(frame_start.elapsed(), true, self.last_interval_ms);
            return;
        }

        self.global_shortcuts(ctx);
        self.handle_resize(ctx);
        self.tick(ctx);
    }

    /// The paint pass. The given `Ui` covers the whole window with no margin.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.quit || self.hidden {
            return;
        }
        let frame_start = Instant::now();
        let ctx = ui.ctx().clone();

        let screen = ctx.content_rect();
        let titlebar_rect =
            Rect::from_min_size(screen.min, Vec2::new(screen.width(), TITLEBAR_HEIGHT));
        let status_rect = Rect::from_min_max(
            Pos2::new(screen.left(), screen.bottom() - 34.0),
            screen.right_bottom(),
        );

        egui::Panel::top("titlebar")
            .exact_size(TITLEBAR_HEIGHT)
            .frame(Frame::NONE.fill(theme::panel_deep()).inner_margin(Margin {
                left: 12,
                // No right margin: the window buttons reach the window edge.
                right: 0,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| self.title_bar(&ctx, ui));

        egui::Panel::bottom("statusbar")
            .exact_size(34.0)
            .frame(
                Frame::NONE
                    .fill(theme::panel_deep())
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| self.status_bar(ui));

        let side = if self.show_settings {
            egui::Panel::left("settings_rail")
                .resizable(false)
                .exact_size(200.0)
                .frame(Frame::NONE.fill(theme::panel_deep()).inner_margin(Margin {
                    left: 14,
                    right: 14,
                    top: 14,
                    bottom: 16,
                }))
                .show(ui, |ui| self.settings_rail(ui))
        } else {
            egui::Panel::right("sidebar")
                .resizable(false)
                .exact_size(SIDEBAR_WIDTH)
                .frame(
                    Frame::NONE
                        .fill(theme::panel())
                        // Extra bottom padding so the Settings button never sits
                        // flush against the status bar.
                        .inner_margin(Margin {
                            left: 14,
                            right: 14,
                            top: 12,
                            bottom: 22,
                        }),
                )
                .show(ui, |ui| self.side_panel(ui))
        };

        // Separator between the rail and the content. Clamp it to the area
        // between the title bar and the status bar so it never bleeds into the
        // status strip (which is drawn on top of the panel's layer).
        let divider = egui::Rangef::new(titlebar_rect.bottom() + 1.0, status_rect.top());
        let edge = if self.show_settings {
            side.response.rect.right()
        } else {
            side.response.rect.left()
        };

        let content_rect = if self.show_settings {
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(theme::bg()).inner_margin(Margin {
                    left: 28,
                    right: 28,
                    top: 20,
                    bottom: 14,
                }))
                .show(ui, |ui| {
                    ui.painter().with_clip_rect(screen).vline(
                        edge,
                        divider,
                        Stroke::new(1.0_f32, theme::border()),
                    );
                    self.settings_content(&ctx, ui);
                })
                .response
                .rect
        } else {
            egui::CentralPanel::default()
                .frame(
                    Frame::NONE
                        .fill(theme::bg())
                        .inner_margin(Margin::symmetric(14, 10)),
                )
                .show(ui, |ui| {
                    ui.painter().with_clip_rect(screen).vline(
                        edge,
                        divider,
                        Stroke::new(1.0_f32, theme::border()),
                    );
                    self.main_page(ui);
                })
                .response
                .rect
        };
        // Modals centre on this rect rather than on the window (B13).
        self.content_rect = content_rect;

        // Window chrome: keep it below modals/drop overlays so popups are never
        // crossed by the title/status separators.
        let painter = ctx.layer_painter(LayerId::new(Order::Middle, Id::unique("chrome")));
        painter.hline(
            screen.x_range(),
            titlebar_rect.bottom(),
            Stroke::new(1.0_f32, theme::border()),
        );
        painter.hline(
            screen.x_range(),
            status_rect.top(),
            Stroke::new(1.0_f32, theme::border()),
        );
        painter.rect_stroke(
            screen.shrink(0.5),
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, theme::border()),
            StrokeKind::Inside,
        );

        self.draw_drop_overlay(&ctx);
        self.drag_target(&ctx);
        self.drag_ghost(&ctx);
        // Actions have been applied by now, so a drag that is still here with
        // the button up lost its release (no mouse capture on this window).
        // Drop the stale state instead of keeping hints alive until the next Esc.
        if self.drag.is_some() && !ctx.input(|i| i.pointer.primary_down()) {
            self.drag = None;
        }
        self.modals(&ctx);

        // Undo the focus block a Ctrl+Tab press parked in `global_shortcuts`
        // now that every widget has painted and the grant is cancelled.
        if ctx.memory(|memory| memory.focused()) == Some(Id::unique(TAB_FOCUS_BLOCK)) {
            ctx.memory_mut(|memory| memory.stop_text_input());
        }

        stats::record_frame(frame_start.elapsed(), false, self.last_interval_ms);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // The loop owns a decoder thread; stop it before the engine is dropped.
        self.engine.stop_loop();
        // `Drop` is only the fallback: `panic = "abort"` never runs it, so the
        // final write happens here too.
        let _ = self.persist();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.engine.stop_loop();
        self.cfg.active_library = self.active_library;
        let _ = self.persist();
    }
}

// ---------------------------------------------------------------------------
// Card / list drawing
// ---------------------------------------------------------------------------

/// `now - seconds`, or `now` when the machine has not been up that long.
///
/// `Instant::sub` panics if the result would be before the clock's origin, which
/// is reachable on a freshly booted Windows machine.
fn since(seconds: u64) -> Instant {
    Instant::now()
        .checked_sub(Duration::from_secs(seconds))
        .unwrap_or_else(Instant::now)
}

/// Lower-cased haystack for search: the bin name plus every member's file name.
fn bin_search_key(name: &str, members: &[Sound]) -> String {
    let mut key = name.to_lowercase();
    for member in members {
        key.push(' ');
        key.push_str(&member.name.to_lowercase());
    }
    key
}

impl Sound {
    /// Rebuild the cached strings the board paints from. Call after the path
    /// changes — this is the only place they are derived.
    fn refresh_labels(&mut self) {
        self.path_label = self.path.display().to_string();
    }
}

impl Bin {
    /// Rebuild the cached strings the board paints from. Call after the name, a
    /// member's path or the membership changes.
    fn refresh_labels(&mut self) {
        for member in &mut self.members {
            member.refresh_labels();
        }
        self.search_key = bin_search_key(&self.name, &self.members);
        self.refresh_hotkey_label();
    }

    /// The pill text only; a rebind changes nothing else, so it does not pay for
    /// the name/path rebuild.
    fn refresh_hotkey_label(&mut self) {
        self.hotkey_label = self.hotkey.map(|hotkey| hotkey.label());
    }
}

/// Duplicate-detection key for a sound file: the canonical path when it
/// resolves, the path as given otherwise, lower-cased because Windows paths
/// compare case-insensitively.
fn canonical_key(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_lowercase()
}

/// Sidecars the storage layer writes beside a live config file. `free_path`
/// appends `.2`…`.99` to a taken snapshot name, so those are covered too.
const CONFIG_SIDECARS: [&str; 4] = ["tmp", "bak", "corrupt", "staged"];

/// Export must not write over the app's own config or its recovery sidecars:
/// `write_text_atomic` would leave a parseable `.tmp` that the next launch
/// promotes, or clobber a numbered corrupt snapshot the user may need.
fn is_own_config_file(path: &Path, base: &Path) -> bool {
    if canonical_key(path.parent().unwrap_or(path)) != canonical_key(&base.join("config")) {
        return false;
    }
    let Some(name) = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
    else {
        return false;
    };
    [storage::settings_path(base), storage::libraries_path(base)]
        .iter()
        .any(|own| {
            let stem = own
                .file_name()
                .map(|stem| stem.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            name == stem
                || CONFIG_SIDECARS.iter().any(|suffix| {
                    let prefix = format!("{stem}.{suffix}");
                    name == prefix
                        || name
                            .strip_prefix(&format!("{prefix}."))
                            .is_some_and(|number| number.parse::<u32>().is_ok())
                })
        })
}

/// Claim `path` for this import batch; false when an earlier path already
/// claimed the same file.
fn claim_unique(claimed: &mut HashSet<String>, path: &Path) -> bool {
    claimed.insert(canonical_key(path))
}

/// First id free for a batch of new bins: past everything on the board, and never
/// below the counter that keeps a removed bin's id from coming back.
fn free_bin_id(bins: &[Bin], next_id: u64) -> u64 {
    next_id.max(bins.iter().map(|bin| bin.id).max().unwrap_or(0) + 1)
}

/// The same rule for the member id space.
fn free_member_id(bins: &[Bin], next_id: u64) -> u64 {
    next_id.max(
        bins.iter()
            .flat_map(|bin| bin.members.iter())
            .map(|member| member.id)
            .max()
            .unwrap_or(0)
            + 1,
    )
}

/// The folder all members' files share, when they share one, as the name for a
/// new bin. Mixed folders fall back to `New bin` at the call site.
fn common_parent_name(members: &[Sound]) -> Option<String> {
    let first = members.first()?.path.parent()?.to_path_buf();
    if !members.iter().all(|member| {
        member
            .path
            .parent()
            .map(|parent| parent == first)
            .unwrap_or(false)
    }) {
        return None;
    }
    first
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.trim().is_empty())
}

struct MergeOutcome {
    sources: Vec<UndoSource>,
    borrowed_hotkey: Option<Hotkey>,
    lines: Vec<String>,
}

/// Merge every source into `target` (design §10): append members in tab order,
/// skip duplicate member ids, let a target with no hotkey take the first source
/// chord, and remove the sources. The caller owns playback, selection and logs.
fn merge_into(bins: &mut Vec<Bin>, target_id: u64, source_ids: &[u64]) -> Option<MergeOutcome> {
    let mut indices: Vec<usize> = bins
        .iter()
        .enumerate()
        .filter(|(_, bin)| source_ids.contains(&bin.id) && bin.id != target_id)
        .map(|(index, _)| index)
        .collect();
    if indices.is_empty() || !bins.iter().any(|bin| bin.id == target_id) {
        return None;
    }
    indices.sort_unstable();
    let target_name = bins.iter().find(|bin| bin.id == target_id)?.name.clone();

    let mut sources = Vec::with_capacity(indices.len());
    let mut borrowed_hotkey = None;
    let mut lines = Vec::new();

    // Pull the sources out from the highest index down (so the earlier indices
    // stay valid), then merge them back in tab order.
    let mut extracted: Vec<(usize, Bin)> = Vec::with_capacity(indices.len());
    for &index in indices.iter().rev() {
        extracted.push((index, bins.remove(index)));
    }
    extracted.reverse();

    for (index, source) in extracted {
        let Some(target) = bins.iter_mut().find(|bin| bin.id == target_id) else {
            bins.insert(index, source);
            return None;
        };
        let mut contributed = Vec::new();
        let mut duplicates = 0usize;
        for member in &source.members {
            if target
                .members
                .iter()
                .any(|existing| existing.id == member.id)
            {
                duplicates += 1;
                continue;
            }
            target.members.push(member.clone());
            contributed.push(member.id);
        }
        if target.hotkey.is_none() {
            if let Some(hotkey) = source.hotkey {
                target.hotkey = Some(hotkey);
                target.refresh_hotkey_label();
                borrowed_hotkey = Some(hotkey);
            }
        }
        target.refresh_labels();
        let sounds = contributed.len();
        lines.push(format!(
            "Merged \"{}\" into \"{target_name}\" ({sounds} sound{}{})",
            source.name,
            if sounds == 1 { "" } else { "s" },
            if duplicates > 0 {
                format!(", {duplicates} duplicate skipped")
            } else {
                String::new()
            }
        ));
        sources.push(UndoSource {
            bin: source,
            index,
            contributed,
        });
    }

    Some(MergeOutcome {
        sources,
        borrowed_hotkey,
        lines,
    })
}

struct GroupOutcome {
    sources: Vec<(Bin, usize)>,
    count: usize,
}

/// Group the selected bins into `new_id` at the first selected position (design
/// §23): members in tab order, the first name, library and hotkey. The sources
/// come back with the undo.
fn group_into(bins: &mut Vec<Bin>, ids: &[u64], new_id: u64) -> Option<GroupOutcome> {
    let mut indices: Vec<usize> = bins
        .iter()
        .enumerate()
        .filter(|(_, bin)| ids.contains(&bin.id))
        .map(|(index, _)| index)
        .collect();
    if indices.len() < 2 {
        return None;
    }
    indices.sort_unstable();

    let first_index = indices[0];
    let new_name = bins[first_index].name.clone();
    let new_library = bins[first_index].library_id;
    let new_hotkey = indices.iter().find_map(|&index| bins[index].hotkey);
    let count = indices.len();

    let mut members: Vec<Sound> = Vec::new();
    for &index in &indices {
        members.extend(bins[index].members.iter().cloned());
    }
    let mut sources = Vec::with_capacity(count);
    for &index in indices.iter().rev() {
        sources.push((bins.remove(index), index));
    }
    sources.reverse();

    let mut bin = Bin {
        id: new_id,
        name: new_name,
        hotkey: new_hotkey,
        library_id: new_library,
        members,
        search_key: String::new(),
        hotkey_label: None,
        flash_until: None,
        playing_member: None,
        played_at: None,
    };
    bin.refresh_labels();
    let insert_at = first_index.min(bins.len());
    bins.insert(insert_at, bin);

    Some(GroupOutcome { sources, count })
}

/// A bin's only RAM-eligibility rule (FR-5.3.5 + FR-5.2.5): it needs a hotkey
/// and it has to be in the library whose hotkeys are bound. Everything else is
/// streamed from disk, so retention, preloading and the RAM controls all read
/// this one predicate. The per-file flag is a second, independent gate.
fn ram_eligible(bin: &Bin, active_library: u64) -> bool {
    bin.hotkey.is_some() && bin.library_id == active_library
}

/// Re-insert an undone delete at its old index and re-register every member with
/// playback.
///
/// The missing flag is judged from the restored path, so a healthy file comes back
/// healthy (the old code asked the board instead, which no longer held the sound,
/// and marked every restored sound missing).
fn restore_bins(bins: &mut Vec<Bin>, playback: &Playback, undo: Vec<(Bin, usize)>) -> Vec<u64> {
    let mut ids = Vec::with_capacity(undo.len());
    // Ascending original indices, inserted in that order, reproduce the list.
    for (bin, index) in undo {
        let index = index.min(bins.len());
        let id = bin.id;
        for member in &bin.members {
            playback.register(
                member.id,
                member.path.clone(),
                member.volume,
                member.gain_db,
            );
            // `Playback` owns the "is the file missing" decision. Re-registering
            // already set it from the restored path, so the message is refreshed
            // from that.
            let missing = playback.info(member.id).missing;
            playback.mark_missing(member.id, missing, None);
        }
        bins.insert(index, bin);
        ids.push(id);
    }
    ids
}

/// The sound id under the pointer, if any. The drag rects carry ids so a list
/// that shifted between paint and drop cannot move the wrong sound.
fn drop_target(rects: &[(u64, Rect)], pointer: Pos2) -> Option<u64> {
    rects
        .iter()
        .find(|(_, rect)| rect.contains(pointer))
        .map(|(id, _)| *id)
}

/// The half of the target the pointer is on: insertion goes before or after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropSide {
    Before,
    After,
}

/// What a released card drag lands on. A tab moves the bins to that library; a
/// card body merges them into it; `Alt` (or a gap) inserts before/after a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropLanding {
    Library(u64),
    Merge(u64),
    Insert { target: u64, side: DropSide },
}

/// Tabs win over the board: they sit outside it, so there is no overlap to
/// resolve — and the more specific target is the one the user aimed at.
fn drop_landing(
    tabs: &[(u64, Rect)],
    cards: &[(u64, Rect)],
    rows: &[(u64, Rect)],
    pointer: Pos2,
    alt: bool,
    layout: ItemLayout,
    view: Rect,
) -> Option<DropLanding> {
    if let Some(id) = drop_target(tabs, pointer) {
        return Some(DropLanding::Library(id));
    }
    // Outside the board's scroll view (sidebar, toolbar, status bar) a release
    // is a cancel: falling back to the nearest card would silently reorder.
    if !view.contains(pointer) {
        return None;
    }
    let items: &[(u64, Rect)] = match layout {
        ItemLayout::Grid => cards,
        ItemLayout::List => rows,
    };
    if let Some((id, rect)) = items.iter().find(|(_, rect)| rect.contains(pointer)) {
        if !alt {
            return Some(DropLanding::Merge(*id));
        }
        return Some(DropLanding::Insert {
            target: *id,
            side: side_of(rect, pointer, layout),
        });
    }
    // A gap, a margin or the empty area below the grid: insert at the nearest
    // card boundary in reading order.
    let (id, rect) = items.iter().min_by(|left, right| {
        distance2(left.1.center(), pointer)
            .partial_cmp(&distance2(right.1.center(), pointer))
            .unwrap_or(std::cmp::Ordering::Equal)
    })?;
    Some(DropLanding::Insert {
        target: *id,
        side: side_of(rect, pointer, layout),
    })
}

fn side_of(rect: &Rect, pointer: Pos2, layout: ItemLayout) -> DropSide {
    let center = rect.center();
    let before = match layout {
        ItemLayout::Grid => pointer.x < center.x,
        ItemLayout::List => pointer.y < center.y,
    };
    if before {
        DropSide::Before
    } else {
        DropSide::After
    }
}

fn distance2(center: Pos2, pointer: Pos2) -> f32 {
    let delta = center - pointer;
    delta.x * delta.x + delta.y * delta.y
}

/// The library `step` tabs away from `active`, wrapping at both ends. `None`
/// when there is nothing to cycle to (one library, or an unknown active id).
fn cycle_library(libraries: &[Library], active: u64, step: isize) -> Option<u64> {
    let count = libraries.len();
    if count < 2 {
        return None;
    }
    let index = libraries.iter().position(|library| library.id == active)?;
    let next = (index as isize + step).rem_euclid(count as isize) as usize;
    libraries.get(next).map(|library| library.id)
}

/// Move `ids` as one block so it sits before or after `target`, keeping the
/// block's relative order. Returns whether the board actually changed; a target
/// inside the block or missing from the board is skipped.
fn move_bins_block(bins: &mut Vec<Bin>, ids: &[u64], target: u64, side: DropSide) -> bool {
    if ids.is_empty() || ids.contains(&target) {
        return false;
    }
    if !bins.iter().any(|bin| bin.id == target) {
        return false;
    }
    let before: Vec<u64> = bins.iter().map(|bin| bin.id).collect();
    let mut moved: Vec<Bin> = Vec::with_capacity(ids.len());
    let mut rest: Vec<Bin> = Vec::with_capacity(bins.len());
    for bin in bins.drain(..) {
        if ids.contains(&bin.id) {
            moved.push(bin);
        } else {
            rest.push(bin);
        }
    }
    let Some(position) = rest.iter().position(|bin| bin.id == target) else {
        // Cannot happen — the target is on the board and not in the block — but
        // never drop bins if it does.
        rest.extend(moved);
        *bins = rest;
        return false;
    };
    let insert_at = position + usize::from(side == DropSide::After);
    for (offset, bin) in moved.into_iter().enumerate() {
        rest.insert(insert_at + offset, bin);
    }
    let after: Vec<u64> = rest.iter().map(|bin| bin.id).collect();
    *bins = rest;
    before != after
}

/// The `Deleted "<name>"` line for a library deletion: the name, plus the note the
/// caller has when there is something to report. An empty library has nothing to
/// move or remove, so it produces no note — and that is exactly the case deleted
/// without a dialog (FR-5.2.3).
fn library_deleted_line(label: &str, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("Deleted \"{label}\" - {note}"),
        None => format!("Deleted \"{label}\""),
    }
}

/// The note a removal puts after the library name. `None` when the library held no
/// bins: there is no count to report, so the line stops at the name.
fn library_removal_note(count: usize) -> Option<String> {
    (count > 0).then(|| {
        format!(
            "removed {count} bin{} from the board",
            if count == 1 { "" } else { "s" }
        )
    })
}

/// One meter slot's motion: instant attack, linear release, peak hold then fall.
/// Takes the slot's values directly so a length mismatch in the slot arrays can
/// never index out of bounds.
fn smooth_meter(
    db: &mut f32,
    peak_db: &mut f32,
    peak_at: &mut Instant,
    level: f32,
    dt: f32,
    now: Instant,
) {
    let target = if level > 0.000_01 {
        (20.0 * level.log10()).clamp(METER_FLOOR_DB, 0.0)
    } else {
        METER_FLOOR_DB
    };
    if target >= *db {
        *db = target;
    } else {
        *db = (*db - METER_RELEASE_DB_PER_SEC * dt)
            .max(target)
            .max(METER_FLOOR_DB);
    }
    if target >= *peak_db {
        *peak_db = target;
        *peak_at = now;
    } else if now.duration_since(*peak_at) > METER_PEAK_HOLD {
        *peak_db = (*peak_db - METER_PEAK_RELEASE_DB_PER_SEC * dt)
            .max(target)
            .max(METER_FLOOR_DB);
    }
}

fn settings_header(ui: &mut Ui, tab: SettingsTab) {
    ui.label(
        RichText::new(tab.title())
            .font(theme::medium(20.0))
            .color(theme::text()),
    );
}

fn settings_group(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    ui.label(
        RichText::new(title)
            .font(theme::medium(13.0))
            .color(theme::text()),
    );
    ui.add_space(SETTINGS_GROUP_TITLE_GAP);
    Frame::NONE
        .fill(theme::card())
        .stroke(Stroke::new(1.0_f32, theme::border_soft()))
        .corner_radius(theme::RADIUS_LG)
        .inner_margin(Margin::same(SETTINGS_CARD_PADDING))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
    ui.add_space(SETTINGS_GROUP_GAP);
}

/// Whether a settings row stacks its label above its control instead of sitting
/// beside it (narrow content column).
fn row_stacks(content_width: f32) -> bool {
    content_width < SETTINGS_ROW_STACK_W
}

/// Whether the content column is wide enough for the main column and the info
/// column side by side, with the main column still keeping its rows beside their
/// labels.
fn settings_two_columns(content_width: f32) -> bool {
    content_width >= SETTINGS_TWO_COLUMN_MIN_W
}

/// Width the main column gets when the info column is beside it.
fn settings_main_width(content_width: f32) -> f32 {
    content_width - SETTINGS_INFO_COL_W - SETTINGS_COLUMN_GAP
}

/// One settings row: the single geometry every settings page shares. The label
/// starts at the row's left edge, the control ends flush with its right edge, and
/// both are vertically centred in [`SETTINGS_ROW_H`]. `control_width` reserves the
/// control's column, so the label column never depends on which control happens
/// to be in the row. A detail line under the row starts at the same label origin
/// (see [`settings_detail`]). Rows stack below [`SETTINGS_ROW_STACK_W`].
///
/// The returned response covers the whole row, so a caller can hang a tooltip on
/// it instead of adding a paragraph under it.
fn settings_row(
    ui: &mut Ui,
    control_width: f32,
    add_label: impl FnOnce(&mut Ui),
    add_control: impl FnOnce(&mut Ui),
) -> egui::Response {
    if row_stacks(ui.available_width()) {
        settings_row_stacked(ui, add_label, add_control)
    } else {
        settings_row_inline(
            ui,
            control_width,
            SETTINGS_ROW_LABEL_MIN_W,
            add_label,
            add_control,
        )
    }
}

/// [`settings_row`] without the stack branch: the info column is narrower than
/// the stack breakpoint by design, and its short readouts stay on one line there.
/// `label_min` is the narrowest the label column may get (a page row and an info
/// row have different room).
fn settings_row_inline(
    ui: &mut Ui,
    control_width: f32,
    label_min: f32,
    add_label: impl FnOnce(&mut Ui),
    add_control: impl FnOnce(&mut Ui),
) -> egui::Response {
    let width = ui.available_width();
    let label_width = (width - control_width - SETTINGS_ROW_LABEL_GAP).max(label_min);
    ui.allocate_ui_with_layout(
        Vec2::new(width, SETTINGS_ROW_H),
        Layout::left_to_right(Align::Center),
        |ui| {
            // Every row is exactly one row height, whatever control it holds.
            ui.set_min_height(SETTINGS_ROW_H);
            // The gap between the label column and the control column is the
            // same const the reserve was computed from.
            ui.spacing_mut().item_spacing.x = SETTINGS_ROW_LABEL_GAP;
            ui.allocate_ui_with_layout(
                Vec2::new(label_width, SETTINGS_ROW_H),
                Layout::left_to_right(Align::Center),
                |ui| add_label(ui),
            );
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), SETTINGS_ROW_H),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = SETTINGS_CONTROL_GAP;
                    add_control(ui);
                },
            );
        },
    )
    .response
}

/// The narrow-content form of a row: the label above, the control below it,
/// right-aligned on the same edge.
fn settings_row_stacked(
    ui: &mut Ui,
    add_label: impl FnOnce(&mut Ui),
    add_control: impl FnOnce(&mut Ui),
) -> egui::Response {
    ui.vertical(|ui| {
        add_label(ui);
        ui.add_space(SETTINGS_STACK_LABEL_GAP);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), SETTINGS_ROW_H),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.set_min_height(SETTINGS_ROW_H);
                ui.spacing_mut().item_spacing.x = SETTINGS_CONTROL_GAP;
                add_control(ui);
            },
        );
    })
    .response
}

/// The label cell of a row: one line, ellipsised rather than wrapped so every
/// row keeps the one row height.
fn settings_row_label(ui: &mut Ui, title: &str) {
    ui.add(egui::Label::new(RichText::new(title).size(12.5).color(theme::text())).truncate());
}

/// One label/control row over [`settings_row`]. `control_width` reserves the
/// space the control needs; rows stack on a narrow content column.
fn settings_value(ui: &mut Ui, title: &str, control_width: f32, add_control: impl FnOnce(&mut Ui)) {
    settings_row(
        ui,
        control_width,
        |ui| settings_row_label(ui, title),
        add_control,
    );
}

/// [`settings_value`] that never stacks: for the info column, which is narrower
/// than the stack breakpoint on purpose.
fn settings_value_inline(
    ui: &mut Ui,
    title: &str,
    control_width: f32,
    add_control: impl FnOnce(&mut Ui),
) {
    settings_row_inline(
        ui,
        control_width,
        SETTINGS_INFO_LABEL_MIN_W,
        |ui| settings_row_label(ui, title),
        add_control,
    );
}

/// A read-only status row for the info column: the label at the row's left edge
/// and a status dot plus its text flush with the right edge, on the same geometry
/// as every editable row.
fn settings_status_row(ui: &mut Ui, title: &str, status: &str, color: Color32) {
    settings_row_inline(
        ui,
        SETTINGS_STATUS_W,
        SETTINGS_INFO_LABEL_MIN_W,
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(title).size(12.5).color(theme::muted())).truncate(),
            );
        },
        |ui| {
            // Right-to-left: the text ends at the row edge, the dot before it.
            // Reserve the dot's cell so a 3-digit readout cannot push it out.
            ui.allocate_ui_with_layout(
                Vec2::new((SETTINGS_STATUS_W - 18.0).max(0.0), 16.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(status).size(10.5).color(color)).truncate(),
                    );
                },
            );
            status_dot(ui, color);
        },
    );
}

/// One boolean setting: a [`settings_value`] row holding a switch. The value is
/// flipped in place; the return value says whether the user changed it, which is
/// when the caller applies the side effects and saves.
///
/// `mixed` paints the half-knob "some but not all" state (a value that is not
/// `true`, yet is not a plain `false` either); it never changes what a click does.
fn settings_toggle(
    ui: &mut Ui,
    id: Id,
    title: &str,
    value: &mut bool,
    mixed: bool,
    enabled: bool,
) -> bool {
    settings_toggle_hinted(ui, id, title, value, mixed, enabled, None)
}

/// [`settings_toggle`] with an explanation on the row instead of a paragraph
/// under it (the text policy's "show on demand").
fn settings_toggle_hinted(
    ui: &mut Ui,
    id: Id,
    title: &str,
    value: &mut bool,
    mixed: bool,
    enabled: bool,
    hint: Option<&str>,
) -> bool {
    let mut changed = false;
    let row = settings_row(
        ui,
        SETTINGS_SWITCH_SIZE.x,
        |ui| settings_row_label(ui, title),
        |ui| {
            changed = settings_switch(ui, id, value, mixed, enabled);
        },
    );
    if let Some(hint) = hint {
        row.on_hover_text(hint);
    }
    changed
}

/// The muted one-line explanation under a row. It starts at the row's label
/// origin — the card's content edge — which is the one indent every page shares.
fn settings_detail(ui: &mut Ui, text: impl Into<String>) {
    settings_detail_colored(ui, text, theme::faint());
}

/// [`settings_detail`] in a status colour (a missing loop file, a device note).
fn settings_detail_colored(ui: &mut Ui, text: impl Into<String>, color: Color32) {
    ui.add_space(SETTINGS_DETAIL_GAP);
    ui.label(RichText::new(text).size(10.5).color(color));
}

/// What a hotkey row asked for. The caller owns the capture modal and the
/// clearing, exactly as the sound cards do.
enum HotkeyRowAction {
    None,
    Capture,
    Clear,
}

/// One global hotkey row (stop-all now, the mic mute key when it lands): label,
/// key pill, Set/Change and Clear, all on [`settings_row`]. The pill and the
/// button open the shared capture dialog; Clear removes the binding and leaves
/// the feature on.
fn settings_hotkey_row(
    ui: &mut Ui,
    title: &str,
    hotkey: Option<Hotkey>,
    id_salt: &str,
) -> HotkeyRowAction {
    let mut action = HotkeyRowAction::None;
    let bound = hotkey.is_some();
    settings_row(
        ui,
        SETTINGS_HOTKEY_CTRL_W,
        |ui| settings_row_label(ui, title),
        |ui| {
            // Right-to-left: Set/Change at the row edge, the pill, then Clear.
            if ghost_button_at(
                ui,
                Id::unique(("settings_hotkey_button", id_salt)),
                if bound { "Change" } else { "Set" },
                SETTINGS_BUTTON_SIZE,
                theme::text(),
            )
            .clicked()
            {
                action = HotkeyRowAction::Capture;
            }
            if settings_key_pill(ui, Id::unique(("settings_hotkey_pill", id_salt)), hotkey) {
                action = HotkeyRowAction::Capture;
            }
            if bound
                && ghost_button_at(
                    ui,
                    Id::unique(("settings_hotkey_clear", id_salt)),
                    "Clear",
                    Vec2::new(SETTINGS_HOTKEY_CLEAR_W, SETTINGS_ROW_H),
                    theme::text(),
                )
                .on_hover_text("Remove the binding; the feature stays on")
                .clicked()
            {
                action = HotkeyRowAction::Clear;
            }
        },
    );
    action
}

/// Width of a key pill for a chord that measures `text_width`: between the min
/// and the max, so a short chord still reads as a key and a long one cannot eat
/// the label column.
fn key_pill_width(text_width: f32) -> f32 {
    (text_width + 2.0 * SETTINGS_HOTKEY_PILL_PAD)
        .clamp(SETTINGS_HOTKEY_PILL_MIN_W, SETTINGS_HOTKEY_PILL_MAX_W)
}

/// The key pill inside a hotkey row: the same surface as a sound card's pill,
/// sized to its chord and clickable to open the capture dialog.
fn settings_key_pill(ui: &mut Ui, id: Id, hotkey: Option<Hotkey>) -> bool {
    let font = theme::ui_font(11.0);
    let label = hotkey.map(|hotkey| hotkey.label());
    let measure = ui.painter().clone();
    let text = theme::truncate(
        &measure,
        label.as_deref().unwrap_or(SETTINGS_HOTKEY_UNBOUND),
        font.clone(),
        SETTINGS_HOTKEY_PILL_MAX_W - 2.0 * SETTINGS_HOTKEY_PILL_PAD,
    );
    let text_width = measure
        .layout_no_wrap(text.clone(), font.clone(), theme::text())
        .size()
        .x;
    let width = key_pill_width(text_width);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, SETTINGS_HOTKEY_PILL_H), Sense::click());
    let hover = anim::hover(ui, id, response.hovered());
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_MD),
        theme::mix(
            theme::field(),
            theme::mix(theme::field(), theme::accent(), 20.0 / 255.0),
            hover,
        ),
        Stroke::new(
            1.0_f32,
            if response.hovered() {
                theme::accent()
            } else {
                theme::border_soft()
            },
        ),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        font,
        if hotkey.is_some() {
            theme::text()
        } else {
            theme::faint()
        },
    );
    response
        .on_hover_text("Global: works while SoundDeck is hidden")
        .clicked()
}

fn settings_rule(ui: &mut Ui) {
    let y = ui.cursor().min.y.round();
    let rect = Rect::from_min_size(
        Pos2::new(ui.cursor().min.x, y),
        Vec2::new(ui.available_width(), SETTINGS_RULE_H),
    );
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::border_soft());
    ui.allocate_space(rect.size());
}

fn settings_divider(ui: &mut Ui) {
    ui.add_space(SETTINGS_DIVIDER_GAP);
    settings_rule(ui);
    ui.add_space(SETTINGS_DIVIDER_GAP);
}

/// A muted text link. Returns true when clicked.
fn link_label(ui: &mut Ui, text: &str, url: &str) -> bool {
    let response = ui.add(
        egui::Label::new(RichText::new(text).size(10.5).color(theme::muted()))
            .sense(Sense::click()),
    );
    let response = response
        .on_hover_text(url)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.clicked()
}

/// Opens an http(s) URL in the default browser. Anything else is ignored so a
/// mistyped constant in `ABOUT_LINKS` cannot hand the shell an arbitrary verb.
fn open_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let target = HSTRING::from(url);
    unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// NUL-terminated UTF-16 for a Win32 path argument. One conversion, so no
/// caller has to remember the terminator.
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Selects `path` in Explorer through the shell namespace.
///
/// `explorer.exe /select,<path>` is a command line, and Explorer's switch
/// parser needs the path quoted *on its own* (`/select,"<path>"`); `Command`
/// quotes the whole token instead, so anything with a space, comma or long name
/// fell through to Explorer's default folder (B3). The shell API takes a path,
/// not a command line, so no quoting rule can be wrong.
///
/// Runs on a worker thread: `SHParseDisplayName` can stall on a dead share.
/// Callers must have COM initialised on their thread, which this does itself.
fn shell_show_in_explorer(path: &Path) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName};

    let target = model::explorer_target(path, path.exists());
    let file = match target {
        model::ExplorerTarget::File(file) => file,
        // The file is gone: show the folder that should hold it.
        model::ExplorerTarget::Folder(folder) => return shell_open_folder(&folder),
        model::ExplorerTarget::Nothing => {
            return Err("the file is missing and the path names no folder".to_string())
        }
    };

    // An apartment is all this needs; RPC_E_CHANGED_MODE (already initialised
    // differently) is not a failure here.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let name = wide_path(&file);
    let mut pidl = std::ptr::null_mut();
    let parsed = unsafe { SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut pidl, 0, None) };
    if parsed.is_err() || pidl.is_null() {
        return Err(format!(
            "the shell could not resolve {}",
            file.file_name()
                .unwrap_or(file.as_os_str())
                .to_string_lossy()
        ));
    }

    // cidl = 0 with a fully specified PIDL means "open the parent folder and
    // select this item", which is exactly the ask.
    let opened = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
    unsafe { CoTaskMemFree(Some(pidl as *const core::ffi::c_void)) };
    opened.map_err(|err| format!("could not open the folder ({err})"))
}

/// Opens `folder` in Explorer. A folder path handed to the shell is an argument
/// to no parser, so spaces, commas, unicode and long names are safe.
fn shell_open_folder(folder: &Path) -> Result<(), String> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = wide_path(folder);
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW's HINSTANCE is a legacy error code: > 32 means success.
    if result.0 as usize > SHELL_EXECUTE_MIN_SUCCESS {
        Ok(())
    } else {
        Err(format!("could not open {}", folder.display()))
    }
}

fn settings_switch(ui: &mut Ui, id: Id, value: &mut bool, mixed: bool, enabled: bool) -> bool {
    let inner = ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), SETTINGS_SWITCH_SIZE.y),
        Layout::right_to_left(Align::Min),
        |ui| {
            ui.allocate_exact_size(
                SETTINGS_SWITCH_SIZE,
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            )
        },
    );
    let (rect, response) = inner.inner;
    let hover = anim::hover(ui, id.with("hover"), response.hovered() && enabled);
    let painter = ui.painter();
    if enabled && hover > 0.01 {
        painter.rect_filled(
            rect.expand(3.0),
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::card(), theme::accent(), 14.0 * hover / 255.0),
        );
    }
    paint_switch(painter, rect, *value, mixed, enabled);
    pressable(ui, id.with("press"), &response, theme::RADIUS_MD, 0.0);

    let clicked = enabled && response.clicked();
    if clicked {
        *value = !*value;
    }
    clicked
}

fn settings_nav_item(ui: &mut Ui, tab: SettingsTab, active: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SETTINGS_RAIL_ITEM_H),
        Sense::click(),
    );
    let hover = anim::hover(
        ui,
        Id::unique(("settings_nav", tab.title())),
        response.hovered(),
    );
    let painter = ui.painter();
    if active {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::panel_deep(), theme::accent(), 34.0 / 255.0),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            Stroke::new(
                1.0_f32,
                theme::mix(theme::panel_deep(), theme::accent(), 90.0 / 255.0),
            ),
            StrokeKind::Inside,
        );
    } else if hover > 0.01 {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::panel_deep(), theme::text(), 8.0 * hover / 255.0),
        );
    }

    let color = if active {
        theme::accent()
    } else if response.hovered() {
        theme::text()
    } else {
        theme::muted()
    };
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + SETTINGS_RAIL_GLYPH_X, rect.center().y),
        Vec2::splat(15.0),
    );
    paint_settings_icon(painter, icon_rect, tab, color);
    painter.text(
        Pos2::new(rect.left() + SETTINGS_RAIL_TEXT_X, rect.center().y),
        Align2::LEFT_CENTER,
        tab.title(),
        theme::ui_font(12.5),
        color,
    );
    response.clicked()
}

fn settings_back(ui: &mut Ui) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SETTINGS_RAIL_ITEM_H),
        Sense::click(),
    );
    let hover = anim::hover(ui, Id::unique("settings_back"), response.hovered());
    let painter = ui.painter();
    if hover > 0.01 {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::panel_deep(), theme::text(), 8.0 * hover / 255.0),
        );
    }
    let color = if response.hovered() {
        theme::text()
    } else {
        theme::muted()
    };
    let stroke = Stroke::new(1.4_f32, color);
    // Same glyph centre and text origin as the nav items, so the whole rail
    // lines up down both edges.
    let center = rect.left_center() + Vec2::new(SETTINGS_RAIL_GLYPH_X, 0.0);
    painter.line_segment([center + Vec2::new(4.0, -4.0), center], stroke);
    painter.line_segment([center, center + Vec2::new(4.0, 4.0)], stroke);
    painter.text(
        rect.left_center() + Vec2::new(SETTINGS_RAIL_TEXT_X, 0.0),
        Align2::LEFT_CENTER,
        "Back",
        theme::ui_font(11.5),
        color,
    );
    response
        .on_hover_text("Back to the soundboard (Esc)")
        .clicked()
}

fn paint_settings_icon(painter: &egui::Painter, rect: Rect, tab: SettingsTab, color: Color32) {
    let center = rect.center();
    match tab {
        SettingsTab::Playback => paint_play_icon(painter, rect, color),
        SettingsTab::Appearance => {
            painter.circle_stroke(center, 6.0, Stroke::new(1.2_f32, color));
            for offset in [
                Vec2::new(-2.2, -2.0),
                Vec2::new(2.2, -1.0),
                Vec2::new(-1.0, 2.4),
            ] {
                painter.circle_filled(center + offset, 1.2, color);
            }
        }
        SettingsTab::Window => {
            let body = Rect::from_center_size(center, Vec2::new(12.0, 10.0));
            painter.rect_stroke(
                body,
                CornerRadius::same(2),
                Stroke::new(1.2_f32, color),
                StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    Pos2::new(body.left(), body.top() + 3.0),
                    Pos2::new(body.right(), body.top() + 3.0),
                ],
                Stroke::new(1.0_f32, color),
            );
        }
        SettingsTab::General => {
            painter.circle_stroke(center, 6.0, Stroke::new(1.2_f32, color));
            painter.circle_filled(center + Vec2::new(0.0, -2.6), 1.0, color);
            painter.line_segment(
                [center + Vec2::new(0.0, -0.6), center + Vec2::new(0.0, 3.8)],
                Stroke::new(1.4_f32, color),
            );
        }
    }
}

/// Width available to content inside a `ScrollArea` whose floating bar paints
/// over the right edge. A floating bar allocates no width, so every scroll area
/// that lays out full-width rows must subtract it itself.
fn scroll_content_width(ui: &Ui) -> f32 {
    let scroll = ui.spacing().scroll;
    let gutter = if scroll.floating {
        scroll.bar_outer_margin + scroll.bar_width
    } else {
        0.0
    };
    (ui.available_width() - gutter).max(0.0)
}

/// Width the board's content may use: everything the panel gives us, minus the
/// strip a floating scroll bar draws over. The toolbar and the grid both size
/// themselves from this one number, which is what makes the RAM pill and the
/// last column share a right edge (B4).
fn board_content_width(ui: &Ui) -> f32 {
    scroll_content_width(ui).max(BOARD_CONTENT_MIN_W)
}

/// Column count and card width for one content width. The cards plus the gaps
/// add back up to exactly `width`, so the last column ends on the content's
/// right edge.
fn grid_geometry(width: f32) -> (usize, f32) {
    let columns =
        (((width + GRID_GAP) / GRID_COLUMN_PITCH).floor() as usize).clamp(1, GRID_MAX_COLUMNS);
    let card = ((width - GRID_GAP * columns.saturating_sub(1) as f32) / columns as f32)
        .max(GRID_MIN_CARD_W);
    (columns, card)
}

/// Search field width: one content width, less the pill and the gap before it.
fn search_field_width(content: f32, pill: f32, gap: f32) -> f32 {
    (content - pill - gap).max(SEARCH_MIN_W)
}

/// One member row of the bin drawer: name (click auditions), level, trim,
/// preload, armed marker, Locate and remove. Shared by every bin size.
fn member_row(
    ui: &mut Ui,
    bin_id: u64,
    member: &Sound,
    info: &SoundInfo,
    runtime: Option<&BinRuntime>,
    actions: &mut Vec<Action>,
) {
    let row_height = 34.0;
    let missing = is_missing(info);
    let armed = runtime.and_then(|runtime| runtime.armed) == Some(member.id);
    // name | bar | gain | RAM | [next] | [Locate] | remove. The controls take a
    // fixed budget of 178 px plus the optional markers, so the track absorbs the
    // remaining width and the remove `x` sits toward the right edge instead of
    // leaving a dead gap in the middle of a wide drawer.
    let available = ui.available_width();
    let controls_w = 178.0 + if armed { 32.0 } else { 0.0 } + if missing { 68.0 } else { 0.0 };
    let name_width = (available - controls_w - 120.0).clamp(90.0, 320.0);
    let bar_width = (available - name_width - controls_w).max(120.0);
    ui.allocate_ui_with_layout(
        Vec2::new(available, row_height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let name = ui
                .allocate_ui_with_layout(
                    Vec2::new(name_width, row_height),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(&member.name).size(12.5).color(
                                if missing {
                                    theme::mix(theme::text(), theme::red(), 0.4)
                                } else {
                                    theme::text()
                                },
                            ))
                            .truncate()
                            .sense(Sense::click()),
                        )
                    },
                )
                .inner;
            if name.clicked() {
                actions.push(Action::AuditionMember(member.id));
            }
            name.on_hover_text(format!("{}\nClick to audition", member.path_label));

            let (bar, _) = ui.allocate_exact_size(Vec2::new(bar_width, 22.0), Sense::hover());
            volume::bar(
                ui,
                bar,
                ui.scope_id().with(("drawer_vol", member.id)),
                member.volume,
                |value| actions.push(Action::Volume(member.id, value)),
                true,
            );

            if ghost_button_at(
                ui,
                ui.scope_id().with(("drawer_gain", member.id)),
                &format_gain_db(member.gain_db),
                Vec2::new(64.0, 26.0),
                theme::muted(),
            )
            .on_hover_text("Set gain")
            .clicked()
            {
                actions.push(Action::SetGain(member.id));
            }

            let ram_text = if member.ram { "RAM" } else { "DISK" };
            let ram_color = if member.ram {
                theme::purple()
            } else {
                theme::faint()
            };
            if ghost_button_at(
                ui,
                ui.scope_id().with(("drawer_ram", member.id)),
                ram_text,
                Vec2::new(56.0, 26.0),
                ram_color,
            )
            .on_hover_text("Preload this file with the next pick")
            .clicked()
            {
                actions.push(Action::ToggleMemberRam {
                    bin: bin_id,
                    member: member.id,
                });
            }

            if armed {
                ui.label(RichText::new("next").size(10.5).color(theme::accent()));
            }

            if missing
                && ghost_button_at(
                    ui,
                    ui.scope_id().with(("drawer_locate", member.id)),
                    "Locate",
                    Vec2::new(60.0, 26.0),
                    theme::amber(),
                )
                .clicked()
            {
                actions.push(Action::Locate(member.id));
            }

            if ghost_button_at(
                ui,
                ui.scope_id().with(("drawer_remove", member.id)),
                "x",
                Vec2::new(26.0, 26.0),
                theme::red(),
            )
            .on_hover_text("Remove from the board")
            .clicked()
            {
                actions.push(Action::RemoveMember {
                    bin: bin_id,
                    member: member.id,
                });
            }
        },
    );
}

/// The files of one bin, expanded under its card or row (design §13, revised):
/// the card stays visible and playable, and there is no modal to move out of the
/// way. The caller adds the gap below.
fn bin_drawer(
    ui: &mut Ui,
    bin: &Bin,
    runtime: Option<&BinRuntime>,
    infos: &HashMap<u64, SoundInfo>,
    actions: &mut Vec<Action>,
) -> Rect {
    let frame = egui::Frame::NONE
        .fill(theme::panel())
        .stroke(Stroke::new(1.0_f32, theme::border()))
        .corner_radius(theme::RADIUS_LG)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                // Both drawer parents zero `item_spacing`; restore the header gap so
                // "Add sounds..." and "Done" do not touch.
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.horizontal(|ui| {
                    let count = bin.members.len();
                    let buttons_w = 66.0 + 116.0 + 2.0 * ui.spacing().item_spacing.x + 8.0;
                    let title_w = (ui.available_width() - buttons_w).max(0.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(title_w, 28.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{} - {count} sound{}",
                                        bin.name,
                                        if count == 1 { "" } else { "s" }
                                    ))
                                    .font(theme::medium(15.0))
                                    .color(theme::text()),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ghost_button(ui, "Done", Vec2::new(66.0, 28.0)).clicked() {
                            actions.push(Action::ToggleBinDrawer(bin.id));
                        }
                        if ghost_button(ui, "Add sounds...", Vec2::new(116.0, 28.0)).clicked() {
                            actions.push(Action::AddSoundsToBin(bin.id));
                        }
                    });
                });
                ui.add_space(2.0);
                section_line(ui);
                ui.add_space(6.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                for member in &bin.members {
                    let info = infos.get(&member.id).cloned().unwrap_or_default();
                    member_row(ui, bin.id, member, &info, runtime, actions);
                }
            });
        });
    frame.response.rect
}

#[allow(clippy::too_many_arguments)]
fn draw_grid(
    ui: &mut Ui,
    bins: &[Bin],
    libraries: &[Library],
    filtered: &[usize],
    infos: &HashMap<u64, SoundInfo>,
    runtimes: &HashMap<u64, BinRuntime>,
    playing: &HashMap<u64, Option<f32>>,
    drag_enabled: bool,
    capture_id: Option<u64>,
    selection: &Selection,
    show_ram: bool,
    open_bin: Option<u64>,
    rects: &mut Vec<(u64, Rect)>,
    actions: &mut Vec<Action>,
) -> Option<Rect> {
    let spacing = GRID_GAP;
    let width = board_content_width(ui);
    let (columns, card_width) = grid_geometry(width);
    let mut drawer_rect = None;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        for chunk in filtered.chunks(columns) {
            ui.horizontal_top(|ui| {
                for (position, &index) in chunk.iter().enumerate() {
                    if position > 0 {
                        ui.add_space(spacing);
                    }
                    let bin = &bins[index];
                    let state = playing.get(&bin.id).copied();
                    let rect = bin_item(
                        ui,
                        Vec2::new(card_width, CARD_HEIGHT),
                        bin,
                        infos,
                        runtimes.get(&bin.id),
                        state.is_some(),
                        state.flatten(),
                        drag_enabled,
                        capture_id == Some(bin.id),
                        selection.contains(bin.id),
                        selection.ids.len(),
                        show_ram,
                        open_bin == Some(bin.id),
                        libraries,
                        ItemLayout::Grid,
                        actions,
                    );
                    rects.push((bin.id, rect));
                }
            });
            if let Some(open) = open_bin {
                if let Some(bin) = chunk
                    .iter()
                    .map(|&index| &bins[index])
                    .find(|bin| bin.id == open)
                {
                    ui.add_space(8.0);
                    // Size from the board content width, not the raw available
                    // width: the drawer then shares the toolbar's and the cards'
                    // right edge and stays clear of the floating scroll bar.
                    let full = width;
                    let drawer_w = full.min(DRAWER_MAX_W);
                    let pad = ((full - drawer_w) * 0.5).max(0.0);
                    // The pad lives in the horizontal row, the drawer body gets a
                    // vertical parent of its own: one row would otherwise stack
                    // the header, the section line and every member side by side
                    // and collapse the frame into a clipped strip.
                    ui.horizontal_top(|ui| {
                        ui.add_space(pad);
                        ui.vertical(|ui| {
                            ui.set_width(drawer_w);
                            drawer_rect =
                                Some(bin_drawer(ui, bin, runtimes.get(&bin.id), infos, actions));
                        });
                    });
                }
            }
            ui.add_space(spacing);
        }
    });
    drawer_rect
}

#[allow(clippy::too_many_arguments)]
fn draw_list(
    ui: &mut Ui,
    bins: &[Bin],
    libraries: &[Library],
    filtered: &[usize],
    infos: &HashMap<u64, SoundInfo>,
    runtimes: &HashMap<u64, BinRuntime>,
    playing: &HashMap<u64, Option<f32>>,
    drag_enabled: bool,
    capture_id: Option<u64>,
    selection: &Selection,
    show_ram: bool,
    open_bin: Option<u64>,
    rects: &mut Vec<(u64, Rect)>,
    actions: &mut Vec<Action>,
) -> Option<Rect> {
    let mut drawer_rect = None;
    ui.horizontal_top(|ui| {
        let available = board_content_width(ui);
        let content_width = available.min(1100.0);
        let pad = ((available - content_width) * 0.5).max(0.0);
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(content_width);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for &index in filtered {
                let bin = &bins[index];
                let state = playing.get(&bin.id).copied();
                let rect = bin_item(
                    ui,
                    Vec2::new(ui.available_width(), ROW_HEIGHT),
                    bin,
                    infos,
                    runtimes.get(&bin.id),
                    state.is_some(),
                    state.flatten(),
                    drag_enabled,
                    capture_id == Some(bin.id),
                    selection.contains(bin.id),
                    selection.ids.len(),
                    show_ram,
                    open_bin == Some(bin.id),
                    libraries,
                    ItemLayout::List,
                    actions,
                );
                rects.push((bin.id, rect));
                if open_bin == Some(bin.id) {
                    ui.add_space(6.0);
                    drawer_rect = Some(bin_drawer(ui, bin, runtimes.get(&bin.id), infos, actions));
                }
                ui.add_space(6.0);
            }
        });
    });
    drawer_rect
}

/// How far a window-centred modal must move so it lands on `content`'s centre.
/// Anchoring is relative to the window, so this is the correction, not a
/// hardcoded offset: half the sidebar left for the board, half the rail right
/// for Settings (B13).
fn content_centre_offset(content: Rect, screen: Rect) -> Vec2 {
    if content.is_positive() {
        content.center() - screen.center()
    } else {
        Vec2::ZERO
    }
}

/// Centre modals over the content area (the board, or the settings body) rather
/// than over the window: an area anchored to the window is pulled left by the
/// 300 px sidebar, which is what put Settings-opened dialogs off-centre (B13).
/// `content` comes from the panel the body was painted into; an unset rect
/// (first frame) falls back to the window centre.
fn centered_modal_area(id: Id, content: Rect, screen: Rect) -> egui::Area {
    egui::Modal::default_area(id).anchor(
        Align2::CENTER_CENTER,
        content_centre_offset(content, screen),
    )
}

/// Shared modal chrome: centred over the content area, transparent backdrop,
/// panel frame, fixed body width, and backdrop-click close. `body` gets the
/// modal's `close` flag so a header X can cancel it.
fn modal_shell(
    ctx: &egui::Context,
    content: Rect,
    id: Id,
    width: f32,
    margin: i8,
    close: &mut bool,
    body: impl FnOnce(&mut Ui, &mut bool),
) {
    let modal = egui::Modal::new(id)
        .area(centered_modal_area(id, content, ctx.content_rect()))
        .backdrop_color(Color32::TRANSPARENT)
        .frame(
            Frame::NONE
                .fill(theme::panel())
                .stroke(Stroke::new(1.0_f32, theme::border()))
                .corner_radius(theme::RADIUS_XL)
                .inner_margin(Margin::same(margin)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            body(ui, close);
        });
    // Only the topmost modal reacts to Esc, and Escape/backdrop never close the
    // dialog while one of its own popups (a ComboBox) is open. This is what stops
    // one Escape from cancelling the gain dialog and the editor beneath it.
    let backdrop_with_popup = modal.backdrop_response.clicked() && modal.any_popup_open;
    if modal.should_close() && !backdrop_with_popup {
        *close = true;
    }
}

fn modal_header(ui: &mut Ui, title: &str, id: Id, close: &mut bool) {
    ui.horizontal(|ui| {
        // Reserve the close cell before the title takes the row: an untruncated
        // title in a horizontal layout leaves the X zero width, so it would be
        // painted outside the dialog.
        let close_w = 26.0 + ui.spacing().item_spacing.x;
        let title_w = (ui.available_width() - close_w).max(0.0);
        ui.allocate_ui_with_layout(
            Vec2::new(title_w, 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .font(theme::medium(20.0))
                            .color(theme::text()),
                    )
                    .truncate(),
                );
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            let painter = ui.painter().clone();
            let response = close_button(ui, &painter, rect, id);
            if response.clicked() {
                *close = true;
            }
            response.on_hover_text("Close");
        });
    });
}

fn close_button(ui: &mut Ui, painter: &egui::Painter, rect: Rect, id: Id) -> egui::Response {
    let response = ui.interact(rect, id, Sense::click());
    let hovered = response.hovered();
    if hovered {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::card(), theme::red(), 26.0 / 255.0),
        );
    }
    let press = anim::press(ui, id, response.is_pointer_button_down_on());
    press_overlay(painter, rect, theme::RADIUS_MD, press);
    let stroke = Stroke::new(
        1.4_f32,
        if hovered {
            theme::red()
        } else {
            theme::muted()
        },
    );
    let center = rect.center();
    // Both diagonals; the press squeezes them slightly toward the centre.
    let arm = 4.0 - press * 0.6;
    painter.line_segment(
        [center + Vec2::new(-arm, -arm), center + Vec2::new(arm, arm)],
        stroke,
    );
    painter.line_segment(
        [center + Vec2::new(arm, -arm), center + Vec2::new(-arm, arm)],
        stroke,
    );
    response
}

/// Removes a bin's binding and the state that depends on it (FR-5.3.5): the
/// hotkey is gone and every member's preload flag is off. Returns the dropped
/// hotkey so the caller can name it in the log.
fn unbind(bin: &mut Bin) -> Option<Hotkey> {
    let hotkey = bin.hotkey.take()?;
    for member in &mut bin.members {
        member.ram = false;
    }
    bin.refresh_hotkey_label();
    Some(hotkey)
}

/// Hotkey pill shared by cards and rows. Returns true when clicked. While the
/// bin's chord is being captured the pill turns red, which is what tells the
/// user the dialog belongs to this item.
fn hotkey_pill(
    ui: &mut Ui,
    painter: &egui::Painter,
    rect: Rect,
    id: Id,
    bin: &Bin,
    capture_active: bool,
    font_size: f32,
) -> bool {
    let pill = ui.interact(rect, id, Sense::click());
    // `hover` and `press` both key their tween with `Id::unique(id)`, so they
    // must get different ids: sharing one slot makes each call reset the other's
    // target every frame, which repaints forever and paints a pressed overlay
    // while merely hovering.
    let hover = anim::hover(ui, id.with("hover"), pill.hovered());
    let border = if capture_active {
        theme::red()
    } else if pill.hovered() {
        theme::accent()
    } else {
        theme::border()
    };
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_MD),
        theme::mix(
            theme::field(),
            theme::mix(theme::field(), theme::accent(), 20.0 / 255.0),
            hover,
        ),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let press = anim::press(ui, id.with("press"), pill.is_pointer_button_down_on());
    press_overlay(painter, rect, theme::RADIUS_MD, press);
    // The label is cached on the bin; only the colour depends on the modal.
    let (label, color) = match &bin.hotkey_label {
        Some(label) => (
            label.as_str(),
            if capture_active {
                theme::red()
            } else {
                theme::text()
            },
        ),
        None => (HOTKEY_UNBOUND_LABEL, theme::faint()),
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        theme::truncate(
            painter,
            label,
            theme::ui_font(font_size),
            (rect.width() - 8.0).max(0.0),
        ),
        theme::ui_font(font_size),
        color,
    );
    let clicked = pill.clicked();
    // A tooltip cannot show while the item is not hovered, and building it was a
    // string allocation per item per frame. The full chord is named even when the
    // pill had to truncate a long one.
    if pill.hovered() {
        pill.on_hover_text(match &bin.hotkey_label {
            Some(label) => format!("{label} - click to change (works while hidden)"),
            None => "Set a global hotkey (works while hidden)".to_string(),
        });
    }
    clicked
}

/// RAM / disk / arming / missing chip. A readout of the bin's **next** pick;
/// clicking it opens the bin editor. Returns the action for a click.
#[allow(clippy::too_many_arguments)]
fn ram_chip(
    ui: &mut Ui,
    painter: &egui::Painter,
    rect: Rect,
    id: Id,
    bin: &Bin,
    armed: Option<&SoundInfo>,
    missing: bool,
    font_size: f32,
    show_ram: bool,
) -> Option<Action> {
    let has_hotkey = bin.hotkey.is_some();
    if !missing && (!has_hotkey || !show_ram) {
        return None;
    }
    let loaded = has_hotkey && armed.map(|info| info.loaded).unwrap_or(false);
    let loading = has_hotkey && armed.map(|info| info.loading).unwrap_or(false);
    let refused = has_hotkey && armed.map(|info| info.refused).unwrap_or(false);
    let (label, color) = if missing {
        ("MISSING", theme::red())
    } else if loading {
        ("ARMING", theme::muted())
    } else if loaded {
        ("RAM", theme::purple())
    } else {
        ("DISK", theme::faint())
    };
    let chip = ui.interact(rect, id, Sense::click());
    let hover = anim::hover(ui, id.with("hover"), chip.hovered());
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_MD),
        theme::mix(theme::card(), color, (10.0 + 10.0 * hover) / 255.0),
        Stroke::new(1.0_f32, theme::mix(theme::card(), color, 60.0 / 255.0)),
        StrokeKind::Inside,
    );
    let press = anim::press(ui, id.with("press"), chip.is_pointer_button_down_on());
    press_overlay(painter, rect, theme::RADIUS_MD, press);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::ui_font(font_size),
        color,
    );
    let clicked = chip.clicked();
    if chip.hovered() {
        chip.on_hover_text(if missing {
            "Every sound in this bin is missing - click to edit the bin"
        } else if loading {
            "The next pick is loading into RAM - click to edit the bin"
        } else if loaded {
            "The next pick is in RAM - click to edit the bin"
        } else if refused {
            "The next pick is too big or over the preload budget - it streams from disk"
        } else if has_hotkey {
            "The next pick plays from disk - click to edit the bin"
        } else {
            "Give this bin a hotkey to preload it"
        });
    }
    if !clicked {
        return None;
    }
    Some(Action::EditBin(bin.id))
}

/// Accent wash for icon-only buttons, driven by an already-tweened hover value.
fn icon_hover(painter: &egui::Painter, rect: Rect, t: f32) {
    if t > 0.01 {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::panel_deep(), theme::accent(), 16.0 * t / 255.0),
        );
    }
}

/// A sound is missing when the file could not be loaded or the path lookup
/// failed. Kept in one place so cards, rows and chips agree.
fn is_missing(info: &SoundInfo) -> bool {
    (info.error.is_some() && !info.loading) || info.missing
}
/// Press feedback for a widget that has already been added: the tween and its
/// darkening overlay in one place, so every button presses identically.
fn pressable(ui: &Ui, id: Id, response: &egui::Response, radius: u8, inset: f32) {
    let press = anim::press(ui, id, response.is_pointer_button_down_on());
    press_overlay(ui.painter(), response.rect.shrink(inset), radius, press);
}

/// Darken a control while it is held. One alpha for every button so press
/// feedback feels identical across the app.
fn press_overlay(painter: &egui::Painter, rect: Rect, radius: u8, press: f32) {
    if press <= 0.01 {
        return;
    }
    painter.rect_filled(
        rect,
        CornerRadius::same(radius),
        theme::mix(theme::card(), theme::bg(), press * 40.0 / 255.0),
    );
}

/// Shared fill/border for a sound card or row.
fn sound_surface(
    hover: f32,
    ram_active: bool,
    playing: bool,
    missing: bool,
    selected: bool,
    flash: bool,
) -> (Color32, Color32, f32) {
    let mut fill = theme::card();
    if ram_active {
        fill = theme::mix(fill, theme::purple(), 0.06);
    }
    if playing {
        fill = theme::mix(fill, theme::accent(), 0.10);
    }
    if missing {
        fill = theme::mix(fill, theme::red(), 0.09);
    }
    if hover > 0.0 {
        fill = theme::mix(fill, theme::text(), 0.03 * hover);
    }
    let border = if flash || playing || selected {
        theme::accent()
    } else if missing {
        theme::red()
    } else if ram_active {
        theme::alpha(theme::purple(), 105)
    } else {
        theme::border()
    };
    let width = if selected || flash { 1.5 } else { 1.0 };
    (fill, border, width)
}

fn play_progress(painter: &egui::Painter, track: Rect, progress: f32, alpha: u8) {
    painter.rect_filled(
        track,
        CornerRadius::same(2),
        theme::alpha(theme::accent(), alpha),
    );
    let filled = Rect::from_min_max(
        track.left_top(),
        Pos2::new(
            track.left() + track.width() * progress.clamp(0.0, 1.0),
            track.bottom(),
        ),
    );
    painter.rect_filled(filled, CornerRadius::same(2), theme::accent());
}

/// Which presentation a sound item uses. Both layouts share one implementation;
/// only the geometry differs (see [`item_geometry`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemLayout {
    Grid,
    List,
}

/// Rects, fonts and widget-id tags for one sound item. Kept pure so the layouts
/// can be exercised without an egui context.
///
/// Widget ids stay per-layout (`card_*` vs `row_*`) on purpose: a widget's
/// animation state is stored under its id, so sharing one id across layouts
/// would carry a stale hover/press tween into the other view.
struct ItemGeometry {
    radius: u8,
    /// Grid cards wash the whole surface while a trigger flashes; rows rely on
    /// the accent border alone.
    flash_overlay: bool,
    hover_tag: &'static str,
    name: Rect,
    name_font: FontId,
    pill: Rect,
    pill_tag: &'static str,
    pill_font: f32,
    /// `None` when the layout reserves no room for the chip (nothing to show).
    chip: Option<Rect>,
    chip_tag: &'static str,
    chip_font: f32,
    close: Rect,
    close_tag: &'static str,
    /// `None` when the item is too narrow for a usable track.
    volume: Option<Rect>,
    volume_tag: &'static str,
    /// Rows hide the speaker glyph and percentage to save horizontal space.
    volume_compact: bool,
    progress: Rect,
    progress_alpha: u8,
}

fn item_geometry(
    layout: ItemLayout,
    rect: Rect,
    has_hotkey: bool,
    show_ram: bool,
    missing: bool,
) -> ItemGeometry {
    match layout {
        ItemLayout::Grid => {
            let pill_width = if has_hotkey { 78.0 } else { 88.0 };
            let pill = Rect::from_min_size(
                rect.left_bottom() + Vec2::new(CARD_PAD, -(CARD_ROW_H + 12.0)),
                Vec2::new(pill_width, CARD_ROW_H),
            );
            ItemGeometry {
                radius: theme::RADIUS_LG,
                flash_overlay: true,
                hover_tag: "card_hover",
                name: Rect::from_min_max(
                    rect.left_top() + Vec2::new(CARD_PAD, 34.0),
                    Pos2::new(rect.right() - 38.0, rect.top() + 72.0),
                ),
                name_font: theme::medium(17.0),
                pill,
                pill_tag: "hotkey",
                pill_font: 12.5,
                // Compact RAM / disk / missing chip at the top-left.
                chip: Some(Rect::from_min_size(
                    rect.left_top() + Vec2::new(CARD_PAD, 10.0),
                    Vec2::new(54.0, 20.0),
                )),
                chip_tag: "ram",
                chip_font: 10.5,
                // Close button: clean vector X, exactly centered.
                close: Rect::from_min_size(
                    rect.right_top() + Vec2::new(-(CARD_PAD + 24.0), 9.0),
                    Vec2::new(24.0, 24.0),
                ),
                close_tag: "close",
                volume: Some(Rect::from_min_max(
                    Pos2::new(pill.right() + 12.0, rect.bottom() - (CARD_ROW_H + 12.0)),
                    Pos2::new(rect.right() - CARD_PAD, rect.bottom() - 12.0),
                )),
                volume_tag: "cardvol",
                volume_compact: false,
                progress: Rect::from_min_max(
                    Pos2::new(rect.left() + CARD_PAD, rect.bottom() - 5.0),
                    Pos2::new(rect.right() - CARD_PAD, rect.bottom() - 3.0),
                ),
                progress_alpha: 45,
            }
        }
        ItemLayout::List => {
            // Controls on the right: chip, hotkey pill and close.
            let pill_width = if has_hotkey { 110.0 } else { 118.0 };
            let indicator_width = if (has_hotkey && show_ram) || missing {
                70.0
            } else {
                0.0
            };
            let controls_left = rect.right() - 42.0 - pill_width - indicator_width;

            // Name column; the volume track uses the remaining space up to the
            // controls instead of floating as a short bar in a maximized window.
            let name = Rect::from_min_max(
                rect.left_center() + Vec2::new(16.0, -14.0),
                Pos2::new(rect.left() + rect.width() * 0.38, rect.center().y + 14.0),
            );
            let pill = Rect::from_center_size(
                Pos2::new(rect.right() - 42.0 - pill_width * 0.5, rect.center().y),
                Vec2::new(pill_width, 30.0),
            );
            let chip = (indicator_width > 0.0).then(|| {
                Rect::from_center_size(
                    Pos2::new(
                        pill.left() - 8.0 - (indicator_width - 8.0) * 0.5,
                        rect.center().y,
                    ),
                    Vec2::new(indicator_width - 8.0, 28.0),
                )
            });
            let volume_left = name.right() + 16.0;
            let volume_right = controls_left - 16.0;
            let slider_width = (volume_right - volume_left).max(0.0);
            ItemGeometry {
                radius: theme::RADIUS_MD,
                flash_overlay: false,
                hover_tag: "row_hover",
                name,
                name_font: theme::medium(15.0),
                pill,
                pill_tag: "rowhotkey",
                pill_font: 13.5,
                chip,
                chip_tag: "rowram",
                chip_font: 11.0,
                close: Rect::from_center_size(
                    Pos2::new(rect.right() - 18.0, rect.center().y),
                    Vec2::new(26.0, 26.0),
                ),
                close_tag: "rowclose",
                volume: (slider_width >= MIN_VOLUME_WIDTH).then(|| {
                    Rect::from_min_size(
                        Pos2::new(volume_left, rect.center().y - 11.0),
                        Vec2::new(slider_width, 22.0),
                    )
                }),
                volume_tag: "rowvol",
                volume_compact: true,
                progress: Rect::from_min_max(
                    Pos2::new(rect.left() + 8.0, rect.bottom() - 3.0),
                    Pos2::new(rect.right() - 8.0, rect.bottom() - 1.0),
                ),
                progress_alpha: 40,
            }
        }
    }
}

/// The multi-file card's detail line: `now: <file>` for ~2 s after a pick (and
/// while it is still sounding), otherwise the count and any missing members. A
/// one-file card keeps its volume bar and never uses this.
fn bin_summary(
    bin: &Bin,
    last_played: Option<u64>,
    missing: usize,
    playing: bool,
    now: Instant,
) -> String {
    let recent = playing
        || bin
            .played_at
            .map(|at| now.duration_since(at) < Duration::from_secs(2))
            .unwrap_or(false);
    if recent {
        if let Some(member) =
            last_played.and_then(|id| bin.members.iter().find(|member| member.id == id))
        {
            return format!("now: {}", member.name);
        }
    }
    if missing > 0 {
        format!("{} sounds - {} missing", bin.members.len(), missing)
    } else {
        format!("{} sounds", bin.members.len())
    }
}

/// One bin item for both the grid and the list. Painting follows the list's
/// order (name, pill, chip, close, volume, progress); the layouts never overlap
/// those rects, so the order is invisible. Actions are appended to the caller's
/// buffer, so a frame of cards allocates nothing per item.
#[allow(clippy::too_many_arguments)]
fn bin_item(
    ui: &mut Ui,
    size: Vec2,
    bin: &Bin,
    infos: &HashMap<u64, SoundInfo>,
    runtime: Option<&BinRuntime>,
    playing: bool,
    progress: Option<f32>,
    drag_enabled: bool,
    capture_active: bool,
    selected: bool,
    selected_count: usize,
    show_ram: bool,
    drawer_open: bool,
    libraries: &[Library],
    layout: ItemLayout,
    actions: &mut Vec<Action>,
) -> Rect {
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter().clone();
    let has_hotkey = bin.hotkey.is_some();
    let single = bin.members.len() == 1;

    // The card only needs an aggregate of its members: how many are missing and
    // what the armed (next) member's state is.
    let missing_count = bin
        .members
        .iter()
        .filter(|member| infos.get(&member.id).map(is_missing).unwrap_or(false))
        .count();
    let all_missing = !bin.members.is_empty() && missing_count == bin.members.len();
    let armed_info = runtime
        .and_then(|runtime| runtime.armed)
        .and_then(|id| infos.get(&id));
    let ram_active = has_hotkey && armed_info.map(|info| info.loaded).unwrap_or(false);
    let flash = bin.flash_until.map(|t| t > Instant::now()).unwrap_or(false);
    let geometry = item_geometry(layout, rect, has_hotkey, show_ram, all_missing);

    let hover = anim::hover(
        ui,
        Id::unique((geometry.hover_tag, bin.id)),
        response.hovered(),
    );
    let (fill, border, width) =
        sound_surface(hover, ram_active, playing, all_missing, selected, flash);
    let radius = CornerRadius::same(geometry.radius);
    painter.rect(
        rect,
        radius,
        fill,
        Stroke::new(width, border),
        StrokeKind::Inside,
    );
    if geometry.flash_overlay && flash {
        painter.rect(
            rect,
            radius,
            theme::alpha(theme::accent(), 18),
            Stroke::NONE,
            StrokeKind::Inside,
        );
    }

    if response.clicked() && !response.double_clicked() {
        // Ctrl/Shift change the selection; a plain click plays (and collapses
        // the selection to this bin). The second release of a double-click is
        // Rename below, not another pick.
        let modifiers = ui.input(|input| input.modifiers);
        if modifiers.ctrl {
            actions.push(Action::Select(bin.id, SelectMode::Toggle));
        } else if modifiers.shift {
            actions.push(Action::Select(bin.id, SelectMode::Range));
        } else {
            actions.push(Action::Play(bin.id));
        }
    }
    if response.secondary_clicked() && !selected {
        // A right-click outside the selection picks that card first, so the
        // menu and a following Delete agree on what is selected.
        actions.push(Action::Select(bin.id, SelectMode::Single));
    }
    if drag_enabled && response.drag_started() {
        let drag_size = match layout {
            ItemLayout::Grid => size,
            ItemLayout::List => Vec2::new(ROW_DRAG_WIDTH, ROW_HEIGHT),
        };
        actions.push(Action::DragStart {
            id: bin.id,
            size: drag_size,
        });
    }
    if response.drag_stopped() {
        actions.push(Action::DragStop);
    }
    // A container menu sees a secondary click over any child (pill, chip, X,
    // volume bar), not just the card's own background.
    response.container_context_menu(|ui| {
        bin_context_menu(
            ui,
            bin,
            infos,
            libraries,
            selected && selected_count > 1,
            selected_count,
            &mut *actions,
        );
    });
    // Name.
    let name = theme::truncate(
        &painter,
        &bin.name,
        geometry.name_font.clone(),
        geometry.name.width(),
    );
    painter.text(
        geometry.name.left_center(),
        Align2::LEFT_CENTER,
        name,
        geometry.name_font,
        if all_missing {
            theme::mix(theme::text(), theme::red(), 0.4)
        } else {
            theme::text()
        },
    );

    // Hotkey pill.
    if hotkey_pill(
        ui,
        &painter,
        geometry.pill,
        ui.scope_id().with((geometry.pill_tag, bin.id)),
        bin,
        capture_active,
        geometry.pill_font,
    ) {
        actions.push(Action::SetHotkey(bin.id));
    }

    // RAM / disk / arming / missing chip. Nothing is emitted or stored when `None`.
    if let Some(chip) = geometry.chip {
        if let Some(action) = ram_chip(
            ui,
            &painter,
            chip,
            ui.scope_id().with((geometry.chip_tag, bin.id)),
            bin,
            armed_info,
            all_missing,
            geometry.chip_font,
            show_ram,
        ) {
            actions.push(action);
        }
    }

    let close = close_button(
        ui,
        &painter,
        geometry.close,
        ui.scope_id().with((geometry.close_tag, bin.id)),
    );
    if close.clicked() {
        actions.push(Action::Remove(bin.id));
    }
    if close.hovered() {
        close.on_hover_text("Remove bin");
    }

    if let Some(area) = geometry.volume {
        if single {
            // A one-file bin keeps today's level bar; it edits that file.
            let member = &bin.members[0];
            volume::bar(
                ui,
                area,
                ui.scope_id().with((geometry.volume_tag, bin.id)),
                member.volume,
                |value| actions.push(Action::Volume(member.id, value)),
                geometry.volume_compact,
            );
        } else {
            // Volume is per file, so a multi-file card has no single value to
            // show: the row is the drawer's control, naming the count (or the
            // last pick for a moment) and expanding the files in place.
            let label = bin_summary(
                bin,
                runtime.and_then(|runtime| runtime.last_played),
                missing_count,
                playing,
                Instant::now(),
            );
            let control = ui.interact(
                area,
                ui.scope_id().with(("bin_drawer", bin.id)),
                Sense::click(),
            );
            let hover = control.hovered();
            let color = if hover {
                theme::accent()
            } else if missing_count > 0 {
                theme::amber()
            } else {
                theme::muted()
            };
            let font = theme::ui_font(if geometry.volume_compact { 12.0 } else { 12.5 });
            let label = theme::truncate(
                &painter,
                &label,
                font.clone(),
                (area.width() - 16.0).max(0.0),
            );
            painter.text(area.left_center(), Align2::LEFT_CENTER, label, font, color);
            let cx = area.right() - 8.0;
            let cy = area.center().y;
            let dir = if drawer_open { -1.0 } else { 1.0 };
            let stroke = Stroke::new(1.4_f32, color);
            painter.line_segment(
                [
                    Pos2::new(cx - 3.0, cy - 2.0 * dir),
                    Pos2::new(cx, cy + 2.0 * dir),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(cx, cy + 2.0 * dir),
                    Pos2::new(cx + 3.0, cy - 2.0 * dir),
                ],
                stroke,
            );
            let clicked = control.clicked();
            control
                .on_hover_text("Show the files in this bin")
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if clicked {
                actions.push(Action::ToggleBinDrawer(bin.id));
            }
        }
    }

    // Playing progress line. Absent until the total duration is known, so a
    // streamed sound never shows a bar pegged at 100%.
    if let Some(progress) = progress {
        play_progress(
            &painter,
            geometry.progress,
            progress,
            geometry.progress_alpha,
        );
    }

    if response.double_clicked() {
        actions.push(Action::Rename(bin.id));
    }
    // Rows name the decode error instead of the path; cards always show the path.
    // Both are stable strings and only needed while hovered — building them per
    // item per frame was pure waste.
    if response.hovered() {
        let tooltip = if single {
            match (
                layout,
                infos
                    .get(&bin.members[0].id)
                    .and_then(|info| info.error.as_deref()),
            ) {
                (ItemLayout::List, Some(error)) => error.to_string(),
                _ => bin.members[0].path_label.clone(),
            }
        } else {
            let mut tip = format!("{} sounds in this bin", bin.members.len());
            for member in &bin.members {
                if infos.get(&member.id).map(is_missing).unwrap_or(false) {
                    tip.push('\n');
                    tip.push_str(&member.name);
                }
            }
            tip
        };
        response = response.on_hover_text(tooltip);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand);

    rect
}

fn bin_context_menu(
    ui: &mut Ui,
    bin: &Bin,
    infos: &HashMap<u64, SoundInfo>,
    libraries: &[Library],
    bulk: bool,
    selected_count: usize,
    actions: &mut Vec<Action>,
) {
    if bulk {
        // A right-click inside a multi-selection acts on the whole selection.
        if libraries.len() > 1 {
            ui.menu_button(format!("Move {selected_count} bins to"), |ui| {
                for library in libraries {
                    if library.id == bin.library_id {
                        continue;
                    }
                    if ui.button(&library.name).clicked() {
                        actions.push(Action::MoveSelected(library.id));
                        ui.close();
                    }
                }
            });
        }
        if selected_count >= 2
            && ui
                .button(format!("Group {selected_count} bins..."))
                .clicked()
        {
            actions.push(Action::GroupSelected);
            ui.close();
        }
        ui.separator();
        if ui
            .button(RichText::new(format!("Remove {selected_count} bins")).color(theme::red()))
            .clicked()
        {
            actions.push(Action::RemoveSelected);
            ui.close();
        }
        return;
    }

    let single = bin.members.len() == 1;

    if ui.button("Play").clicked() {
        actions.push(Action::Play(bin.id));
        ui.close();
    }
    if ui.button("Stop").clicked() {
        actions.push(Action::Stop(bin.id));
        ui.close();
    }
    if ui.button("Edit bin...").clicked() {
        actions.push(Action::EditBin(bin.id));
        ui.close();
    }
    ui.separator();
    // A one-file bin keeps today's direct per-file shortcuts; a multi-file bin's
    // levels and relinking live in the bin editor.
    if single {
        let member = &bin.members[0];
        if ui.button("Set gain...").clicked() {
            actions.push(Action::SetGain(member.id));
            ui.close();
        }
        ui.separator();
    }
    if ui.button("Rename...").clicked() {
        actions.push(Action::Rename(bin.id));
        ui.close();
    }
    if ui.button("Set hotkey...").clicked() {
        actions.push(Action::SetHotkey(bin.id));
        ui.close();
    }
    if bin.hotkey.is_some() && ui.button("Clear hotkey").clicked() {
        actions.push(Action::ClearHotkey(bin.id));
        ui.close();
    }
    if libraries.len() > 1 {
        ui.menu_button("Move to", |ui| {
            for library in libraries {
                if library.id == bin.library_id {
                    continue;
                }
                if ui.button(&library.name).clicked() {
                    actions.push(Action::MoveBin(bin.id, library.id));
                    ui.close();
                }
            }
        });
    }
    if bin.hotkey.is_some() {
        ui.separator();
        if bin.members.iter().all(|member| member.ram) {
            if ui.button("Play from disk").clicked() {
                actions.push(Action::ToggleRam(bin.id));
                ui.close();
            }
            if single && ui.button("Reload in RAM").clicked() {
                actions.push(Action::Reload(bin.members[0].id));
                ui.close();
            }
        } else if ui.button("Keep in RAM").clicked() {
            actions.push(Action::ToggleRam(bin.id));
            ui.close();
        }
    }
    if single {
        let member = &bin.members[0];
        let missing = infos.get(&member.id).map(is_missing).unwrap_or(false);
        if missing && ui.button("Locate file...").clicked() {
            actions.push(Action::Locate(member.id));
            ui.close();
        }
        if ui.button("Show in Explorer").clicked() {
            actions.push(Action::ShowInExplorer(member.id));
            ui.close();
        }
    }
    ui.separator();
    if ui
        .button(RichText::new("Remove").color(theme::red()))
        .clicked()
    {
        actions.push(Action::Remove(bin.id));
        ui.close();
    }
}

// ---------------------------------------------------------------------------
// Small widgets
// ---------------------------------------------------------------------------

fn library_tab_width(ui: &Ui, name: &str, active: bool) -> f32 {
    let font = if active {
        theme::medium(13.0)
    } else {
        theme::ui_font(13.0)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font, theme::text());
    (galley.size().x + 24.0).clamp(58.0, 168.0)
}

fn paint_library_tab(
    painter: &egui::Painter,
    rect: Rect,
    name: &str,
    active: bool,
    hover: f32,
    drop_hover: bool,
) {
    if drop_hover {
        // The drop target of an in-flight card drag (UI-5): accent tint plus a
        // ring, so it reads as "release here" and not as a hover.
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::panel_deep(), theme::accent(), 30.0 / 255.0),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            Stroke::new(
                1.0_f32,
                theme::mix(theme::panel_deep(), theme::accent(), 150.0 / 255.0),
            ),
            StrokeKind::Inside,
        );
    } else if active {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::panel_deep(), theme::accent(), 14.0 / 255.0),
        );
    } else if hover > 0.01 {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_MD),
            theme::mix(theme::panel_deep(), theme::text(), 10.0 * hover / 255.0),
        );
    }
    let font = if active {
        theme::medium(13.0)
    } else {
        theme::ui_font(13.0)
    };
    let color = if drop_hover || active {
        theme::text()
    } else {
        theme::mix(theme::muted(), theme::text(), hover * 0.4)
    };
    let label = theme::truncate(painter, name, font.clone(), rect.width() - 16.0);
    painter.text(rect.center(), Align2::CENTER_CENTER, label, font, color);
    if active {
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(rect.left() + 8.0, rect.bottom() - 2.0),
                Pos2::new(rect.right() - 8.0, rect.bottom()),
            ),
            CornerRadius::same(2),
            theme::accent(),
        );
    }
}

fn paint_box_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let gap = 2.0;
    let size = (rect.width() - gap) * 0.5;
    for row in 0..2 {
        for col in 0..2 {
            let cell = Rect::from_min_size(
                Pos2::new(
                    rect.left() + col as f32 * (size + gap),
                    rect.top() + row as f32 * (size + gap),
                ),
                Vec2::splat(size),
            );
            painter.rect_filled(cell, CornerRadius::same(2), color);
        }
    }
}

fn paint_list_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.6_f32, color);
    for row in 0..3 {
        let y = rect.top() + 1.5 + row as f32 * 3.5;
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            stroke,
        );
    }
}

fn plus_button(ui: &mut Ui) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let painter = ui.painter();
    let hover = anim::hover(ui, Id::unique("plus_hover"), response.hovered());
    icon_hover(painter, rect, hover);
    let press = anim::press(ui, Id::unique("plus"), response.is_pointer_button_down_on());
    press_overlay(painter, rect, theme::RADIUS_MD, press);
    let color = theme::mix(theme::muted(), theme::accent(), hover);
    let stroke = Stroke::new(1.4_f32, color);
    let center = rect.center();
    painter.line_segment(
        [center - Vec2::new(4.5, 0.0), center + Vec2::new(4.5, 0.0)],
        stroke,
    );
    painter.line_segment(
        [center - Vec2::new(0.0, 4.5), center + Vec2::new(0.0, 4.5)],
        stroke,
    );
    let clicked = response.clicked();
    response.on_hover_text("New library");
    clicked
}

fn accent_button(ui: &mut Ui, text: &str, size: Vec2) -> egui::Response {
    accent_button_enabled(ui, text, size, true)
}

fn accent_button_enabled(ui: &mut Ui, text: &str, size: Vec2, enabled: bool) -> egui::Response {
    let button = Button::new(RichText::new(text).size(15.0).color(if enabled {
        theme::accent()
    } else {
        theme::faint()
    }))
    .fill(if enabled {
        theme::mix(theme::card(), theme::accent(), 22.0 / 255.0)
    } else {
        theme::field()
    })
    .stroke(Stroke::new(
        1.0_f32,
        if enabled {
            theme::accent()
        } else {
            theme::border()
        },
    ))
    .corner_radius(theme::RADIUS_MD);
    let mut response = ui.add_sized(size, button);
    if !enabled {
        response = response.on_disabled_hover_text("Not available");
    }
    pressable(
        ui,
        Id::unique(("accent", text, size.x as i32, size.y as i32)),
        &response,
        theme::RADIUS_MD,
        2.0,
    );
    response
}

fn ghost_button(ui: &mut Ui, text: &str, size: Vec2) -> egui::Response {
    ghost_button_colored(ui, text, size, theme::text())
}

/// Ghost button with a caller-chosen label colour, for destructive actions that
/// must not look like the neutral buttons beside them.
fn ghost_button_colored(ui: &mut Ui, text: &str, size: Vec2, color: Color32) -> egui::Response {
    ghost_button_at(
        ui,
        Id::unique(("ghost", text, size.x as i32, size.y as i32)),
        text,
        size,
        color,
    )
}

/// [`ghost_button_colored`] with an explicit id, for two rows that carry the same
/// label (the hotkey rows' Set/Change and Clear): egui interaction state must not
/// be shared between them, and the styling must not be copied.
fn ghost_button_at(ui: &mut Ui, id: Id, text: &str, size: Vec2, color: Color32) -> egui::Response {
    let response = ui.add_sized(
        size,
        Button::new(RichText::new(text).size(13.5).color(color))
            .fill(theme::card())
            .stroke(Stroke::new(1.0_f32, theme::border()))
            .corner_radius(theme::RADIUS_MD),
    );
    pressable(ui, id, &response, theme::RADIUS_MD, 2.0);
    response
}

fn tiny_button(ui: &mut Ui, text: &str) -> egui::Response {
    let response =
        ui.add(Button::new(RichText::new(text).size(11.5).color(theme::muted())).frame(false));
    pressable(
        ui,
        Id::unique(("tiny", text)),
        &response,
        theme::RADIUS_SM,
        0.0,
    );
    response
}

fn section_line(ui: &mut Ui) {
    // A 1 px rect at a fractional y covers two device rows at half alpha. Snap
    // to the pixel grid so the rule is a hairline, not a blurry band.
    let y = ui.cursor().min.y.round();
    let rect = Rect::from_min_size(
        Pos2::new(ui.cursor().min.x, y),
        Vec2::new(ui.available_width(), 1.0),
    );
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::border_soft());
    ui.allocate_space(rect.size());
}

fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.0, color);
}

fn paint_logo(painter: &egui::Painter, rect: Rect) {
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_MD),
        theme::alpha(theme::accent(), 28),
        Stroke::new(1.0_f32, theme::accent()),
        StrokeKind::Inside,
    );
    let base = rect.left_bottom() + Vec2::new(5.0, -5.0);
    let heights = [7.0, 11.0, 5.0];
    for (i, height) in heights.iter().enumerate() {
        painter.rect_filled(
            Rect::from_min_size(
                Pos2::new(base.x + i as f32 * 4.6, base.y - height),
                Vec2::new(2.8, *height),
            ),
            CornerRadius::same(1),
            if i == 1 {
                theme::accent()
            } else {
                theme::text()
            },
        );
    }
}

fn paint_link_row(ui: &mut Ui, rect: Rect, linked: bool) {
    let painter = ui.painter();
    painter.line_segment(
        [
            Pos2::new(rect.left() + 20.0, rect.center().y),
            Pos2::new(rect.center().x - 24.0, rect.center().y),
        ],
        Stroke::new(1.0_f32, theme::border_soft()),
    );
    painter.line_segment(
        [
            Pos2::new(rect.center().x + 24.0, rect.center().y),
            Pos2::new(rect.right() - 20.0, rect.center().y),
        ],
        Stroke::new(1.0_f32, theme::border_soft()),
    );
    let button = Rect::from_center_size(rect.center(), Vec2::new(38.0, 26.0));
    let hovered = ui
        .ctx()
        .pointer_hover_pos()
        .map(|p| button.contains(p))
        .unwrap_or(false);
    painter.rect(
        button,
        CornerRadius::same(theme::RADIUS_MD),
        if linked {
            theme::mix(theme::panel(), theme::accent(), 24.0 / 255.0)
        } else {
            theme::field()
        },
        Stroke::new(
            1.0_f32,
            if linked {
                theme::accent()
            } else if hovered {
                theme::muted()
            } else {
                theme::border()
            },
        ),
        StrokeKind::Inside,
    );
    theme::chain_icon(
        painter,
        button.shrink(8.0),
        if linked {
            theme::accent()
        } else {
            theme::muted()
        },
        linked,
    );
}

#[derive(Clone, Copy)]
enum WindowButton {
    Minimize,
    Maximize,
    Close,
}

fn window_button(ui: &mut Ui, kind: WindowButton, hide_to_tray: bool) -> bool {
    // The full title-bar height, so a highlight covers top to bottom with no gap.
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(WINDOW_BUTTON_W, TITLEBAR_HEIGHT), Sense::click());
    let hovered = response.hovered();
    let close = matches!(kind, WindowButton::Close);
    if hovered {
        // A title-bar button highlights its whole cell, square, like a native
        // window button: no inset and no rounded "squircle" around the icon.
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(0),
            if close {
                theme::mix(theme::panel_deep(), theme::red(), 50.0 / 255.0)
            } else {
                theme::card_hover()
            },
        );
    }
    let press = anim::press(
        ui,
        Id::unique(("window_button", kind as i32)),
        response.is_pointer_button_down_on(),
    );
    press_overlay(ui.painter(), rect, 0, press);
    let color = if close && hovered {
        theme::red()
    } else if hovered {
        theme::text()
    } else {
        theme::muted()
    };
    let c = rect.center();
    let stroke = Stroke::new(1.2_f32, color);
    match kind {
        WindowButton::Minimize => {
            ui.painter().line_segment(
                [
                    Pos2::new(c.x - 5.0, c.y + 4.0),
                    Pos2::new(c.x + 5.0, c.y + 4.0),
                ],
                stroke,
            );
        }
        WindowButton::Maximize => {
            ui.painter().rect_stroke(
                Rect::from_center_size(c, Vec2::new(10.0, 10.0)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Inside,
            );
        }
        WindowButton::Close => {
            ui.painter()
                .line_segment([c + Vec2::new(-4.5, -4.5), c + Vec2::new(4.5, 4.5)], stroke);
            ui.painter()
                .line_segment([c + Vec2::new(4.5, -4.5), c + Vec2::new(-4.5, 4.5)], stroke);
        }
    }
    let tooltip = match kind {
        WindowButton::Minimize => {
            if hide_to_tray {
                "Hide to tray"
            } else {
                "Minimize"
            }
        }
        WindowButton::Maximize => {
            if ui
                .ctx()
                .input(|input| input.viewport().maximized.unwrap_or(false))
            {
                "Restore"
            } else {
                "Maximize"
            }
        }
        WindowButton::Close => "Close",
    };
    let response = response.on_hover_text(tooltip);
    response.clicked()
}

/// The one place settings become loader caps.
fn caps_from_settings(cfg: &storage::Settings) -> policy::Caps {
    policy::Caps::from_budget_mb(cfg.ram_budget_mb)
}

fn format_gain_db(db: f32) -> String {
    if db.abs() < 0.05 {
        "0.0 dB".to_string()
    } else {
        // Signed on purpose: the sign carries the meaning (boost or trim).
        format!("{db:+.1} dB")
    }
}

/// Snap a trim to the dialog's step and to the engine's range, so every value
/// the dialog can produce is one the slider can also show (FR-5.3.17).
fn snap_gain_db(db: f32) -> f32 {
    let snapped = (db / GAIN_DIALOG_STEP_DB).round() * GAIN_DIALOG_STEP_DB;
    // `-0.0 == 0.0`, so this also keeps the field from reading "-0.0".
    clamp_gain_db(if snapped == 0.0 { 0.0 } else { snapped })
}

/// The trim dialog's numeric field, parsed: `None` for anything that is not a
/// finite number (the dialog then keeps its pending value instead of committing
/// garbage); a number is clamped into the range and snapped to a step. The unit
/// is optional, so the field's own `"+3.0 dB"` text round-trips.
fn parse_gain_db(text: &str) -> Option<f32> {
    let number = text.trim().trim_end_matches(['d', 'D', 'b', 'B']).trim();
    let db = number.parse::<f32>().ok()?;
    if db.is_finite() {
        Some(snap_gain_db(db))
    } else {
        None
    }
}

fn level_x(bar: Rect, db: f32) -> f32 {
    let t = (db.clamp(-60.0, 0.0) + 60.0) / 60.0;
    bar.left() + bar.width() * t
}

fn draw_level_bar(painter: &egui::Painter, bar: Rect, db: f32, peak_db: f32) {
    painter.rect_filled(bar, CornerRadius::same(2), theme::field());
    let zones = [
        (-60.0f32, -18.0f32, theme::meter_low()),
        (-18.0, -6.0, theme::meter_mid()),
        (-6.0, 0.0, theme::meter_high()),
    ];
    let level = level_x(bar, db);
    for (low, high, color) in zones {
        let left = level_x(bar, low);
        let right = level_x(bar, high);
        let zone = Rect::from_min_max(Pos2::new(left, bar.top()), Pos2::new(right, bar.bottom()));
        painter.rect_filled(zone, CornerRadius::ZERO, theme::alpha(color, 34));
        if level > left {
            let fill =
                Rect::from_min_max(zone.left_top(), Pos2::new(level.min(right), bar.bottom()));
            painter.rect_filled(fill, CornerRadius::ZERO, color);
        }
    }
    if peak_db > -59.5 {
        let x = level_x(bar, peak_db).round();
        painter.line_segment(
            [
                Pos2::new(x, bar.top() - 1.0),
                Pos2::new(x, bar.bottom() + 1.0),
            ],
            Stroke::new(1.0_f32, theme::text()),
        );
    }
}

fn paint_play_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let center = rect.center();
    let size = rect.width().min(rect.height()) * 0.34;
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(center.x - size * 0.55, center.y - size),
            Pos2::new(center.x - size * 0.55, center.y + size),
            Pos2::new(center.x + size, center.y),
        ],
        color,
        Stroke::NONE,
    ));
}

fn paint_stop_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height()) * 0.52;
    painter.rect_filled(
        Rect::from_center_size(rect.center(), Vec2::splat(side)),
        CornerRadius::same(2),
        color,
    );
}

fn paint_folder_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let width = rect.width();
    let height = rect.height();
    let stroke = Stroke::new(1.2_f32, color);
    let body = Rect::from_min_max(
        Pos2::new(rect.left() + width * 0.1, rect.top() + height * 0.32),
        Pos2::new(rect.right() - width * 0.1, rect.bottom() - height * 0.12),
    );
    painter.rect_stroke(body, CornerRadius::same(2), stroke, StrokeKind::Inside);
    painter.line_segment(
        [
            Pos2::new(rect.left() + width * 0.22, rect.top() + height * 0.32),
            Pos2::new(rect.left() + width * 0.22, rect.top() + height * 0.2),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(rect.left() + width * 0.22, rect.top() + height * 0.2),
            Pos2::new(rect.left() + width * 0.48, rect.top() + height * 0.2),
        ],
        stroke,
    );
}

/// Shared switch styling for the sidebar and Settings.
fn paint_switch(painter: &egui::Painter, rect: Rect, on: bool, mixed: bool, enabled: bool) {
    let track = if !enabled {
        theme::field()
    } else if on {
        theme::accent()
    } else if mixed {
        theme::mix(theme::card_hover(), theme::purple(), 90.0 / 255.0)
    } else {
        theme::card_hover()
    };
    painter.rect_filled(rect, CornerRadius::same(11), track);
    let border = if !enabled || !(on || mixed) {
        theme::border()
    } else if on {
        theme::accent()
    } else {
        theme::purple()
    };
    painter.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let knob_x = if on {
        rect.right() - 11.0
    } else if mixed {
        rect.center().x
    } else {
        rect.left() + 11.0
    };
    painter.circle_filled(
        Pos2::new(knob_x, rect.center().y),
        8.0,
        if enabled {
            theme::text()
        } else {
            theme::faint()
        },
    );
}

fn resolve_device(
    devices: &[DeviceInfo],
    id: Option<&str>,
    name: Option<&str>,
) -> Option<DeviceInfo> {
    if let Some(id) = id {
        if let Some(found) = devices.iter().find(|d| d.id == id) {
            return Some(found.clone());
        }
    }
    if let Some(name) = name {
        if let Some(found) = devices.iter().find(|d| d.name == name) {
            return Some(found.clone());
        }
    }
    None
}

/// The stored label for "this slot is deliberately silent" — the device
/// selector's None row (FR-5.5.9).
///
/// Silence is stored as the slot's *name* with no id, because a settings field
/// cannot express "chosen to be silent" and "never configured" at once: an empty
/// pair is the first-run state that startup resolution fills in, while this label
/// is a choice that survives a restart. It is also what the selector shows, so the
/// board names the state the same way the user picked it.
const SILENT_DEVICE_LABEL: &str = "None (silent)";

/// Whether the user chose "None (silent)" for this slot.
fn slot_is_silent(cfg: &storage::Settings, slot: Slot) -> bool {
    let (id, name) = slot_endpoint(cfg, slot);
    id.is_none() && name.as_deref() == Some(SILENT_DEVICE_LABEL)
}

/// The stored endpoint (id, friendly name) for one slot. One mapping, read by
/// routing, the device refresh and the device selector.
fn slot_endpoint(cfg: &storage::Settings, slot: Slot) -> (&Option<String>, &Option<String>) {
    match slot {
        Slot::Monitor => (&cfg.monitor_device, &cfg.monitor_name),
        Slot::Cable => (&cfg.cable_device, &cfg.cable_name),
    }
}

/// True when `slot` may take `device_id`: the other output must not own it.
///
/// One endpoint cannot serve both slots - the second stream would either be
/// closed or feed the endpoint two copies of the same mix - so the UI refuses
/// the choice rather than changing the device behind the user's back
/// (FR-5.5.2).
fn device_is_free(cfg: &storage::Settings, slot: Slot, device_id: &str) -> bool {
    let other = match slot {
        Slot::Monitor => Slot::Cable,
        Slot::Cable => Slot::Monitor,
    };
    let (other_id, _) = slot_endpoint(cfg, other);
    other_id.as_deref() != Some(device_id)
}

/// Write both halves of a slot's endpoint at once, so an id and the label that
/// describes it can never disagree.
fn set_slot_endpoint(
    cfg: &mut storage::Settings,
    slot: Slot,
    id: Option<String>,
    name: Option<String>,
) {
    match slot {
        Slot::Monitor => {
            cfg.monitor_device = id;
            cfg.monitor_name = name;
        }
        Slot::Cable => {
            cfg.cable_device = id;
            cfg.cable_name = name;
        }
    }
}

/// A device whose name says it is a virtual cable. The one predicate for "this
/// is probably the streaming endpoint": startup resolution and the routing
/// fallback both read it.
fn looks_virtual(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("cable") || name.contains("virtual")
}

/// Where one slot should play now, and what had to be substituted to get there.
struct SlotRoute {
    /// A real device from the enumeration — never a configured id dressed up as
    /// one, so the engine always talks to something that exists.
    device: Option<DeviceInfo>,
    /// Set when the configured device is gone: `"Headphones" not found - using
    /// "Speakers"`, for the activity log (FR-5.5.8).
    substituted: Option<String>,
}

/// Resolve one slot against the live device list, keeping the stored endpoint
/// untouched so a re-plugged device comes back on the next refresh (FR-5.5.7).
///
/// Order: the stored id, then the stored friendly name, then a substitute —
/// the Windows default, then the first device; the Cable prefers a device whose
/// name says "cable"/"virtual" and never the one the Monitor already uses.
///
/// A slot the user set to "None (silent)" resolves to no device at all: it is
/// not "unconfigured", and substituting a device here is exactly the bug where
/// the previous output kept playing after the user switched the slot off
/// (FR-5.5.9).
fn route_slot(
    devices: &[DeviceInfo],
    default_id: Option<&str>,
    slot: Slot,
    cfg: &storage::Settings,
    // `exclude`: endpoint id the fallback must avoid (the other slot's resolved or
    // configured device), so one endpoint cannot end up serving both slots.
    exclude: Option<&str>,
) -> SlotRoute {
    if slot_is_silent(cfg, slot) {
        return SlotRoute {
            device: None,
            substituted: None,
        };
    }
    let (id, name) = slot_endpoint(cfg, slot);
    if let Some(device) = resolve_device(devices, id.as_deref(), name.as_deref()) {
        return SlotRoute {
            device: Some(device),
            substituted: None,
        };
    }
    let configured = name.clone().or_else(|| id.clone());
    // An unconfigured Cable is the first-run state, not a device that vanished:
    // startup (`resolve_outputs`) only seeds it when a virtual cable exists, so
    // substituting an arbitrary second output here would start playing on it
    // with no log line (FR-5.5.7/5.5.9). Monitor keeps its default first-run
    // device; that case is covered by `an_unconfigured_slot_takes_the_default_without_a_warning`.
    if configured.is_none() && slot == Slot::Cable {
        return SlotRoute {
            device: None,
            substituted: None,
        };
    }

    let free = |device: &&DeviceInfo| exclude.map(|id| device.id != id).unwrap_or(true);
    let by_default = || {
        default_id
            .and_then(|id| {
                devices
                    .iter()
                    .find(|device| device.id == id && free(device))
            })
            .cloned()
    };
    let first = || devices.iter().find(|device| free(device)).cloned();
    let fallback = match slot {
        Slot::Monitor => by_default().or_else(first),
        Slot::Cable => devices
            .iter()
            .find(|device| looks_virtual(&device.name) && free(device))
            .cloned()
            .or_else(by_default)
            .or_else(first),
    };

    // Nothing configured and nothing to fall back to is the first-run state, not
    // a failure; only a configured-but-gone device is worth reporting.
    let substituted = fallback.as_ref().and_then(|device| {
        configured
            .map(|configured| format!("\"{configured}\" not found - using \"{}\"", device.name))
    });

    SlotRoute {
        device: fallback,
        substituted,
    }
}

/// What the configured endpoints resolved to.
struct OutputSelection {
    monitor: Option<DeviceInfo>,
    cable: Option<DeviceInfo>,
    /// Log line when a virtual cable had to be guessed ("Auto-selected …").
    note: Option<String>,
}

/// The one place Monitor/Cable are resolved from settings at startup: the stored
/// id, then the friendly name, then (Monitor) the Windows default and the first
/// device; the Cable falls back to a device whose name says "cable"/"virtual".
/// A slot that had no endpoint is written back into `cfg` so the next launch
/// resolves the same one; a stored endpoint is never overwritten (FR-5.5.7).
///
/// A slot the user set to "None (silent)" is left empty and stays silent: the
/// stored choice is not overwritten by a fresh guess (FR-5.5.9).
///
/// Startup, config import and "Reset all settings" all go through here. Runtime
/// re-routing deliberately does not: it keeps the stored endpoint and reports a
/// substitution instead (`route_slot`).
fn resolve_outputs(
    devices: &[DeviceInfo],
    default_id: Option<&str>,
    cfg: &mut storage::Settings,
) -> OutputSelection {
    // Read before any write-back: an endpoint the user configured — even one that
    // is unplugged right now — is theirs to keep.
    let monitor_unset = cfg.monitor_device.is_none() && cfg.monitor_name.is_none();
    let cable_unset = cfg.cable_device.is_none() && cfg.cable_name.is_none();

    let monitor_silent = slot_is_silent(cfg, Slot::Monitor);
    let monitor = if monitor_silent {
        None
    } else {
        resolve_device(
            devices,
            cfg.monitor_device.as_deref(),
            cfg.monitor_name.as_deref(),
        )
        .or_else(|| {
            default_id.and_then(|id| devices.iter().find(|device| device.id == id).cloned())
        })
        .or_else(|| devices.first().cloned())
    };

    let mut note = None;
    let cable_silent = slot_is_silent(cfg, Slot::Cable);
    let mut cable = if cable_silent {
        None
    } else {
        resolve_device(
            devices,
            cfg.cable_device.as_deref(),
            cfg.cable_name.as_deref(),
        )
    };
    if cable.is_none() && !cable_silent {
        cable = devices
            .iter()
            .find(|device| {
                looks_virtual(&device.name)
                    && monitor
                        .as_ref()
                        .map(|monitor| monitor.id != device.id)
                        .unwrap_or(true)
            })
            .cloned();
        // Only a genuine first-run guess is announced as an auto-selection; a
        // configured cable that is gone is a substitution, reported by `route_slot`.
        if let (Some(found), true) = (&cable, cable_unset) {
            note = Some(format!("Auto-selected virtual cable: {}", found.name));
        }
    }

    if let Some(device) = monitor.as_ref().filter(|_| monitor_unset) {
        set_slot_endpoint(
            cfg,
            Slot::Monitor,
            Some(device.id.clone()),
            Some(device.name.clone()),
        );
    }
    if let Some(device) = cable.as_ref().filter(|_| cable_unset) {
        set_slot_endpoint(
            cfg,
            Slot::Cable,
            Some(device.id.clone()),
            Some(device.name.clone()),
        );
    }

    OutputSelection {
        monitor,
        cable,
        note,
    }
}

/// Linked outputs are one level: the cable follows the monitor.
fn link_output_volumes(cfg: &mut storage::Settings) {
    if cfg.link_volumes {
        cfg.cable_volume = cfg.monitor_volume;
    }
}

/// Register every board sound with the playback registry. Startup and config
/// import both use it, so an imported board is registered exactly like a loaded
/// one.
fn register_members(playback: &Playback, bins: &[Bin]) {
    for bin in bins {
        for member in &bin.members {
            playback.register(
                member.id,
                member.path.clone(),
                member.volume,
                member.gain_db,
            );
        }
    }
}

/// Build the runtime tabs/bins from their storage shape. Returns the warnings
/// the board produced (invalid or blocked hotkeys) for the caller to log.
///
/// Startup and config import both go through this, so a bundle that imports
/// builds the same board a restart would. A chord capture refuses is unbindable
/// here too (F5): the bin is kept, only its binding is dropped.
fn build_board(
    stored: &[storage::LibraryConfig],
    preload_hotkey_sounds: bool,
) -> (Vec<Library>, Vec<Bin>, Vec<String>) {
    let mut libraries = Vec::with_capacity(stored.len());
    let mut bins = Vec::new();
    let mut warnings = Vec::new();

    for library in stored {
        libraries.push(Library {
            id: library.id,
            name: library.name.clone(),
        });
        for stored_bin in &library.bins {
            let hotkey = match stored_bin.hotkey.as_deref().map(parse_bindable) {
                Some(Ok(hotkey)) => Some(hotkey),
                Some(Err(err)) => {
                    warnings.push(format!(
                        "Hotkey for \"{}\" is invalid: {err}",
                        stored_bin.name
                    ));
                    None
                }
                None => None,
            };
            let members: Vec<Sound> = stored_bin
                .sounds
                .iter()
                .map(|sound| {
                    let path = model::resolve_path(&sound.path);
                    Sound {
                        id: sound.id,
                        name: display_name(&path),
                        path,
                        volume: sound.volume.clamp(0.0, 1.0),
                        gain_db: clamp_gain_db(sound.gain_db),
                        // Only a bound bin can retain anything (FR-5.3.5).
                        ram: hotkey.is_some() && sound.ram.unwrap_or(preload_hotkey_sounds),
                        path_label: String::new(),
                    }
                })
                .collect();
            // Normalize already drops empty bins; a hand-built bundle must not
            // resurrect one.
            if members.is_empty() {
                continue;
            }
            let mut entry = Bin {
                id: stored_bin.id,
                name: stored_bin.name.clone(),
                hotkey,
                library_id: library.id,
                members,
                search_key: String::new(),
                hotkey_label: None,
                flash_until: None,
                playing_member: None,
                played_at: None,
            };
            entry.refresh_labels();
            bins.push(entry);
        }
    }

    (libraries, bins, warnings)
}

#[cfg(test)]
mod tests {
    // Volume curve coverage lives in `ui::volume::tests`.

    use super::*;

    fn bound_member() -> Sound {
        let mut member = Sound {
            id: 7,
            name: "Airhorn".to_string(),
            path: PathBuf::from("airhorn.wav"),
            volume: 1.0,
            gain_db: 0.0,
            ram: true,
            path_label: String::new(),
        };
        member.refresh_labels();
        member
    }

    fn bound_bin() -> Bin {
        let mut bin = Bin {
            id: 7,
            name: "Airhorn".to_string(),
            hotkey: Some(Hotkey::parse("Ctrl+1").expect("test hotkey parses")),
            library_id: 1,
            members: vec![bound_member()],
            search_key: String::new(),
            hotkey_label: None,
            flash_until: None,
            playing_member: None,
            played_at: None,
        };
        bin.refresh_labels();
        bin
    }

    fn bin_with_id(id: u64) -> Bin {
        let mut bin = bound_bin();
        bin.id = id;
        bin.members[0].id = id;
        bin
    }

    /// A real file on disk, so `Playable` can stat and lock it. Content is never
    /// decoded in these tests.
    fn temp_audio_path(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "sounddeck-test-{tag}-{}-{}.wav",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::write(&path, [0u8; 16]).expect("write temp audio");
        path
    }

    #[test]
    fn undo_restores_a_present_file_without_flagging_it_missing() {
        let path = temp_audio_path("undo");
        let playback = Playback::new(Arc::new(Engine::new(1.0, 1.0, 0.0)));

        let mut present = bin_with_id(11);
        present.members[0].path = path.clone();
        let mut bins = Vec::new();
        assert_eq!(
            restore_bins(&mut bins, &playback, vec![(present, 0)]),
            vec![11]
        );
        let info = playback.info(11);
        assert!(!info.missing, "an existing file must not come back missing");
        assert!(info.error.is_none());

        // The old bug judged from the board, which no longer held the sound, so
        // this case came back flagged too. A genuinely absent file still is.
        let gone = std::env::temp_dir().join("sounddeck-test-undo-gone.wav");
        let mut absent = bin_with_id(12);
        absent.members[0].path = gone;
        let ids = restore_bins(&mut bins, &playback, vec![(absent, 1)]);
        assert_eq!(ids, vec![12]);
        assert!(playback.info(12).missing);
        assert_eq!(bins.len(), 2, "both bins are on the board again");
        assert_eq!(bins[1].id, 12, "restored at the recorded index");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_batch_undo_restores_every_bin_at_its_original_index() {
        let playback = Playback::new(Arc::new(Engine::new(1.0, 1.0, 0.0)));
        let mut bins = vec![
            bin_with_id(1),
            bin_with_id(2),
            bin_with_id(3),
            bin_with_id(4),
        ];
        // Remove 2 and 4, exactly as `remove_bins` records them.
        let removed = vec![(bins.remove(1), 1), (bins.remove(2), 3)];
        assert_eq!(
            bins.iter().map(|bin| bin.id).collect::<Vec<_>>(),
            vec![1, 3]
        );

        let ids = restore_bins(&mut bins, &playback, removed);
        assert_eq!(ids, vec![2, 4]);
        assert_eq!(
            bins.iter().map(|bin| bin.id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4],
            "ascending insert order rebuilds the original list"
        );
    }

    #[test]
    fn only_hotkey_bins_in_the_active_library_are_ram_eligible() {
        let bin = bound_bin();
        assert!(ram_eligible(&bin, 1));
        assert!(
            !ram_eligible(&bin, 2),
            "another tab's bins are never preloaded"
        );
        let mut unbound = bound_bin();
        unbound.hotkey = None;
        assert!(!ram_eligible(&unbound, 1), "no hotkey, no retention");
    }

    #[test]
    fn relinking_rebuilds_the_search_key_and_the_tooltip() {
        let mut bin = bound_bin();
        bin.members[0].path = PathBuf::from("old").join("Clown_Horn.wav");
        bin.members[0].name = "Clown_Horn".into();
        bin.refresh_labels();
        assert!(bin.search_key.contains("airhorn"), "the bin name matches");
        assert!(bin.search_key.contains("clown_horn"));
        assert!(bin.members[0].path_label.ends_with("Clown_Horn.wav"));

        bin.members[0].path = PathBuf::from("new").join("Party_Horn.wav");
        bin.members[0].name = "Party_Horn".into();
        bin.refresh_labels();
        assert!(
            !bin.search_key.contains("clown_horn"),
            "the old file name must not linger"
        );
        assert!(bin.search_key.contains("party_horn"));
        assert!(
            bin.members[0].path_label.ends_with("Party_Horn.wav"),
            "the card tooltip follows the new path"
        );

        // The pill text is cached beside them and follows the binding.
        assert_eq!(bin.hotkey_label.as_deref(), Some("Ctrl+1"));
        bin.hotkey = None;
        bin.refresh_hotkey_label();
        assert_eq!(bin.hotkey_label, None);
    }

    #[test]
    fn a_drop_resolves_its_target_by_id() {
        let rects = vec![(7u64, Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.0)))];
        assert_eq!(drop_target(&rects, Pos2::new(5.0, 5.0)), Some(7));
        assert_eq!(drop_target(&rects, Pos2::new(50.0, 5.0)), None);
        assert_eq!(drop_target(&[], Pos2::ZERO), None);
    }

    /// A tab is a move-to-library; a card body merges; `Alt` (or a gap) inserts
    /// before/after. Tabs are outside the board so the two never fight (B11).
    #[test]
    fn a_drop_on_a_library_tab_resolves_that_library() {
        let tabs = vec![(4u64, Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.0)))];
        let cards = vec![(
            9u64,
            Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::splat(100.0)),
        )];
        let rows = vec![(
            9u64,
            Rect::from_min_size(Pos2::new(40.0, 400.0), Vec2::new(400.0, 40.0)),
        )];

        assert_eq!(
            drop_landing(
                &tabs,
                &cards,
                &rows,
                Pos2::new(5.0, 5.0),
                false,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Library(4))
        );
        assert_eq!(
            drop_landing(
                &tabs,
                &cards,
                &rows,
                Pos2::new(150.0, 150.0),
                false,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Merge(9)),
            "the card body merges"
        );
        assert_eq!(
            drop_landing(
                &tabs,
                &cards,
                &rows,
                Pos2::new(120.0, 150.0),
                true,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Insert {
                target: 9,
                side: DropSide::Before
            }),
            "Alt on the left half inserts before"
        );
        assert_eq!(
            drop_landing(
                &tabs,
                &cards,
                &rows,
                Pos2::new(180.0, 150.0),
                true,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Insert {
                target: 9,
                side: DropSide::After
            }),
            "Alt on the right half inserts after"
        );
        assert_eq!(
            drop_landing(
                &tabs,
                &cards,
                &rows,
                Pos2::new(150.0, 400.0),
                false,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Insert {
                target: 9,
                side: DropSide::After
            }),
            "the empty area below appends"
        );
        assert_eq!(
            drop_landing(
                &tabs,
                &cards,
                &rows,
                Pos2::new(200.0, 420.0),
                false,
                ItemLayout::List,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Merge(9)),
            "a list row is the same card body in List"
        );
    }

    #[test]
    fn a_drop_outside_every_card_inserts_at_the_nearest_edge() {
        let cards = vec![
            (
                1u64,
                Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(100.0, 100.0)),
            ),
            (
                2u64,
                Rect::from_min_size(Pos2::new(120.0, 0.0), Vec2::new(100.0, 100.0)),
            ),
        ];
        assert_eq!(
            drop_landing(
                &[],
                &cards,
                &[],
                Pos2::new(110.0, -40.0),
                false,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Insert {
                target: 1,
                side: DropSide::After
            })
        );
        assert_eq!(
            drop_landing(
                &[],
                &cards,
                &[],
                Pos2::new(110.0, 300.0),
                true,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            Some(DropLanding::Insert {
                target: 1,
                side: DropSide::After
            })
        );
        assert_eq!(
            drop_landing(
                &[],
                &[],
                &[],
                Pos2::ZERO,
                false,
                ItemLayout::Grid,
                Rect::EVERYTHING
            ),
            None
        );
    }

    #[test]
    fn a_drop_outside_the_board_view_is_a_cancel() {
        let cards = vec![(
            1u64,
            Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(100.0, 100.0)),
        )];
        let view = Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(400.0, 400.0));
        assert_eq!(
            drop_landing(
                &[],
                &cards,
                &[],
                Pos2::new(20.0, 200.0),
                false,
                ItemLayout::Grid,
                view
            ),
            None,
            "releasing over the sidebar must not reorder"
        );
        assert_eq!(
            drop_landing(
                &[],
                &cards,
                &[],
                Pos2::new(150.0, 150.0),
                false,
                ItemLayout::Grid,
                view
            ),
            Some(DropLanding::Merge(1))
        );
    }

    #[test]
    fn cycling_libraries_wraps_in_both_directions() {
        let libraries: Vec<Library> = [3u64, 5, 8]
            .iter()
            .map(|id| Library {
                id: *id,
                name: format!("Library {id}"),
            })
            .collect();

        assert_eq!(cycle_library(&libraries, 3, 1), Some(5));
        assert_eq!(cycle_library(&libraries, 5, 1), Some(8));
        assert_eq!(cycle_library(&libraries, 8, 1), Some(3), "next wraps");
        assert_eq!(cycle_library(&libraries, 3, -1), Some(8), "previous wraps");
        assert_eq!(cycle_library(&libraries, 5, -1), Some(3));
    }

    /// G3: egui reads Tab for focus navigation at the start of the pass, before
    /// `update` runs, so a Ctrl+Tab press would otherwise drop focus — and an
    /// "active" skin — onto the first clickable widget, and the next press
    /// would look like typing. Parking the focus on an id no widget owns is what
    /// cancels that move; this pins the mechanism so an egui bump cannot bring
    /// the dead chord back silently.
    #[test]
    fn a_parked_focus_cancels_the_move_a_tab_press_makes() {
        let probe = Id::unique("focus_probe");

        fn focused_after_a_tab_pass(park: bool) -> Option<Id> {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if park {
                        ui.ctx()
                            .memory_mut(|memory| memory.request_focus(Id::unique(TAB_FOCUS_BLOCK)));
                    }
                    ui.interact(ui.max_rect(), Id::unique("focus_probe"), Sense::click());
                });
            });
            // A headless pass has no renderer to apply the font atlas to.
            output.textures_delta.clear();
            ctx.memory(|memory| memory.focused())
        }

        assert_eq!(
            focused_after_a_tab_pass(false),
            Some(probe),
            "a bare Tab press focuses the first clickable widget"
        );
        assert_eq!(
            focused_after_a_tab_pass(true),
            Some(Id::unique(TAB_FOCUS_BLOCK)),
            "the park holds the focus, so no widget is granted it — and `update` \
             clears exactly this id again after painting"
        );
    }

    #[test]
    fn cycling_libraries_is_a_no_op_with_a_single_library() {
        let one = vec![Library {
            id: 1,
            name: "Main".into(),
        }];
        assert_eq!(cycle_library(&one, 1, 1), None);
        assert_eq!(cycle_library(&one, 1, -1), None);
        assert_eq!(cycle_library(&[], 1, 1), None);
        // An active id that is not on the board cycles nowhere rather than
        // guessing a starting point.
        assert_eq!(cycle_library(&one, 99, 1), None);
    }

    #[test]
    fn moving_a_bin_keeps_the_rest_in_order() {
        let mut bins = vec![bin_with_id(1), bin_with_id(2), bin_with_id(3)];
        // Dropping after 3 puts the bin at the end, keeping the rest in order.
        assert!(move_bins_block(&mut bins, &[1], 3, DropSide::After));
        let ids: Vec<u64> = bins.iter().map(|bin| bin.id).collect();
        assert_eq!(ids, vec![2, 3, 1]);

        assert!(
            !move_bins_block(&mut bins, &[1], 1, DropSide::Before),
            "a self-drop is a no-op"
        );
        assert!(
            !move_bins_block(&mut bins, &[99], 2, DropSide::After),
            "a stale source is skipped"
        );
        assert!(
            !move_bins_block(&mut bins, &[2], 99, DropSide::After),
            "a stale target is skipped"
        );
        let ids: Vec<u64> = bins.iter().map(|bin| bin.id).collect();
        assert_eq!(ids, vec![2, 3, 1], "skipped drops never reorder");
    }

    #[test]
    fn a_block_dropped_on_itself_does_not_move() {
        let mut bins = vec![
            bin_with_id(1),
            bin_with_id(2),
            bin_with_id(3),
            bin_with_id(4),
        ];
        assert!(
            !move_bins_block(&mut bins, &[2, 3], 3, DropSide::After),
            "the target is inside the block"
        );
        let ids: Vec<u64> = bins.iter().map(|bin| bin.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4], "the board is untouched");
    }

    #[test]
    fn a_block_dragged_right_lands_after_the_target() {
        let mut bins = vec![
            bin_with_id(1),
            bin_with_id(2),
            bin_with_id(3),
            bin_with_id(4),
        ];
        assert!(move_bins_block(&mut bins, &[1, 2], 4, DropSide::After));
        let ids: Vec<u64> = bins.iter().map(|bin| bin.id).collect();
        assert_eq!(ids, vec![3, 4, 1, 2]);
    }

    #[test]
    fn a_block_dragged_left_lands_before_the_target() {
        let mut bins = vec![
            bin_with_id(1),
            bin_with_id(2),
            bin_with_id(3),
            bin_with_id(4),
        ];
        assert!(move_bins_block(&mut bins, &[3, 4], 1, DropSide::Before));
        let ids: Vec<u64> = bins.iter().map(|bin| bin.id).collect();
        assert_eq!(ids, vec![3, 4, 1, 2]);
    }

    #[test]
    fn a_block_with_a_stale_target_is_skipped() {
        let mut bins = vec![bin_with_id(1), bin_with_id(2), bin_with_id(3)];
        assert!(!move_bins_block(&mut bins, &[1, 2], 99, DropSide::After));
        let ids: Vec<u64> = bins.iter().map(|bin| bin.id).collect();
        assert_eq!(ids, vec![1, 2, 3], "a stale drop never reorders");
    }

    #[test]
    fn a_device_owned_by_the_other_slot_is_refused() {
        let cfg = storage::Settings {
            monitor_device: Some("monitor-id".into()),
            cable_device: Some("cable-id".into()),
            ..Default::default()
        };
        assert!(!device_is_free(&cfg, Slot::Cable, "monitor-id"));
        assert!(!device_is_free(&cfg, Slot::Monitor, "cable-id"));
        assert!(device_is_free(&cfg, Slot::Monitor, "monitor-id"));
        assert!(device_is_free(&cfg, Slot::Cable, "cable-id"));
        assert!(device_is_free(&cfg, Slot::Cable, "third-id"));
    }

    #[test]
    fn an_unconfigured_or_silent_slot_blocks_no_device() {
        let cfg = storage::Settings {
            monitor_device: Some("monitor-id".into()),
            cable_device: None,
            // A silent slot stores a label and no id, so it cannot conflict.
            cable_name: Some(SILENT_DEVICE_LABEL.into()),
            ..Default::default()
        };
        assert!(device_is_free(&cfg, Slot::Cable, "any-id"));
        assert!(device_is_free(&cfg, Slot::Monitor, "any-id"));
    }

    #[test]
    fn the_meter_attacks_instantly_and_decays_to_the_floor() {
        let mut db = METER_FLOOR_DB;
        let mut peak = METER_FLOOR_DB;
        let mut peak_at = Instant::now();
        let now = Instant::now();

        // -20 dBFS is shown in the same frame it arrives.
        smooth_meter(&mut db, &mut peak, &mut peak_at, 0.1, 0.033, now);
        assert!((db + 20.0).abs() < 0.01);
        assert!((peak + 20.0).abs() < 0.01);

        // Silence releases by the configured rate, never below the floor.
        smooth_meter(&mut db, &mut peak, &mut peak_at, 0.0, 0.1, now);
        assert!(db < -20.0);
        let later = now + METER_PEAK_HOLD + Duration::from_millis(100);
        for _ in 0..200 {
            smooth_meter(&mut db, &mut peak, &mut peak_at, 0.0, 0.1, later);
        }
        assert_eq!(db, METER_FLOOR_DB);
        assert_eq!(peak, METER_FLOOR_DB);
    }

    #[test]
    fn unbinding_clears_the_hotkey_and_ram_preload() {
        let mut bin = bound_bin();
        let dropped = unbind(&mut bin).map(|hotkey| hotkey.label());
        assert_eq!(dropped, Some("Ctrl+1".to_string()));
        assert_eq!(bin.hotkey, None);
        assert!(
            bin.members.iter().all(|member| !member.ram),
            "every member loses its preload flag"
        );
        assert_eq!(bin.hotkey_label, None, "the pill text follows the binding");
        // Unbinding a bin that has no hotkey is a no-op, never a panic.
        assert_eq!(unbind(&mut bin), None);
        assert_eq!(bin.hotkey, None);
    }

    /// One bulk import must claim each file once and hand out fresh ids, without
    /// re-canonicalizing the library for every candidate.
    #[test]
    fn a_bulk_import_claims_each_file_once() {
        let path = temp_audio_path("claim");
        let mut claimed = HashSet::new();
        assert!(claim_unique(&mut claimed, &path));
        assert!(
            !claim_unique(&mut claimed, &path),
            "the same file is a duplicate"
        );
        // Windows resolves the same file through a differently-cased path.
        let shouty = PathBuf::from(path.to_string_lossy().to_uppercase());
        assert!(
            !claim_unique(&mut claimed, &shouty),
            "case is not a distinct file"
        );

        // A path that does not resolve still has a stable key of its own.
        let missing = std::env::temp_dir().join("sounddeck-test-claim-missing.wav");
        assert!(claim_unique(&mut claimed, &missing));
        assert!(!claim_unique(&mut claimed, &missing));

        let _ = std::fs::remove_file(&path);
    }

    /// An imported bundle builds the same board a restart would: paths resolve
    /// against the app folder, RAM follows a binding only, and a hand-edited
    /// hotkey becomes a warning instead of a lost bin.
    #[test]
    fn an_imported_board_rebuilds_like_startup() {
        let stored = vec![storage::LibraryConfig {
            id: 3,
            name: "Main".into(),
            bins: vec![
                storage::BinConfig {
                    id: 1,
                    name: "Bound".into(),
                    hotkey: Some("Ctrl+1".into()),
                    sounds: vec![storage::SoundConfig {
                        id: 11,
                        path: "audio/bound.wav".into(),
                        volume: 2.0,
                        gain_db: 40.0,
                        ram: None,
                    }],
                },
                storage::BinConfig {
                    id: 2,
                    name: "Broken".into(),
                    hotkey: Some("Ctrl+Nope".into()),
                    sounds: vec![storage::SoundConfig {
                        id: 12,
                        path: "audio/broken.wav".into(),
                        volume: 0.5,
                        gain_db: 0.0,
                        ram: Some(true),
                    }],
                },
            ],
        }];

        let (libraries, bins, warnings) = build_board(&stored, true);

        assert_eq!(libraries.len(), 1);
        assert_eq!(libraries[0].id, 3);
        assert_eq!(bins.len(), 2, "a bad hotkey never drops the bin");
        assert_eq!(
            bins[0].members[0].path,
            model::resolve_path("audio/bound.wav")
        );
        assert_eq!(bins[0].library_id, 3);
        assert_eq!(
            bins[0].members[0].volume, 1.0,
            "volumes are clamped on the way in"
        );
        assert_eq!(
            bins[0].members[0].gain_db, SOUND_GAIN_MAX_DB,
            "trims are clamped on the way in"
        );
        assert!(
            bins[0].members[0].ram,
            "a bound member follows the preload default"
        );
        assert!(!bins[0].search_key.is_empty());
        assert!(bins[1].hotkey.is_none());
        assert!(!bins[1].members[0].ram, "no binding, no retention");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Broken"), "{warnings:?}");

        // With the global preload off, a member without a binding stays on disk.
        let (_, bins, _) = build_board(&stored, false);
        assert!(!bins[0].members[0].ram);
    }

    /// A blocked chord that arrives through a hand-edited config is unbound, and
    /// the bin itself is kept: capture refuses the same chord (F5).
    #[test]
    fn a_stored_blocked_chord_is_unbound_and_the_bin_kept() {
        let stored = vec![storage::LibraryConfig {
            id: 1,
            name: "Main".into(),
            bins: vec![storage::BinConfig {
                id: 1,
                name: "Paste".into(),
                hotkey: Some("Ctrl+V".into()),
                sounds: vec![storage::SoundConfig {
                    id: 1,
                    path: "audio/paste.wav".into(),
                    volume: 1.0,
                    gain_db: 0.0,
                    ram: Some(true),
                }],
            }],
        }];

        let (_, bins, warnings) = build_board(&stored, true);

        assert_eq!(bins.len(), 1, "only the binding is dropped");
        assert_eq!(bins[0].hotkey, None);
        assert!(!bins[0].members[0].ram, "no binding, no retention");
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("Ctrl+V is a system shortcut and can't be used"),
            "{warnings:?}"
        );
    }

    #[test]
    fn new_bin_ids_start_past_everything_on_the_board() {
        let empty: Vec<Bin> = Vec::new();
        assert_eq!(free_bin_id(&empty, 1), 1);
        assert_eq!(free_member_id(&empty, 1), 1);

        let bins = vec![bin_with_id(4), bin_with_id(9)];
        assert_eq!(free_bin_id(&bins, 1), 10, "past the highest bin id");
        assert_eq!(
            free_bin_id(&bins, 20),
            20,
            "the counter wins when it is already ahead"
        );
        assert_eq!(
            free_member_id(&bins, 1),
            10,
            "member ids are tracked separately"
        );
    }

    /// The activity log refreshes a repeated message and drops the oldest once
    /// full, instead of shifting a vector on every overflow.
    #[test]
    fn the_activity_log_dedupes_and_caps() {
        let mut statuses = VecDeque::new();
        for index in 0..MAX_STATUS_ENTRIES + 5 {
            record_status(&mut statuses, StatusKind::Info, format!("entry {index}"));
        }
        assert_eq!(statuses.len(), MAX_STATUS_ENTRIES);
        assert_eq!(
            statuses.front().map(|entry| entry.text.as_str()),
            Some("entry 5"),
            "the oldest entries fall off the front"
        );

        let before = statuses.len();
        record_status(&mut statuses, StatusKind::Error, "entry 204".to_string());
        assert_eq!(statuses.len(), before, "a repeat refreshes, never stacks");
        let newest = statuses.back().expect("the log has an entry");
        assert_eq!(newest.text, "entry 204");
        assert!(
            matches!(newest.kind, StatusKind::Error),
            "the newer kind wins"
        );
    }

    /// Grid and list used to be two renderers; this pins the geometry decisions
    /// the merged one still makes.
    #[test]
    fn item_geometry_matches_the_layout_it_renders() {
        let card = Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, CARD_HEIGHT));
        let grid = item_geometry(ItemLayout::Grid, card, true, true, false);
        assert_eq!(grid.radius, theme::RADIUS_LG);
        assert!(grid.flash_overlay);
        let chip = grid.chip.expect("cards always draw the chip");
        assert!(card.contains_rect(chip));
        assert!(
            grid.name.top() >= chip.bottom(),
            "the name starts below the chip"
        );
        let volume = grid.volume.expect("cards always draw the volume bar");
        assert!(card.contains_rect(volume));
        assert!(card.contains_rect(grid.pill), "the pill stays on the card");
        assert!(
            card.contains_rect(grid.close),
            "the close X stays on the card"
        );
        assert!(
            card.contains_rect(grid.progress),
            "the progress line stays on the card"
        );
        assert!(card.contains_rect(grid.name), "the name stays on the card");
        assert!(
            volume.left() >= grid.pill.right(),
            "the track starts after the pill"
        );
        assert!(
            grid.name.right() <= grid.close.left() + 0.01,
            "the name stops before the close X"
        );

        // Real grid widths (two- and three-column boards) keep the same order;
        // the minimum card may drop the track, so only containment is asserted
        // there.
        for card_width in [245.8_f32, 256.5] {
            let card = Rect::from_min_size(Pos2::ZERO, Vec2::new(card_width, CARD_HEIGHT));
            let grid = item_geometry(ItemLayout::Grid, card, true, true, false);
            assert!(card.contains_rect(grid.pill));
            assert!(card.contains_rect(grid.close));
            assert!(card.contains_rect(grid.progress));
            assert!(card.contains_rect(grid.name));
            if let Some(volume) = grid.volume {
                assert!(card.contains_rect(volume));
                assert!(volume.left() >= grid.pill.right());
            }
            assert!(grid.name.right() <= grid.close.left() + 0.01);
        }

        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(GRID_MIN_CARD_W, CARD_HEIGHT));
        let grid = item_geometry(ItemLayout::Grid, narrow, true, true, false);
        assert!(narrow.contains_rect(grid.pill));
        assert!(narrow.contains_rect(grid.close));
        assert!(narrow.contains_rect(grid.progress));
        assert!(narrow.contains_rect(grid.name));

        let row = Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, ROW_HEIGHT));
        let list = item_geometry(ItemLayout::List, row, true, true, false);
        assert_eq!(list.radius, theme::RADIUS_MD);
        assert!(!list.flash_overlay);
        assert!(row.contains_rect(list.chip.expect("RAM chip while the state is shown")));
        assert!(row.contains_rect(list.pill));
        assert!(row.contains_rect(list.close));
        assert!(row.contains_rect(list.progress));
        assert!(list.pill.right() <= list.close.left() + 0.01);
        let volume = list.volume.expect("a wide row has room for the track");
        assert!(row.contains_rect(volume));
        assert!(
            volume.left() >= list.name.right(),
            "the track starts after the name"
        );

        // RAM state hidden and the file healthy: no chip, and its space goes to
        // the volume track.
        let dense = item_geometry(ItemLayout::List, row, true, false, false);
        assert!(dense.chip.is_none());
        assert!(dense.volume.expect("volume").width() > volume.width());

        // Too narrow for a usable track: dropped instead of squashed.
        let tight = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, ROW_HEIGHT));
        assert!(item_geometry(ItemLayout::List, tight, true, true, false)
            .volume
            .is_none());
    }

    /// A settings row stacks below the width breakpoint and keeps the control
    /// beside the label above it, with room for both.
    #[test]
    fn settings_rows_stack_only_below_the_breakpoint() {
        assert!(row_stacks(SETTINGS_ROW_STACK_W - 1.0));
        assert!(!row_stacks(SETTINGS_ROW_STACK_W));
        assert!(
            !row_stacks(SETTINGS_CONTENT_MAX_W),
            "the widest settings column keeps rows side by side"
        );
        for control in [
            SETTINGS_SWITCH_SIZE.x,
            SETTINGS_BUTTON_SIZE.x,
            SETTINGS_THEME_W,
            SETTINGS_TEXT_COL_W,
            SETTINGS_STATUS_W,
            SETTINGS_HOTKEY_CTRL_W,
        ] {
            assert!(
                SETTINGS_ROW_STACK_W - control - SETTINGS_ROW_LABEL_GAP >= SETTINGS_ROW_LABEL_MIN_W,
                "a {control} px control leaves no room for the label at the breakpoint"
            );
        }
    }

    /// The info column appears only when the main column beside it still keeps
    /// its rows side by side — the two breakpoints come from one derivation.
    #[test]
    fn settings_two_columns_keep_the_main_column_wide_enough_for_its_rows() {
        assert!(!settings_two_columns(SETTINGS_TWO_COLUMN_MIN_W - 1.0));
        assert!(settings_two_columns(SETTINGS_TWO_COLUMN_MIN_W));
        assert!(
            !row_stacks(settings_main_width(SETTINGS_TWO_COLUMN_MIN_W)),
            "at the two-column breakpoint the main column keeps its rows beside the label"
        );
        assert!(
            settings_two_columns(SETTINGS_CONTENT_MAX_W),
            "the widest content shows both columns"
        );
        assert_eq!(
            settings_main_width(SETTINGS_CONTENT_MAX_W) + SETTINGS_COLUMN_GAP + SETTINGS_INFO_COL_W,
            SETTINGS_CONTENT_MAX_W,
            "the columns plus their gap fill the content width exactly"
        );
    }

    /// The key pill stays inside its bounds, so a short chord reads as a key and
    /// a long one cannot push the row's label column.
    #[test]
    fn the_key_pill_stays_between_its_bounds() {
        assert_eq!(key_pill_width(0.0), SETTINGS_HOTKEY_PILL_MIN_W);
        assert_eq!(key_pill_width(10_000.0), SETTINGS_HOTKEY_PILL_MAX_W);
        let text = SETTINGS_HOTKEY_PILL_MIN_W - 2.0 * SETTINGS_HOTKEY_PILL_PAD;
        assert_eq!(
            key_pill_width(text),
            SETTINGS_HOTKEY_PILL_MIN_W,
            "a chord that fits the minimum keeps the pill at its minimum"
        );
        let middle = (SETTINGS_HOTKEY_PILL_MIN_W + SETTINGS_HOTKEY_PILL_MAX_W) * 0.5;
        assert!(
            (key_pill_width(middle - 2.0 * SETTINGS_HOTKEY_PILL_PAD) - middle).abs() < 0.01,
            "a mid-length chord sizes the pill to its text"
        );
    }

    /// The board's one right edge (B4): cards plus gaps fill the content width
    /// exactly, and the toolbar's search field plus gap plus pill do too — so
    /// the last column and the RAM pill end on the same pixel at any width.
    #[test]
    fn the_grid_and_the_toolbar_share_one_content_right_edge() {
        // Board widths for the 960 px default and a 1200 px window: the window
        // less the sidebar and the central panel's 14 px side margins.
        let board_width = |window: f32| window - SIDEBAR_WIDTH - 2.0 * 14.0;
        for window in [960.0_f32, 1200.0] {
            let content = board_width(window);
            assert!(content >= BOARD_CONTENT_MIN_W);

            let (columns, card) = grid_geometry(content);
            assert!((1..=GRID_MAX_COLUMNS).contains(&columns));
            let filled = card * columns as f32 + GRID_GAP * (columns - 1) as f32;
            assert!(
                (filled - content).abs() < 0.01,
                "the grid fills {content} px, not {filled} px, at {window} px"
            );

            let search = search_field_width(content, 164.0, 10.0);
            assert!((search + 10.0 + 164.0 - content).abs() < 0.01);
            // With RAM state hidden the field takes the whole row.
            assert!((search_field_width(content, 0.0, 0.0) - content).abs() < 0.01);
        }
    }

    /// No column count or rounding leaves a gap at the right edge.
    #[test]
    fn the_grid_geometry_never_undershoots_its_width() {
        for width in (BOARD_CONTENT_MIN_W as u32..=1400).step_by(7) {
            let width = width as f32;
            let (columns, card) = grid_geometry(width);
            let filled = card * columns as f32 + GRID_GAP * (columns - 1) as f32;
            assert!(
                (filled - width).abs() < 0.01,
                "{width} px of content left {filled} px of cards"
            );
        }
    }

    /// Right-click on the master gain returns it to unity, which is a value the
    /// slider itself can produce.
    #[test]
    fn the_master_gain_reset_lands_on_unity_inside_the_slider_range() {
        assert_eq!(MASTER_GAIN_NEUTRAL_DB, 0.0, "0 dB is unity gain");
        assert!(MASTER_GAIN_RANGE.contains(&MASTER_GAIN_NEUTRAL_DB));
        assert!(MASTER_GAIN_RANGE.contains(&3.5), "3.5 dB is a legal value");
    }

    /// Modals centre on the body they belong to (B13). The board's content is
    /// left of the window centre (sidebar on the right); the settings body is
    /// right of it (rail on the left) — never the other way round.
    #[test]
    fn a_modal_centres_on_the_content_rect_not_the_window() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 540.0));

        let board = Rect::from_min_max(
            Pos2::new(0.0, 38.0),
            Pos2::new(screen.right() - SIDEBAR_WIDTH, screen.bottom() - 34.0),
        );
        let offset = content_centre_offset(board, screen);
        assert!(
            (offset.x + SIDEBAR_WIDTH * 0.5).abs() < 0.01,
            "a board modal sits half a sidebar left of the window centre"
        );
        assert!(
            (screen.center() + offset - board.center()).length() < 0.01,
            "the anchored centre lands on the board's centre"
        );

        let settings = Rect::from_min_max(
            Pos2::new(200.0, 38.0),
            Pos2::new(screen.right(), screen.bottom() - 34.0),
        );
        let offset = content_centre_offset(settings, screen);
        assert!(
            offset.x > 0.0,
            "a settings modal moves right, never left of centre"
        );
        assert!((screen.center() + offset - settings.center()).length() < 0.01);

        // Nothing painted yet: no correction rather than a NaN anchor.
        assert_eq!(content_centre_offset(Rect::ZERO, screen), Vec2::ZERO);
    }

    fn device(id: &str, name: &str) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: name.into(),
        }
    }

    /// A configured device that is gone must surface a real substitute instead of
    /// a fabricated endpoint, and the stored id must survive so it comes back.
    #[test]
    fn a_gone_monitor_falls_back_to_the_default_and_says_which_one_plays() {
        let devices = vec![device("speakers", "Speakers"), device("hdmi", "HDMI")];
        let mut cfg = storage::Settings::default();
        set_slot_endpoint(
            &mut cfg,
            Slot::Monitor,
            Some("gone".into()),
            Some("Headphones".into()),
        );

        let route = route_slot(&devices, Some("speakers"), Slot::Monitor, &cfg, None);
        assert_eq!(
            route.device.as_ref().map(|d| d.id.as_str()),
            Some("speakers"),
            "the Windows default is the substitute"
        );
        assert_eq!(
            route.substituted.as_deref(),
            Some("\"Headphones\" not found - using \"Speakers\"")
        );
        assert_eq!(
            cfg.monitor_device.as_deref(),
            Some("gone"),
            "the configured id is kept for a re-plug"
        );
    }

    /// Nothing configured is the first-run state: use the default quietly. An
    /// empty device list is "not connected", not a substitution either.
    #[test]
    fn an_unconfigured_slot_takes_the_default_without_a_warning() {
        let devices = vec![device("speakers", "Speakers")];
        let cfg = storage::Settings::default();
        let route = route_slot(&devices, Some("speakers"), Slot::Monitor, &cfg, None);
        assert_eq!(route.device.map(|d| d.id), Some("speakers".to_string()));
        assert!(route.substituted.is_none());

        let empty: Vec<DeviceInfo> = Vec::new();
        let route = route_slot(&empty, None, Slot::Monitor, &cfg, None);
        assert!(route.device.is_none());
        assert!(route.substituted.is_none());
    }

    /// Startup only seeds Cable when a virtual device exists, so a later re-route
    /// must not quietly start playing on an arbitrary second output.
    #[test]
    fn an_unconfigured_cable_slot_stays_silent_when_no_virtual_device_exists() {
        let devices = vec![device("speakers", "Speakers"), device("headset", "Headset")];
        let cfg = storage::Settings::default();
        let route = route_slot(
            &devices,
            Some("speakers"),
            Slot::Cable,
            &cfg,
            Some("speakers"),
        );
        assert!(route.device.is_none());
        assert!(route.substituted.is_none());
    }

    /// A configured cable that vanished is still a substitution, reported in the
    /// log — that is the case the guard above must not swallow.
    #[test]
    fn a_gone_cable_device_is_still_substituted_and_reported() {
        let devices = vec![
            device("speakers", "Speakers"),
            device("cable-in", "CABLE Input (VB-Audio)"),
        ];
        let mut cfg = storage::Settings::default();
        set_slot_endpoint(
            &mut cfg,
            Slot::Cable,
            Some("gone".into()),
            Some("Old Cable".into()),
        );
        let route = route_slot(
            &devices,
            Some("speakers"),
            Slot::Cable,
            &cfg,
            Some("speakers"),
        );
        assert_eq!(route.device.map(|d| d.id), Some("cable-in".to_string()));
        assert_eq!(
            route.substituted.as_deref(),
            Some("\"Old Cable\" not found - using \"CABLE Input (VB-Audio)\"")
        );
    }

    /// The Monitor fallback avoids the endpoint Cable is configured for.
    #[test]
    fn a_monitor_substitute_should_not_take_the_configured_cable_endpoint() {
        let devices = vec![device("speakers", "Speakers"), device("headset", "Headset")];
        let mut cfg = storage::Settings::default();
        set_slot_endpoint(
            &mut cfg,
            Slot::Monitor,
            Some("gone".into()),
            Some("Old Monitor".into()),
        );
        set_slot_endpoint(
            &mut cfg,
            Slot::Cable,
            Some("headset".into()),
            Some("Headset".into()),
        );
        // `apply_routes` passes Cable's configured id as the exclusion.
        let route = route_slot(
            &devices,
            Some("headset"),
            Slot::Monitor,
            &cfg,
            Some("headset"),
        );
        assert_eq!(route.device.map(|d| d.id), Some("speakers".to_string()));
    }

    /// Export may not write the live config or any of its recovery sidecars.
    #[test]
    fn an_export_should_refuse_the_config_folder_s_sidecars() {
        let base = std::path::PathBuf::from("C:/sounddeck-test-base");
        for name in [
            "settings.json",
            "libraries.json",
            "settings.json.tmp",
            "libraries.json.bak",
            "libraries.json.corrupt",
            "settings.json.corrupt.17",
            "libraries.json.staged",
            "settings.json.bak.2",
        ] {
            assert!(
                is_own_config_file(&base.join("config").join(name), &base),
                "{name} must be protected"
            );
        }
        for name in ["my-board.json", "notes.tmp", "settings.json.old"] {
            assert!(
                !is_own_config_file(&base.join("config").join(name), &base),
                "{name} must remain exportable"
            );
        }
    }

    /// "None (silent)" is a stored choice, not an empty endpoint: both routing
    /// and startup resolution must leave the slot with no device, otherwise the
    /// output the user switched off keeps playing (FR-5.5.9).
    #[test]
    fn a_silent_slot_is_never_given_a_substitute_device() {
        let devices = vec![
            device("speakers", "Speakers"),
            device("cable-in", "CABLE Input (VB-Audio)"),
        ];
        let mut cfg = storage::Settings::default();
        set_slot_endpoint(
            &mut cfg,
            Slot::Monitor,
            None,
            Some(SILENT_DEVICE_LABEL.into()),
        );
        assert!(slot_is_silent(&cfg, Slot::Monitor));
        assert!(
            !slot_is_silent(&cfg, Slot::Cable),
            "an unconfigured slot is not a silent one"
        );

        let route = route_slot(&devices, Some("speakers"), Slot::Monitor, &cfg, None);
        assert!(
            route.device.is_none(),
            "\"None (silent)\" must not be substituted: that is how the old device kept playing"
        );
        assert!(
            route.substituted.is_none(),
            "a choice is not a substitution"
        );

        // Startup resolution must keep the choice instead of guessing again.
        let selection = resolve_outputs(&devices, Some("speakers"), &mut cfg);
        assert!(selection.monitor.is_none());
        assert_eq!(
            cfg.monitor_name.as_deref(),
            Some(SILENT_DEVICE_LABEL),
            "the stored silence survives a restart"
        );
        assert!(cfg.monitor_device.is_none());
        // The other slot is still resolved normally.
        assert_eq!(
            selection.cable.as_ref().map(|d| d.id.as_str()),
            Some("cable-in")
        );
        assert_eq!(cfg.cable_device.as_deref(), Some("cable-in"));
    }

    /// A configured endpoint that is not attached right now stays stored: only a
    /// slot with no endpoint at all is seeded (FR-5.5.7).
    #[test]
    fn a_configured_endpoint_should_survive_being_unplugged() {
        let devices = vec![
            device("speakers", "Speakers"),
            device("cable-in", "CABLE Input (VB-Audio)"),
        ];
        let mut cfg = storage::Settings {
            monitor_device: Some("gone-monitor".into()),
            monitor_name: Some("Headphones".into()),
            ..storage::Settings::default()
        };
        set_slot_endpoint(
            &mut cfg,
            Slot::Cable,
            Some("gone-cable".into()),
            Some("VB-Audio Cable".into()),
        );

        let selection = resolve_outputs(&devices, Some("speakers"), &mut cfg);
        assert_eq!(
            selection.monitor.as_ref().map(|d| d.id.as_str()),
            Some("speakers"),
            "the slot still plays on a substitute"
        );
        assert_eq!(
            selection.cable.as_ref().map(|d| d.id.as_str()),
            Some("cable-in"),
            "the stored cable is substituted too"
        );
        assert_eq!(
            cfg.monitor_device.as_deref(),
            Some("gone-monitor"),
            "an unplugged monitor keeps its endpoint"
        );
        assert_eq!(cfg.monitor_name.as_deref(), Some("Headphones"));
        assert_eq!(cfg.cable_device.as_deref(), Some("gone-cable"));
        assert_eq!(cfg.cable_name.as_deref(), Some("VB-Audio Cable"));
        assert!(
            selection.note.is_none(),
            "a substitution is not an auto-selection"
        );
    }

    /// A first run (nothing stored) keeps what the guess found, so the next
    /// launch resolves the same device without guessing again.
    #[test]
    fn a_slot_without_an_endpoint_should_be_seeded() {
        let devices = vec![
            device("speakers", "Speakers"),
            device("cable-in", "CABLE Input (VB-Audio)"),
        ];
        let mut cfg = storage::Settings::default();

        let selection = resolve_outputs(&devices, Some("speakers"), &mut cfg);
        assert_eq!(cfg.monitor_device.as_deref(), Some("speakers"));
        assert_eq!(cfg.monitor_name.as_deref(), Some("Speakers"));
        assert_eq!(cfg.cable_device.as_deref(), Some("cable-in"));
        assert!(
            selection.note.is_some(),
            "an auto-selected cable is announced"
        );
    }

    /// The cable's substitute is a virtual device when one is attached, and never
    /// the endpoint the monitor already plays on.
    #[test]
    fn a_gone_cable_prefers_a_virtual_device_over_the_default() {
        let devices = vec![
            device("speakers", "Speakers"),
            device("cable-in", "CABLE Input (VB-Audio)"),
            device("hdmi", "HDMI"),
        ];
        let mut cfg = storage::Settings {
            monitor_device: Some("speakers".into()),
            ..storage::Settings::default()
        };
        set_slot_endpoint(
            &mut cfg,
            Slot::Cable,
            Some("gone".into()),
            Some("VB-Audio".into()),
        );

        let route = route_slot(
            &devices,
            Some("speakers"),
            Slot::Cable,
            &cfg,
            Some("speakers"),
        );
        assert_eq!(
            route.device.as_ref().map(|d| d.id.as_str()),
            Some("cable-in")
        );
        let note = route.substituted.expect("a substitution is reported");
        assert!(note.contains("CABLE Input"), "{note}");

        // Without a virtual device the cable takes the default, but still not the
        // one the monitor is using.
        let only_plain = vec![device("speakers", "Speakers"), device("hdmi", "HDMI")];
        let route = route_slot(
            &only_plain,
            Some("speakers"),
            Slot::Cable,
            &cfg,
            Some("speakers"),
        );
        assert_eq!(route.device.as_ref().map(|d| d.id.as_str()), Some("hdmi"));
        assert!(looks_virtual("CABLE Input") && looks_virtual("Virtual Audio"));
        assert!(!looks_virtual("Speakers"));
    }

    /// The id wins over a stale name, and a device that came back under a new id
    /// is still found by its name.
    #[test]
    fn a_device_is_found_by_id_first_and_by_name_second() {
        let devices = vec![
            device("speakers", "Speakers (Realtek)"),
            device("new-cable", "CABLE Input"),
        ];
        assert_eq!(
            resolve_device(&devices, Some("speakers"), Some("Old speakers")).map(|d| d.name),
            Some("Speakers (Realtek)".to_string())
        );
        assert_eq!(
            resolve_device(&devices, Some("old-id"), Some("CABLE Input")).map(|d| d.id),
            Some("new-cable".to_string())
        );
        assert!(resolve_device(&devices, Some("old-id"), Some("Old cable")).is_none());
    }

    /// The trimmed dB reads with a sign, so a boost and a cut never look alike.
    #[test]
    fn a_gain_reads_with_an_explicit_sign() {
        assert_eq!(format_gain_db(0.0), "0.0 dB");
        assert_eq!(format_gain_db(3.0), "+3.0 dB");
        assert_eq!(format_gain_db(-3.0), "-3.0 dB");
        assert_eq!(format_gain_db(0.01), "0.0 dB");
    }

    /// The dialog's math: a slider position lands on a 0.5 dB step inside the
    /// engine's range, and every step survives a round trip (a drifting snap
    /// would walk the handle away from the cursor).
    #[test]
    fn the_gain_dialog_snaps_to_half_db_steps() {
        assert_eq!(snap_gain_db(0.24), 0.0);
        assert_eq!(snap_gain_db(0.3), GAIN_DIALOG_STEP_DB);
        assert_eq!(snap_gain_db(-0.3), -GAIN_DIALOG_STEP_DB);
        assert_eq!(snap_gain_db(3.24), 3.0);
        assert_eq!(snap_gain_db(3.26), 3.5);
        assert_eq!(snap_gain_db(99.0), SOUND_GAIN_MAX_DB);
        assert_eq!(snap_gain_db(-99.0), SOUND_GAIN_MIN_DB);
        assert_eq!(snap_gain_db(f32::NAN), 0.0);
        assert_eq!(snap_gain_db(f32::INFINITY), 0.0);

        let mut db = SOUND_GAIN_MIN_DB;
        while db <= SOUND_GAIN_MAX_DB {
            assert_eq!(snap_gain_db(db), db, "a step must not drift: {db}");
            db += GAIN_DIALOG_STEP_DB;
        }
    }

    /// The numeric field: a number is taken (clamped and snapped), anything else
    /// is refused, so garbage never commits and never panics.
    #[test]
    fn the_gain_field_parses_numbers_and_refuses_garbage() {
        assert_eq!(parse_gain_db("3"), Some(3.0));
        assert_eq!(parse_gain_db("+3.0 dB"), Some(3.0));
        assert_eq!(parse_gain_db("  -2.5db "), Some(-2.5));
        assert_eq!(parse_gain_db("-2.6"), Some(-2.5), "snapped, not truncated");
        assert_eq!(parse_gain_db("40"), Some(SOUND_GAIN_MAX_DB));
        assert_eq!(parse_gain_db("-40"), Some(SOUND_GAIN_MIN_DB));

        for garbage in ["", " ", "abc", "-", "+", "3 dB dB", "1e999", "NaN"] {
            assert_eq!(parse_gain_db(garbage), None, "{garbage:?}");
        }

        // Whatever the field shows is a value it accepts back.
        for db in [SOUND_GAIN_MIN_DB, -0.5, 0.0, 0.5, SOUND_GAIN_MAX_DB] {
            assert_eq!(parse_gain_db(&format_gain_db(db)), Some(db));
        }
    }

    /// The dialog edits a copy: the slider and the field only move the pending
    /// value, which is why Cancel can leave the sound untouched.
    #[test]
    fn the_gain_dialog_keeps_its_value_pending() {
        let mut gain = GainState::new(7, -3.0);
        assert_eq!(gain.text, "-3.0 dB", "the field opens on the current trim");

        gain.set_db(1.7);
        assert_eq!(gain.db, 1.5, "the slider snaps to a step");
        assert_eq!(gain.text, "+1.5 dB", "the field follows the slider");

        gain.text = "abc".to_string();
        gain.edit_text();
        assert_eq!(gain.db, 1.5, "garbage leaves the pending value alone");

        gain.text = "40".to_string();
        gain.edit_text();
        assert_eq!(gain.db, SOUND_GAIN_MAX_DB, "a number is clamped");

        // A trim stored off the step grid is normalised on open, so the dialog
        // never commits a value it did not show.
        let stored = GainState::new(9, -7.3);
        assert_eq!(stored.db, -7.5);
        assert_eq!(stored.text, "-7.5 dB");
    }

    #[test]
    fn selection_plain_pick_keeps_one_and_moves_the_anchor() {
        let mut selection = Selection::default();
        selection.set_single(4);
        selection.set_single(9);
        assert_eq!(selection.ids, vec![9]);
        assert!(selection.contains(9));
        assert!(!selection.contains(4));
        assert_eq!(selection.anchor, Some(9));
    }

    #[test]
    fn selection_ctrl_click_toggles_without_touching_the_others() {
        let mut selection = Selection::default();
        selection.set_single(1);
        selection.toggle(2);
        selection.toggle(3);
        assert_eq!(selection.ids, vec![1, 2, 3]);
        selection.toggle(2);
        assert_eq!(selection.ids, vec![1, 3]);
        assert_eq!(selection.anchor, Some(2));
    }

    #[test]
    fn selection_shift_click_takes_the_visible_range_in_either_direction() {
        let order = [10, 20, 30, 40, 50];
        let mut selection = Selection::default();
        selection.set_single(20);
        // Forward range.
        selection.select_range(&order, 40);
        assert_eq!(selection.ids, vec![20, 30, 40]);
        assert_eq!(selection.anchor, Some(20));
        // Backward range from the same anchor.
        selection.select_range(&order, 10);
        assert_eq!(selection.ids, vec![10, 20]);
        assert_eq!(selection.anchor, Some(20));
    }

    #[test]
    fn selection_shift_click_without_an_anchor_behaves_like_a_plain_pick() {
        let order = [1, 2, 3];
        let mut selection = Selection::default();
        selection.select_range(&order, 3);
        assert_eq!(selection.ids, vec![3]);
    }

    #[test]
    fn selection_drops_ids_that_left_the_view() {
        let mut selection = Selection::default();
        selection.set_single(1);
        selection.toggle(2);
        selection.toggle(3);
        selection.retain_visible(&[1, 3, 4]);
        assert_eq!(selection.ids, vec![1, 3]);
        assert_eq!(
            selection.anchor,
            Some(3),
            "a gone anchor moves to the last id"
        );

        selection.retain_visible(&[9]);
        assert!(selection.is_empty());
        assert_eq!(selection.anchor, None);
    }

    /// An empty library is deleted without the dialog — the same `count == 0` case
    /// that leaves the removal note empty — and the line ends at its name.
    #[test]
    fn an_empty_library_delete_logs_its_name_only() {
        assert!(library_removal_note(0).is_none(), "nothing to count");
        assert_eq!(
            library_removal_note(1).as_deref(),
            Some("removed 1 bin from the board")
        );
        assert_eq!(
            library_removal_note(4).as_deref(),
            Some("removed 4 bins from the board")
        );

        assert_eq!(library_deleted_line("Temp", None), "Deleted \"Temp\"");
        assert_eq!(
            library_deleted_line("Temp", library_removal_note(2).as_deref()),
            "Deleted \"Temp\" - removed 2 bins from the board"
        );
        assert_eq!(
            library_deleted_line("Temp", Some("moved 3 bins to \"Main\"")),
            "Deleted \"Temp\" - moved 3 bins to \"Main\""
        );
    }

    #[test]
    fn a_multi_file_card_names_the_last_pick_then_the_count() {
        let mut bin = bound_bin();
        let mut second = bound_member();
        second.id = 8;
        second.name = "Second".into();
        bin.members.push(second);
        let now = Instant::now();

        assert_eq!(bin_summary(&bin, None, 0, false, now), "2 sounds");
        assert_eq!(
            bin_summary(&bin, Some(8), 0, true, now),
            "now: Second",
            "a sounding pick is named"
        );
        bin.played_at = Some(now);
        assert_eq!(
            bin_summary(&bin, Some(8), 0, false, now + Duration::from_secs(3)),
            "2 sounds",
            "the detail line reverts after ~2 s"
        );
        assert_eq!(
            bin_summary(&bin, Some(8), 1, false, now + Duration::from_secs(3)),
            "2 sounds - 1 missing"
        );
    }

    #[test]
    fn search_matches_a_bin_by_name_and_member_stem() {
        let mut bin = bound_bin();
        bin.name = "Laughs".into();
        bin.members[0].name = "laugh-01".into();
        let mut second = bound_member();
        second.id = 8;
        second.name = "giggle".into();
        bin.members.push(second);
        bin.refresh_labels();

        assert!(bin.search_key.contains("laughs"));
        assert!(bin.search_key.contains("laugh-01"));
        assert!(bin.search_key.contains("giggle"));
    }

    #[test]
    fn merging_keeps_the_target_name_and_takes_a_missing_hotkey() {
        let mut target = bin_with_id(1);
        target.name = "Target".into();
        target.hotkey = None;
        let mut source = bin_with_id(2);
        source.name = "Source".into();
        source.hotkey = Some(Hotkey::parse("Ctrl+2").expect("hotkey parses"));
        let mut bins = vec![target, source, bin_with_id(3)];

        let outcome = merge_into(&mut bins, 1, &[2]).expect("merge");

        assert_eq!(bins.len(), 2, "the source leaves the board");
        let target = &bins[0];
        assert_eq!(target.name, "Target", "the target keeps its name");
        assert_eq!(
            target.hotkey.map(|hotkey| hotkey.label()).as_deref(),
            Some("Ctrl+2"),
            "a target with no hotkey takes the source's"
        );
        assert_eq!(
            target
                .members
                .iter()
                .map(|member| member.id)
                .collect::<Vec<_>>(),
            vec![1, 2],
            "members append in source order"
        );
        assert_eq!(
            outcome
                .borrowed_hotkey
                .map(|hotkey| hotkey.label())
                .as_deref(),
            Some("Ctrl+2")
        );
        assert_eq!(outcome.sources[0].index, 1);
        assert_eq!(outcome.sources[0].contributed, vec![2]);
    }

    #[test]
    fn merging_never_overwrites_the_target_hotkey() {
        let mut target = bin_with_id(1);
        target.hotkey = Some(Hotkey::parse("Ctrl+1").expect("hotkey parses"));
        let mut source = bin_with_id(2);
        source.hotkey = Some(Hotkey::parse("Ctrl+2").expect("hotkey parses"));
        let mut bins = vec![target, source];

        let outcome = merge_into(&mut bins, 1, &[2]).expect("merge");
        assert_eq!(
            bins[0].hotkey.map(|hotkey| hotkey.label()).as_deref(),
            Some("Ctrl+1")
        );
        assert_eq!(outcome.borrowed_hotkey, None);
    }

    #[test]
    fn merging_a_block_appends_every_member_in_tab_order() {
        let mut target = bin_with_id(10);
        target.name = "Target".into();
        let mut bins = vec![target, bin_with_id(1), bin_with_id(2), bin_with_id(3)];
        let outcome = merge_into(&mut bins, 10, &[3, 1, 2]).expect("block merge");
        assert_eq!(bins.len(), 1);
        assert_eq!(
            bins[0]
                .members
                .iter()
                .map(|member| member.id)
                .collect::<Vec<_>>(),
            vec![10, 1, 2, 3],
            "tab order, not click order"
        );
        assert_eq!(outcome.sources.len(), 3);
    }

    #[test]
    fn grouping_takes_the_first_name_position_and_hotkey() {
        let mut first = bin_with_id(5);
        first.name = "First".into();
        first.hotkey = Some(Hotkey::parse("Ctrl+1").expect("hotkey parses"));
        let mut second = bin_with_id(2);
        second.name = "Second".into();
        let mut bins = vec![bin_with_id(9), first, second];

        let outcome = group_into(&mut bins, &[2, 5], 20).expect("group");

        assert_eq!(outcome.count, 2);
        assert_eq!(bins.len(), 2);
        let grouped = bins.iter().find(|bin| bin.id == 20).expect("new bin");
        assert_eq!(grouped.name, "First");
        assert_eq!(
            grouped.hotkey.map(|hotkey| hotkey.label()).as_deref(),
            Some("Ctrl+1")
        );
        assert_eq!(
            grouped
                .members
                .iter()
                .map(|member| member.id)
                .collect::<Vec<_>>(),
            vec![5, 2],
            "members in tab order"
        );
        assert_eq!(
            bins.iter().position(|bin| bin.id == 20),
            Some(1),
            "the first selected position"
        );
        assert_eq!(outcome.sources.len(), 2);
    }

    #[test]
    fn grouping_fewer_than_two_bins_is_refused() {
        let mut bins = vec![bin_with_id(1), bin_with_id(2)];
        assert!(group_into(&mut bins, &[1], 9).is_none());
        assert_eq!(bins.len(), 2);
    }

    #[test]
    fn a_shared_folder_names_a_new_bin() {
        let member = |id, dir: &str, file: &str| Sound {
            id,
            name: file.into(),
            path: PathBuf::from(dir).join(file),
            volume: 1.0,
            gain_db: 0.0,
            ram: false,
            path_label: String::new(),
        };
        assert_eq!(
            common_parent_name(&[member(1, "laughs", "a.wav"), member(2, "laughs", "b.wav")])
                .as_deref(),
            Some("laughs")
        );
        assert_eq!(
            common_parent_name(&[member(1, "laughs", "a.wav"), member(2, "airs", "b.wav")]),
            None
        );
    }
}
