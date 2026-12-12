//! Every decision about RAM versus disk lives here.
//!
//! The registry, the loader and the UI all ask this module, so there is exactly
//! one definition of "eligible", "too long", "full" and "cannot read the
//! process size". No other file is allowed to guess.
//!
//! A decision and its explanation are the same value: [`admit`] returns
//! [`Refusal`] on failure, and [`Refusal::message`] is the only place the
//! user-visible wording lives. There is no second function that re-derives the
//! caps just to describe them.
//!
//! [`Refusal::evictable`] is the other half of the same decision: it says whether
//! freeing cached buffers could still admit the sound. The eviction pass reads it
//! so a file that can never fit (too big on its own, undecodable, over the
//! process ceiling) cannot dump the cache that the rest of a preload batch has
//! already filled.
//!
//! **Windows only.** Off Windows [`process_bytes`] returns `None`, which
//! [`admit`] treats as "do not grow" ([`Refusal::ProcessUnreadable`]): the cache
//! fails closed, so nothing is ever preloaded and every sound streams from disk.
//! SoundDeck is a Windows product (SPEC ENV-1); that is a documented limit of the
//! portability shims, not a silent failure.

use crate::audio::decode::{CHANNELS, SAMPLE_RATE};

/// Bytes per sample in the canonical format. Re-exported so the policy and the
/// decoder share one definition.
pub use crate::audio::decode::SAMPLE_BYTES;
pub const BYTES_PER_SECOND: usize = SAMPLE_RATE as usize * CHANNELS * SAMPLE_BYTES;

/// Bytes in a mebibyte: the unit every cap and every message is expressed in.
const MIB: usize = 1024 * 1024;

/// Default RAM budget: decoded audio that may stay resident, across all sounds.
pub const DEFAULT_BUDGET_MB: u32 = crate::model::RAM_BUDGET_DEFAULT_MB;
/// Smallest RAM budget the user may choose.
pub const MIN_BUDGET_MB: u32 = crate::model::RAM_BUDGET_MIN_MB;
/// Largest RAM budget the user may choose.
pub const MAX_BUDGET_MB: u32 = crate::model::RAM_BUDGET_MAX_MB;

/// Maximum number of resident sounds.
pub const RETAINED_SOUND_CAP: usize = 16;

/// Never decode more than this at once, whatever the budget.
///
/// `decode_file` builds the whole sound in memory before admission. A single
/// sound bigger than this is always streamed, so a large budget cannot turn one
/// trigger into a huge transient allocation.
pub const TRANSIENT_DECODE_CAP: usize = 128 * MIB;

/// How far past the per-sound bound a container estimate may be before the sound
/// is refused without decoding. Covers container-versus-decoded drift (edit
/// lists, encoder padding, a frame of rounding).
pub const DURATION_TOLERANCE: f32 = 1.05;

/// Commit allowance above the decoded cache for the app itself.
///
/// The app measures ~70 MiB of private commit before any cache, a little more
/// under heavy UI. 96 MiB keeps the valve from binding before the cache does.
pub const PROCESS_BASELINE_ALLOWANCE: usize = 96 * MIB;

/// Floor of the derived commit ceiling, measured as private commit charge.
///
/// The real ceiling is `max(this, budget + PROCESS_BASELINE_ALLOWANCE)`, and
/// admission compares against it *minus* [`PROCESS_HEADROOM`]. Windows does not
/// expose "private working set" cheaply, so the valve uses commit
/// (`PrivateUsage`), which runs ~12 MB above the working-set number the product
/// promise quotes.
pub const PROCESS_CEILING: usize = 125 * MIB;
pub const PROCESS_HEADROOM: usize = 4 * MIB;

/// Every cap the loader reads, derived once from the user's RAM budget.
///
/// Keeping them in one value means the admission rule, the eviction plan and
/// the UI readout can never disagree about the budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// Total decoded audio that may stay resident.
    pub total_bytes: usize,
    /// Maximum number of resident sounds.
    pub max_sounds: usize,
    /// Largest single sound that may be resident (also the transient decode bound).
    pub per_sound_bytes: usize,
    /// Private commit the process may reach.
    pub process_ceiling: usize,
    /// Commit kept free below the ceiling.
    pub process_headroom: usize,
}

