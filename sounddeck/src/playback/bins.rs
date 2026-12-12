//! The bin pick registry: one shuffled bag per bin, shared by the UI and the
//! hotkey thread.
//!
//! A hotkey press runs on the hook thread and must not wait for a frame, so the
//! bag, the last pick and the member that is preloaded next live here rather
//! than in `App`. [`Bins`] calls [`Playback`] for the trigger and the preload;
//! its own lock is never held across a `Playback` call (lock order: `Bins` ->
//! drop -> `Playback` -> drop -> engine).
//!
//! # The pick rule
//!
//! Each bin holds a shuffled bag of its present members. A trigger pops the
//! front and plays it; when the bag empties it is reshuffled for the next cycle,
//! with the just-played member kept out of the first slot. A bin therefore plays
//! every file once per cycle, never the same file twice in a row across a cycle
//! boundary, and always plays its only file when it has one.
//!
//! # Preload lookahead
//!
//! Only the bag front is armed for RAM. A one-file bin stays resident (the next
//! pick is the file that just played), so a card that behaved like a single
//! sound keeps behaving like one. A decode that is still in flight is never
//! disarmed by the press that is waiting for it.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{unbounded, Receiver, Sender};

use super::Playback;

/// What one trigger resolved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayOutcome {
    Played(u64),
    /// The bin is unknown or every member is missing; nothing played.
    NoSound,
}

/// A trigger reported to the UI, for both the click and the hotkey path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinEvent {
    Played { bin: u64, member: u64 },
    Empty { bin: u64 },
}

/// One member as the registry sees it. `present` is refreshed by `App` from
/// `Playback::info`; `armable` is the member's own preload flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberState {
    pub id: u64,
    pub present: bool,
    pub armable: bool,
}

/// Read-only snapshot for the card and the editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BinRuntime {
    pub last_played: Option<u64>,
    pub armed: Option<u64>,
}

struct BinState {
    members: Vec<MemberState>,
    /// Hotkey and active library: the bin may keep a member resident at all.
    arm_allowed: bool,
    bag: VecDeque<u64>,
    last_played: Option<u64>,
    armed: Option<u64>,
}

impl BinState {
    fn empty() -> Self {
        Self {
            members: Vec::new(),
            arm_allowed: false,
            bag: VecDeque::new(),
            last_played: None,
            armed: None,
        }
    }

    fn present(&self) -> impl Iterator<Item = u64> + '_ {
        self.members
            .iter()
            .filter(|member| member.present)
            .map(|member| member.id)
    }

    fn can_arm(&self, id: u64) -> bool {
        self.members
            .iter()
            .any(|member| member.id == id && member.armable)
    }
}

/// Preload changes to apply once the registry lock is released.
#[derive(Default)]
struct ArmPlan {
    disarm: Vec<u64>,
    arm: Option<u64>,
}

struct Registry {
    bins: HashMap<u64, BinState>,
    rng: u64,
}

pub struct Bins {
    state: Mutex<Registry>,
    playback: Arc<Playback>,
    events_tx: Sender<BinEvent>,
    events_rx: Receiver<BinEvent>,
}

impl Bins {
    pub fn new(playback: Arc<Playback>) -> Self {
        Self::with_seed(playback, seed())
    }

    fn with_seed(playback: Arc<Playback>, seed: u64) -> Self {
        let (events_tx, events_rx) = unbounded();
        Self {
            state: Mutex::new(Registry {
                bins: HashMap::new(),
                rng: seed | 1,
            }),
            playback,
            events_tx,
            events_rx,
        }
    }

    /// Push a bin's membership, eligibility and preload flags. Called by `App`
    /// after any change that can affect them (membership, hotkey, tab, import,
    /// preload).
    pub fn set_bin(&self, bin_id: u64, members: Vec<MemberState>, arm_allowed: bool) {
        let plan = {
            let Ok(mut registry) = self.state.lock() else {
                return;
            };
            registry.set_bin(bin_id, members, arm_allowed)
        };
        self.apply(plan);
    }

    /// Drop every bin (an import swaps the whole board). The bags, the last
    /// picks and the arms belong to the old board and must not follow the new
    /// one.
    pub fn clear(&self) {
        let mut disarm = Vec::new();
        if let Ok(mut registry) = self.state.lock() {
            for (_, bin) in registry.bins.drain() {
                disarm.extend(bin.armed);
            }
        }
        for id in disarm {
            self.playback.set_retain(id, false);
        }
    }