impl Caps {
    /// Derive every cap from a RAM budget in megabytes.
    ///
    /// The budget is clamped to [`MIN_BUDGET_MB`]..=[`MAX_BUDGET_MB`]. A single
    /// sound may use the whole budget, but never more than
    /// [`TRANSIENT_DECODE_CAP`]. The process ceiling grows with the budget so the
    /// valve cannot silently bind before the cache does.
    pub fn from_budget_mb(mb: u32) -> Self {
        let mb = mb.clamp(MIN_BUDGET_MB, MAX_BUDGET_MB);
        let total_bytes = mb as usize * MIB;
        Caps {
            total_bytes,
            max_sounds: RETAINED_SOUND_CAP,
            per_sound_bytes: total_bytes.min(TRANSIENT_DECODE_CAP),
            process_ceiling: (total_bytes + PROCESS_BASELINE_ALLOWANCE).max(PROCESS_CEILING),
            process_headroom: PROCESS_HEADROOM,
        }
    }
}

impl Default for Caps {
    fn default() -> Self {
        Self::from_budget_mb(DEFAULT_BUDGET_MB)
    }
}

/// What the cache currently holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub bytes: usize,
    pub sounds: usize,
}

/// Canonical decoded size for a duration, used for pre-decode estimates.
pub fn bytes_for_seconds(seconds: f32) -> usize {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (seconds * BYTES_PER_SECOND as f32).ceil() as usize
}

/// Why a sound may not be kept resident — the decision *and* its explanation.
///
/// [`admit`] returns this as its error, [`route`] carries it in
/// [`Route::Stream`], and [`Refusal::message`] turns it into the one sentence the
/// activity log shows. Adding a cap means adding a variant, not a second
/// re-derivation of the checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The user switched preload off for this sound: a choice, not a refusal.
    PreloadOff,
    /// Longer than the RAM budget allows for a single sound.
    TooLong,
    /// Bigger than the per-sound cap even though the duration estimate passed.
    TooLarge,
    /// The decoder produced no audio.
    NoAudio,
    /// [`RETAINED_SOUND_CAP`] sounds are already resident.
    SoundCap,
    /// `caps.total_bytes` (the RAM budget) would be crossed.
    ByteCap,
    /// The process commit could not be queried, so growth fails closed.
    ProcessUnreadable,
    /// Admitting it would cross the derived process commit ceiling.
    ProcessCeiling,
}

impl Refusal {
    /// The one human-readable reason for the activity log.
    ///
    /// `name` is the sound's display name and the sentence is complete on its
    /// own, so no caller prefixes or re-formats it. The three size-class refusals
    /// read the same way on purpose: which of the caps refused a file is
    /// diagnostics, and what the user needs to know is that it plays from disk.
    pub fn message(self, name: &str) -> String {
        match self {
            Refusal::PreloadOff => format!("\"{name}\" streams from disk (preload is off)"),
            Refusal::TooLong => format!("\"{name}\" is too long; Streaming from disk"),
            Refusal::TooLarge | Refusal::ByteCap | Refusal::ProcessCeiling => too_big(name),
            Refusal::NoAudio => format!("\"{name}\" has no audio"),
            Refusal::SoundCap => format!(
                "\"{name}\" streams from disk: the {} sound preload limit is reached",
                RETAINED_SOUND_CAP
            ),
            Refusal::ProcessUnreadable => {
                format!("\"{name}\" streams from disk: the process memory usage could not be read")
            }
        }
    }

    /// Whether freeing cached buffers can turn this refusal into an admission.
    ///
    /// Only the two cache caps can be paid for out of the cache. The rest are
    /// properties of the sound (its size, its duration, a decoder that produced
    /// nothing) or of the process (a ceiling measured once per pass, which our
    /// own evictions cannot move) — evicting for them would empty the cache and
    /// still refuse, which is how one unfittable file used to take a whole
    /// preload batch down with it.
    pub fn evictable(self) -> bool {
        matches!(self, Refusal::SoundCap | Refusal::ByteCap)
    }
}

/// The one wording for every "too big to keep in RAM" refusal (FR-5.3.11): the
/// user is told the file plays from disk, not which cap produced the verdict.
fn too_big(name: &str) -> String {
    format!("\"{name}\" is too big; Streaming from disk")
}

/// What to do with a sound that is not already resident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Decode once, keep it, then play.
    Preload,
    /// Play straight from disk; memory stays flat. Carries the reason.
    Stream(Refusal),
}

/// Inputs to [`route`]. Deliberately plain data so the rules are unit-testable.
#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub retain: bool,
    pub duration: Option<f32>,
    pub caps: Caps,
}

/// The cheap pre-filter: refuse only what could never fit, then decode and weigh.
///
/// The container estimate is trusted only for a clear rejection. Anything close
/// to the bound, or with no duration at all, is decoded and decided on its exact
/// bytes by [`admit`] (via the loader's eviction pass). That removes the drift
/// between a container's claimed length and the audio it actually decodes to.
pub fn route(request: &Request) -> Route {
    if !request.retain {
        return Route::Stream(Refusal::PreloadOff);
    }
    if let Some(duration) = request.duration {
        if bytes_for_seconds(duration) as f32
            > request.caps.per_sound_bytes as f32 * DURATION_TOLERANCE
        {
            return Route::Stream(Refusal::TooLong);
        }
    }
    Route::Preload
}

/// Admits or refuses a sound of `bytes` against `usage` and `caps`.
///
/// `process_bytes` is the private commit when known, and it **MUST be measured
/// before the incoming buffer is allocated**: [`admit`] adds `bytes` to that
/// figure itself, so a value taken after the decode would count the same buffer
/// twice and refuse a sound that fits. `None` means the platform refused to tell
/// us, and admission fails closed.
pub fn admit(
    usage: Usage,
    bytes: usize,
    process_bytes: Option<usize>,
    caps: &Caps,
) -> Result<(), Refusal> {
    if bytes == 0 {
        return Err(Refusal::NoAudio);
    }
    if bytes > caps.per_sound_bytes {
        return Err(Refusal::TooLarge);
    }
    if usage.sounds >= caps.max_sounds {
        return Err(Refusal::SoundCap);
    }
    if usage.bytes.saturating_add(bytes) > caps.total_bytes {
        return Err(Refusal::ByteCap);
    }
    match process_bytes {
        Some(current) => {
            if current.saturating_add(bytes)
                <= caps.process_ceiling.saturating_sub(caps.process_headroom)
            {
                Ok(())
            } else {
                Err(Refusal::ProcessCeiling)
            }
        }
        None => Err(Refusal::ProcessUnreadable),
    }
}

/// Private commit charge of this process, in bytes.
///
/// `None` when the query fails; callers treat that as "do not grow".
#[cfg(windows)]
pub fn process_bytes() -> Option<usize> {
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    }
    .ok()?;
    Some(counters.PrivateUsage)
}