    /// Drop bins that left the board (delete, import).
    pub fn retain_bins(&self, keep: &[u64]) {
        let mut disarm = Vec::new();
        if let Ok(mut registry) = self.state.lock() {
            let gone: Vec<u64> = registry
                .bins
                .keys()
                .copied()
                .filter(|id| !keep.contains(id))
                .collect();
            for id in gone {
                if let Some(bin) = registry.bins.remove(&id) {
                    disarm.extend(bin.armed);
                }
            }
        }
        for id in disarm {
            self.playback.set_retain(id, false);
        }
    }

    /// Mark one member as missing: the bag skips it from now on and the bin
    /// re-arms the new front.
    pub fn mark_missing(&self, bin_id: u64, member_id: u64) {
        let plan = {
            let Ok(mut registry) = self.state.lock() else {
                return;
            };
            if let Some(bin) = registry.bins.get_mut(&bin_id) {
                if let Some(member) = bin.members.iter_mut().find(|member| member.id == member_id) {
                    member.present = false;
                }
                bin.bag.retain(|id| *id != member_id);
            }
            registry.sync_arm(bin_id)
        };
        self.apply(plan);
    }

    /// Pick a member, play it and arm the next one. Safe to call from the hook
    /// thread: every `Playback` call is made after the registry lock is dropped.
    pub fn play(&self, bin_id: u64) -> PlayOutcome {
        let picked = {
            let Ok(mut registry) = self.state.lock() else {
                return PlayOutcome::NoSound;
            };
            registry.pick(bin_id)
        };

        let Some((member, plan)) = picked else {
            let _ = self.events_tx.send(BinEvent::Empty { bin: bin_id });
            return PlayOutcome::NoSound;
        };

        self.playback.play(member);
        // Drop the played buffer unless it is the one being armed again (a
        // one-file bin). A decode still in flight is not disarmed: that would
        // cancel the pending play this trigger just deferred. Instead it is
        // marked play-only, so the loader plays the fresh buffer once and drops
        // it rather than admitting a resident `Arc` that no arm will ever own.
        // The check and the mark happen under one lock, so a decode cannot slip
        // between them and land resident with no owner.
        if plan.arm != Some(member) && !self.playback.release_after_load(member) {
            self.playback.set_retain(member, false);
        }
        self.apply(plan);
        let _ = self.events_tx.send(BinEvent::Played {
            bin: bin_id,
            member,
        });
        PlayOutcome::Played(member)
    }

    /// Re-evaluate every bin: arm the front of an eligible bin, disarm the rest.
    pub fn arm_all(&self) {
        let plans = {
            let Ok(mut registry) = self.state.lock() else {
                return;
            };
            registry.arm_all()
        };
        for plan in plans {
            self.apply(plan);
        }
    }

    /// The stored state of one bin. Used by the registry tests; the board reads
    /// the whole frame's worth through [`Bins::snapshot`].
    #[cfg(test)]
    pub fn runtime(&self, bin_id: u64) -> Option<BinRuntime> {
        let registry = self.state.lock().ok()?;
        registry.bins.get(&bin_id).map(runtime_of)
    }

    /// One lock for a frame's worth of cards.
    pub fn snapshot(&self) -> HashMap<u64, BinRuntime> {
        let Ok(registry) = self.state.lock() else {
            return HashMap::new();
        };
        registry
            .bins
            .iter()
            .map(|(id, bin)| (*id, runtime_of(bin)))
            .collect()
    }

    /// A trigger from either thread, for the UI to flash the card and log an
    /// empty bin.
    pub fn try_recv(&self) -> Option<BinEvent> {
        self.events_rx.try_recv().ok()
    }

    fn apply(&self, plan: ArmPlan) {
        for id in plan.disarm {
            if Some(id) != plan.arm {
                self.playback.set_retain(id, false);
            }
        }
        if let Some(id) = plan.arm {
            // Passive re-assert: a refusal stays a refusal instead of being
            // re-decoded and re-logged on every re-arm.
            self.playback.sync_retain(id, true);
            self.playback.ensure_loaded(id);
        }
    }
}

fn runtime_of(bin: &BinState) -> BinRuntime {
    BinRuntime {
        last_played: bin.last_played,
        armed: bin.armed,
    }
}

impl Registry {
    fn set_bin(&mut self, bin_id: u64, members: Vec<MemberState>, arm_allowed: bool) -> ArmPlan {
        let changed;
        {
            let entry = self.bins.entry(bin_id).or_insert_with(BinState::empty);
            changed = entry.members != members;
            entry.members = members;
            entry.arm_allowed = arm_allowed;
            if changed {
                // Editing membership clears the cycle; a last play that is still
                // on the board keeps its protection across the boundary.
                if let Some(last) = entry.last_played {
                    if !entry.members.iter().any(|m| m.present && m.id == last) {
                        entry.last_played = None;
                    }
                }
                entry.bag.clear();
            }
        }
        self.sync_arm(bin_id)
    }