#[cfg(not(windows))]
pub fn process_bytes() -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Comfortably below every cap, so only the field under test decides.
    const ROOMY_PROCESS: Option<usize> = Some(60 * MIB);

    /// The default caps every table row uses unless it says otherwise.
    fn caps() -> Caps {
        Caps::default()
    }

    fn request(duration: Option<f32>) -> Request {
        Request {
            retain: true,
            duration,
            caps: caps(),
        }
    }

    /// One row of the admission table: inputs, the decision, and a fragment the
    /// explanation must contain (so the text stays wired to the cap it quotes).
    struct Case {
        name: &'static str,
        usage: Usage,
        bytes: usize,
        process: Option<usize>,
        expected: Refusal,
        message_contains: &'static str,
    }

    /// The sound name every message in these tests is built with.
    const SOUND: &str = "Kick";

    #[test]
    fn admission_and_its_explanation_agree_for_every_cap() {
        let caps = caps();
        let cases = [
            Case {
                name: "no audio at all",
                usage: Usage::default(),
                bytes: 0,
                process: ROOMY_PROCESS,
                expected: Refusal::NoAudio,
                message_contains: "has no audio",
            },
            Case {
                name: "per-sound bytes cap",
                usage: Usage::default(),
                bytes: caps.per_sound_bytes + 1,
                process: ROOMY_PROCESS,
                expected: Refusal::TooLarge,
                message_contains: "is too big; Streaming from disk",
            },
            Case {
                name: "sound count cap",
                usage: Usage {
                    bytes: 1_000_000,
                    sounds: RETAINED_SOUND_CAP,
                },
                bytes: 100_000,
                process: ROOMY_PROCESS,
                expected: Refusal::SoundCap,
                message_contains: "sound preload limit",
            },
            Case {
                name: "total byte budget",
                usage: Usage {
                    bytes: caps.total_bytes - 1000,
                    sounds: 1,
                },
                bytes: 100_000,
                process: ROOMY_PROCESS,
                expected: Refusal::ByteCap,
                message_contains: "is too big; Streaming from disk",
            },
            Case {
                name: "process ceiling",
                usage: Usage::default(),
                bytes: 1_000_000,
                process: Some(caps.process_ceiling - caps.process_headroom - 1000),
                expected: Refusal::ProcessCeiling,
                message_contains: "is too big; Streaming from disk",
            },
            Case {
                name: "unreadable process size fails closed",
                usage: Usage::default(),
                bytes: 1_000_000,
                process: None,
                expected: Refusal::ProcessUnreadable,
                message_contains: "could not be read",
            },
        ];

        for case in cases {
            let decision = admit(case.usage, case.bytes, case.process, &caps);
            assert_eq!(
                decision,
                Err(case.expected),
                "wrong decision for {}",
                case.name
            );
            let refusal = decision.err().unwrap_or(Refusal::NoAudio);
            let message = refusal.message(SOUND);
            assert!(
                message.contains(case.message_contains),
                "{}: message {message:?} should mention {:?}",
                case.name,
                case.message_contains
            );
        }
    }

    #[test]
    fn every_size_class_refusal_says_too_big_and_names_the_sound() {
        let expected = "\"Kick\" is too big; Streaming from disk";
        for refusal in [Refusal::TooLarge, Refusal::ByteCap, Refusal::ProcessCeiling] {
            assert_eq!(refusal.message(SOUND), expected, "{refusal:?}");
        }
        // The duration refusal keeps its own wording.
        assert_eq!(
            Refusal::TooLong.message(SOUND),
            "\"Kick\" is too long; Streaming from disk"
        );
        // Every message carries the name it was asked about.
        for refusal in [
            Refusal::PreloadOff,
            Refusal::TooLong,
            Refusal::TooLarge,
            Refusal::NoAudio,
            Refusal::SoundCap,
            Refusal::ByteCap,
            Refusal::ProcessUnreadable,
            Refusal::ProcessCeiling,
        ] {
            assert!(
                refusal.message("Snare").contains("\"Snare\""),
                "{refusal:?} must name the sound"
            );
        }
    }

    #[test]
    fn a_sound_within_every_cap_is_admitted() {
        assert_eq!(
            admit(Usage::default(), 1_000_000, ROOMY_PROCESS, &caps()),
            Ok(())
        );
        let full_but_legal = Usage {
            bytes: caps().total_bytes - 1_000_000,
            sounds: RETAINED_SOUND_CAP - 1,
        };
        assert_eq!(
            admit(full_but_legal, 1_000_000, ROOMY_PROCESS, &caps()),
            Ok(())
        );
    }

    #[test]
    fn every_refusal_explains_itself_differently() {
        let all = [
            Refusal::PreloadOff,
            Refusal::TooLong,
            Refusal::TooLarge,
            Refusal::NoAudio,
            Refusal::SoundCap,
            Refusal::ByteCap,
            Refusal::ProcessUnreadable,
            Refusal::ProcessCeiling,
        ];
        let mut messages: Vec<String> = all.iter().map(|r| r.message(SOUND)).collect();
        assert!(messages.iter().all(|m| !m.trim().is_empty()));
        // The three size-class refusals deliberately share one sentence.
        let size_class = Refusal::TooLarge.message(SOUND);
        messages.retain(|message| *message != size_class);
        assert_eq!(
            messages.len(),
            all.len() - 3,
            "only the size trio may collide"
        );
        messages.sort();
        messages.dedup();
        assert_eq!(messages.len(), all.len() - 3, "messages must not collide");
    }

    #[test]
    fn only_the_cache_caps_are_worth_evicting_for() {
        for refusal in [Refusal::SoundCap, Refusal::ByteCap] {
            assert!(refusal.evictable(), "{refusal:?} is paid for by the cache");
        }
        for refusal in [
            Refusal::PreloadOff,
            Refusal::TooLong,
            Refusal::TooLarge,
            Refusal::NoAudio,
            Refusal::ProcessUnreadable,
            Refusal::ProcessCeiling,
        ] {
            assert!(
                !refusal.evictable(),
                "{refusal:?} cannot be fixed by dropping cached buffers"
            );
        }
    }

    #[test]
    fn nonsense_durations_are_zero() {
        assert_eq!(bytes_for_seconds(f32::NAN), 0);
        assert_eq!(bytes_for_seconds(-5.0), 0);
        assert_eq!(bytes_for_seconds(0.0), 0);
    }

    #[test]
    fn a_short_hotkey_sound_preloads() {
        assert_eq!(route(&request(Some(2.0))), Route::Preload);
    }

    #[test]
    fn the_derived_per_sound_bound_is_inclusive() {
        let caps = caps();
        let max_secs = caps.per_sound_bytes as f32 / BYTES_PER_SECOND as f32;
        assert_eq!(route(&request(Some(max_secs * 0.9))), Route::Preload);
        assert_eq!(
            route(&request(Some(max_secs * 1.1))),
            Route::Stream(Refusal::TooLong)
        );
    }

    #[test]
    fn a_larger_budget_admits_a_longer_sound() {
        let duration = 100.0;
        assert_eq!(
            route(&request(Some(duration))),
            Route::Stream(Refusal::TooLong)
        );
        let mut req = request(Some(duration));
        req.caps = Caps::from_budget_mb(256);
        assert_eq!(route(&req), Route::Preload);
    }

    #[test]
    fn an_unknown_duration_is_decoded_not_refused() {
        // The container could not report a length. Decode it and weigh the
        // exact bytes instead of refusing it to disk for no good reason.
        assert_eq!(route(&request(None)), Route::Preload);
    }

    #[test]
    fn a_container_estimate_within_tolerance_is_decoded() {
        let caps = caps();
        let max_secs = caps.per_sound_bytes as f32 / BYTES_PER_SECOND as f32;
        let mut slightly_over = request(Some(max_secs * 1.02));
        slightly_over.caps = caps;
        assert_eq!(route(&slightly_over), Route::Preload);

        let far_over = request(Some(max_secs * 1.2));
        assert_eq!(route(&far_over), Route::Stream(Refusal::TooLong));
    }

    #[test]
    fn preload_off_streams() {
        let mut req = request(Some(2.0));
        req.retain = false;
        assert_eq!(route(&req), Route::Stream(Refusal::PreloadOff));
    }

    #[test]
    fn the_sound_count_cap_binds() {
        let usage = Usage {
            bytes: 1_000_000,
            sounds: RETAINED_SOUND_CAP,
        };
        assert_eq!(
            admit(usage, 100_000, ROOMY_PROCESS, &caps()),
            Err(Refusal::SoundCap)
        );
    }

    #[test]
    fn an_unreadable_process_size_fails_closed() {
        assert_eq!(
            admit(Usage::default(), 1_000_000, None, &caps()),
            Err(Refusal::ProcessUnreadable)
        );
    }

    #[test]
    fn the_process_ceiling_binds() {
        let caps = caps();
        let near = caps.process_ceiling - caps.process_headroom - 1000;
        assert_eq!(
            admit(Usage::default(), 1_000_000, Some(near), &caps),
            Err(Refusal::ProcessCeiling)
        );
    }

    /// Pinning test for the loader's contract: the process figure is measured
    /// *before* the decode, so it does not include the sound being weighed. A
    /// sound equal to the whole default budget must then be admitted on an empty
    /// cache — measuring after the decode counted the buffer twice and refused it
    /// even with nothing resident.
    #[test]
    fn a_budget_sized_sound_is_admitted_on_an_empty_cache() {
        let caps = caps();
        // The app's own private commit, as the loader sees it before decoding.
        let baseline = 70 * MIB;
        assert_eq!(
            admit(Usage::default(), caps.total_bytes, Some(baseline), &caps),
            Ok(())
        );
        // The same buffer already counted once is a process-ceiling refusal, so a
        // post-decode measurement is never a valid input.
        assert_eq!(
            admit(
                Usage::default(),
                caps.total_bytes,
                Some(baseline + caps.total_bytes),
                &caps
            ),
            Err(Refusal::ProcessCeiling)
        );
    }

    #[test]
    fn a_budget_derives_the_caps() {
        let caps = Caps::from_budget_mb(64);
        assert_eq!(caps.total_bytes, 64 * MIB);
        assert_eq!(caps.max_sounds, RETAINED_SOUND_CAP);
        assert_eq!(caps.per_sound_bytes, 64 * MIB);
        assert_eq!(caps.process_headroom, PROCESS_HEADROOM);
        assert!(
            caps.process_ceiling >= caps.total_bytes + caps.process_headroom,
            "the process ceiling must leave room for the whole budget"
        );
    }

    #[test]
    fn a_budget_outside_the_range_is_clamped() {
        assert_eq!(
            Caps::from_budget_mb(0).total_bytes,
            MIN_BUDGET_MB as usize * MIB
        );
        assert_eq!(
            Caps::from_budget_mb(99_999).total_bytes,
            MAX_BUDGET_MB as usize * MIB
        );
    }

    #[test]
    fn a_single_sound_is_bounded_by_the_transient_decode_cap() {
        let caps = Caps::from_budget_mb(MAX_BUDGET_MB);
        assert_eq!(caps.per_sound_bytes, TRANSIENT_DECODE_CAP);
    }
}