    /// Prune the bag, refill it when empty, and make the front the armed member.
    /// Only a real change produces a plan, so a repeated refresh costs nothing.
    fn sync_arm(&mut self, bin_id: u64) -> ArmPlan {
        let mut rng = self.rng;
        let mut plan = ArmPlan::default();
        if let Some(bin) = self.bins.get_mut(&bin_id) {
            let present: Vec<u64> = bin.present().collect();
            bin.bag.retain(|id| present.contains(id));
            if bin.bag.is_empty() && !present.is_empty() {
                refill(bin, &mut rng);
            }
            let front = bin.bag.front().copied();
            let desired = if bin.arm_allowed {
                front.filter(|id| bin.can_arm(*id))
            } else {
                None
            };
            let previous = bin.armed;
            if previous != desired {
                bin.armed = desired;
                if let Some(old) = previous {
                    if Some(old) != desired {
                        plan.disarm.push(old);
                    }
                }
                plan.arm = desired;
            }
        }
        self.rng = rng;
        plan
    }

    fn arm_all(&mut self) -> Vec<ArmPlan> {
        let ids: Vec<u64> = self.bins.keys().copied().collect();
        ids.into_iter().map(|id| self.sync_arm(id)).collect()
    }

    /// Pop the next pick and roll the following one, so the arm is always the
    /// real next member and the cycle boundary avoids an immediate repeat.
    fn pick(&mut self, bin_id: u64) -> Option<(u64, ArmPlan)> {
        let mut rng = self.rng;
        let mut plan = ArmPlan::default();
        let mut picked = None;
        if let Some(bin) = self.bins.get_mut(&bin_id) {
            let present: Vec<u64> = bin.present().collect();
            bin.bag.retain(|id| present.contains(id));
            if bin.bag.is_empty() && !present.is_empty() {
                refill(bin, &mut rng);
            }
            if let Some(member) = bin.bag.pop_front() {
                bin.last_played = Some(member);
                if bin.bag.is_empty() && !present.is_empty() {
                    refill(bin, &mut rng);
                }
                let front = bin.bag.front().copied();
                let desired = if bin.arm_allowed {
                    front.filter(|id| bin.can_arm(*id))
                } else {
                    None
                };
                let previous = bin.armed;
                bin.armed = desired;
                if let Some(old) = previous {
                    if old != member && Some(old) != desired {
                        plan.disarm.push(old);
                    }
                }
                // Report the arm even when it did not change: the caller needs
                // to know that the played member is also the next pick.
                plan.arm = desired;
                picked = Some(member);
            }
        }
        self.rng = rng;
        picked.map(|member| (member, plan))
    }
}

/// Fisher-Yates over the present members, keeping the last play out of the first
/// slot so two cycles cannot join on the same file.
fn refill(bin: &mut BinState, rng: &mut u64) {
    let mut bag: Vec<u64> = bin.present().collect();
    for index in (1..bag.len()).rev() {
        let other = (next_random(rng) % (index as u64 + 1)) as usize;
        bag.swap(index, other);
    }
    if bag.len() > 1 && Some(bag[0]) == bin.last_played {
        let other = 1 + (next_random(rng) % (bag.len() as u64 - 1)) as usize;
        bag.swap(0, other);
    }
    bin.bag = bag.into();
}

/// xorshift64*: tiny, deterministic per seed, and good enough for a shuffle.
fn next_random(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

fn seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::engine::Engine;

    fn bins(seed: u64) -> Bins {
        Bins::with_seed(
            Arc::new(Playback::new(Arc::new(Engine::new(1.0, 1.0, 0.0)))),
            seed,
        )
    }

    fn members(ids: &[u64]) -> Vec<MemberState> {
        ids.iter()
            .map(|id| MemberState {
                id: *id,
                present: true,
                armable: false,
            })
            .collect()
    }

    fn played(bins: &Bins, bin: u64, times: usize) -> Vec<u64> {
        let mut out = Vec::new();
        for _ in 0..times {
            match bins.play(bin) {
                PlayOutcome::Played(id) => out.push(id),
                PlayOutcome::NoSound => panic!("expected a pick"),
            }
        }
        out
    }

    #[test]
    fn a_single_member_bin_always_plays_that_member() {
        let bins = bins(1);
        bins.set_bin(1, members(&[10]), true);
        assert_eq!(played(&bins, 1, 5), vec![10; 5]);
    }

    #[test]
    fn a_two_member_bin_alternates() {
        let bins = bins(2);
        bins.set_bin(1, members(&[10, 11]), true);
        assert_eq!(played(&bins, 1, 6), vec![10, 11, 10, 11, 10, 11]);
    }

    #[test]
    fn every_member_plays_once_per_cycle() {
        let bins = bins(3);
        bins.set_bin(1, members(&[10, 11, 12, 13]), true);
        for cycle in played(&bins, 1, 40).chunks(4) {
            let mut set = cycle.to_vec();
            set.sort_unstable();
            assert_eq!(set, vec![10, 11, 12, 13], "one full cycle: {cycle:?}");
        }
    }

    #[test]
    fn a_cycle_boundary_never_repeats_the_last_pick() {
        let bins = bins(4);
        bins.set_bin(1, members(&[10, 11, 12]), true);
        let sequence = played(&bins, 1, 60);
        assert!(
            sequence.windows(2).all(|pair| pair[0] != pair[1]),
            "adjacent repeat in {sequence:?}"
        );
    }

    #[test]
    fn a_missing_member_is_skipped() {
        let bins = bins(5);
        bins.set_bin(
            1,
            vec![
                MemberState {
                    id: 10,
                    present: true,
                    armable: false,
                },
                MemberState {
                    id: 11,
                    present: false,
                    armable: false,
                },
            ],
            true,
        );
        assert_eq!(played(&bins, 1, 4), vec![10; 4]);
    }

    #[test]
    fn a_bin_with_no_present_member_reports_no_sound() {
        let bins = bins(6);
        bins.set_bin(
            1,
            vec![MemberState {
                id: 10,
                present: false,
                armable: false,
            }],
            true,
        );
        assert_eq!(bins.play(1), PlayOutcome::NoSound);
        assert!(matches!(bins.try_recv(), Some(BinEvent::Empty { bin: 1 })));
    }

    #[test]
    fn the_front_of_the_bag_is_the_armed_member() {
        let bins = bins(7);
        bins.set_bin(
            1,
            vec![
                MemberState {
                    id: 10,
                    present: true,
                    armable: true,
                },
                MemberState {
                    id: 11,
                    present: true,
                    armable: true,
                },
            ],
            true,
        );
        let front = {
            let registry = bins.state.lock().expect("registry");
            registry
                .bins
                .get(&1)
                .and_then(|bin| bin.bag.front().copied())
        };
        assert!(front.is_some());
        assert_eq!(bins.runtime(1).and_then(|state| state.armed), front);
    }

    #[test]
    fn a_one_file_bin_stays_armed_on_its_only_member() {
        let bins = bins(8);
        bins.set_bin(
            1,
            vec![MemberState {
                id: 10,
                present: true,
                armable: true,
            }],
            true,
        );
        played(&bins, 1, 3);
        assert_eq!(bins.runtime(1).and_then(|state| state.armed), Some(10));
    }

    #[test]
    fn an_ineligible_bin_arms_nothing() {
        let bins = bins(9);
        bins.set_bin(
            1,
            vec![MemberState {
                id: 10,
                present: true,
                armable: true,
            }],
            false,
        );
        assert_eq!(bins.runtime(1).and_then(|state| state.armed), None);
        played(&bins, 1, 2);
        assert_eq!(bins.runtime(1).and_then(|state| state.armed), None);
    }

    #[test]
    fn a_tab_switch_disarms_the_old_library_and_arms_the_new_one() {
        let bins = bins(12);
        let armable = |id: u64| MemberState {
            id,
            present: true,
            armable: true,
        };
        bins.set_bin(1, vec![armable(10)], true);
        bins.set_bin(2, vec![armable(11)], false);
        assert_eq!(bins.runtime(1).and_then(|state| state.armed), Some(10));
        assert_eq!(bins.runtime(2).and_then(|state| state.armed), None);

        // The tab leaves, the other enters: exactly one bin is armed again.
        bins.set_bin(1, vec![armable(10)], false);
        bins.set_bin(2, vec![armable(11)], true);
        assert_eq!(bins.runtime(1).and_then(|state| state.armed), None);
        assert_eq!(bins.runtime(2).and_then(|state| state.armed), Some(11));
    }

    #[test]
    fn a_removed_bin_forgets_its_state() {
        let bins = bins(10);
        bins.set_bin(1, members(&[10]), true);
        played(&bins, 1, 1);
        bins.retain_bins(&[2]);
        assert!(bins.runtime(1).is_none());
        assert_eq!(bins.play(1), PlayOutcome::NoSound);
    }

    #[test]
    fn a_membership_change_keeps_the_last_play_out_of_the_first_slot() {
        let bins = bins(11);
        bins.set_bin(1, members(&[10, 11]), true);
        let sequence = played(&bins, 1, 1);
        let last = sequence[0];
        // Add a member: the bag is rebuilt, and the new cycle may not start with
        // the member that just played.
        bins.set_bin(1, members(&[10, 11, 12]), true);
        let next = played(&bins, 1, 1);
        assert_ne!(next[0], last);
    }
}
