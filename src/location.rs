//! LOCATION-1 + LOCATION-3's GeoClue2 client: the bus-address switch, the two `#[proxy]` traits,
//! the settled acquisition sequence, and the bounded hand-off from the signal arm to the blocking
//! reader that turns it into a fix.
//!
//! ## (a) WHERE THIS FILE LIVES
//!
//! A **top-level sibling of `core/`, never a member of it.** `src/core/` is Phase 1's and its module
//! map is frozen; `src/lib.rs` declares this module in the same place it declares `daemon`,
//! `control` and `status`, with the same "NINTH departure" note those carry.
//!
//! ## (b) WHY NOTHING HERE IS EVER REACHED FROM THE EVENT LOOP
//!
//! The blocking D-Bus façade this crate is built on (the `blocking-api` half of the vendored D-Bus
//! client) **blocks whichever thread calls it**, for as long as the service takes to answer — that
//! is the whole reason the blocking half exists and the reason an async context must never call it.
//! So every call site in this file lives on [`LOCATION_THREAD_NAME`]'s own thread, and neither the
//! event loop nor `daemon::SECONDARY_THREAD_NAME` ever calls into this module. `src/daemon.rs` gains
//! exactly one call — the spawn — and no D-Bus symbol of any kind.
//!
//! ## (c) WHY THERE IS NO SHARED STATE HERE
//!
//! `tests/daemon_lifecycle.rs::daemon_state_is_owned_by_value_and_never_behind_a_mutex` counts the
//! three interior-mutability CONSTRUCTORS in `src/daemon.rs` and requires zero of them — by literal
//! substring, with no comment stripping, which is why the prose describing them is written in words
//! everywhere in that file. This module adds **no shared state to `src/daemon.rs` at all**, which is
//! why that count can stay at zero: the location thread owns everything it touches (its connection,
//! its proxy, its queue) and the loop owns the loop's state. The one value that crosses the boundary
//! is a `CoreMsg`, posted over the sender the loop already built.
//!
//! ## (d) NO FILE IS READ HERE
//!
//! `config::` is the only module that reads the filesystem, and this one reads **no** file — it reads
//! exactly one environment variable, and it delegates the decision about that variable to a pure
//! function so the decision is testable with no environment mutation at all.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::time::Duration as StdDuration;

use calloop::channel::Sender as ChannelSender;

use crate::config::LocationSection;
use crate::core::CoreConfig;
use crate::core::ScheduleMode as CoreScheduleMode;
use crate::core::solar::Location as CoreLocation;
use crate::daemon::CoreMsg;

// ---------------------------------------------------------------------------
// D1 — the third thread's name, and D7 — the private-bus switch
// ---------------------------------------------------------------------------

/// D1's third thread name.
///
/// ⚠️ **A SIBLING of `daemon::SECONDARY_THREAD_NAME`, NEVER A REUSE OF IT.** Thread 2 is the control
/// plane's and `tests/control_thread.rs::thread_two_is_named_and_stops_when_its_sender_drops`
/// asserts that name *literally*; pointing this constant at the same string would make one name
/// serve two threads and render that assertion meaningless. `tests/location_thread.rs` asserts both
/// names and that they differ.
pub const LOCATION_THREAD_NAME: &str = "meredian-geoclue";

/// D7's private-bus switch. **GEOCLUE-SCOPED, and that scoping is the whole point.**
///
/// 🔴 It must NOT become a global override. `control::client::BUS_ADDRESS_VAR` stays
/// `"DBUS_SESSION_BUS_ADDRESS"`, and this variable names the **subsystem** it moves rather than the
/// transport. A single global switch would make `meredian toggle` report `Probe::NoOwner` → exit 70
/// against a bus where nobody owns `org.meredian.Meredian`, which silently converts CONTROL-7's
/// "the daemon is not running" into "the bus is somewhere else" — exactly the conflation `Probe`'s
/// own doc calls out. `tests/location_thread.rs` and `tests/location_geoclue.rs` both assert the
/// control plane's constant is untouched.
pub const GEOCLUE_BUS_ADDRESS_VAR: &str = "MEREDIAN_GEOCLUE_BUS_ADDRESS";

/// The pure bus-address decision, separated from the environment so it is testable with **no env
/// mutation and no lock**.
///
/// 🔴 **EMPTY COUNTS AS ABSENT**, mirroring `control::client::read_bus_address`
/// (`src/control/client.rs:205-210`): a compositor `exec` can export a variable and leave it empty,
/// and an empty address is not connectable. Returning it verbatim would produce a connection error
/// instead of the honest production default.
///
/// | input | output |
/// |---|---|
/// | `None` | `None` — the system bus |
/// | `Some("")` | `None` |
/// | `Some("   ")` | `None` |
/// | `Some("unix:path=/x,guid=y")` | `Some("unix:path=/x,guid=y")` |
pub fn parse_bus_address(raw: Option<String>) -> Option<String> {
    match raw {
        Some(addr) if !addr.trim().is_empty() => Some(addr.trim().to_string()),
        _ => None,
    }
}

/// Reads [`GEOCLUE_BUS_ADDRESS_VAR`] and delegates to [`parse_bus_address`].
///
/// **UNSET ⇒ `None` ⇒ the SYSTEM bus.** That is the production path and it must stay it: `Builder::
/// system()` is what a daemon talks to on a real machine, and the override exists only so a test can
/// point at a private bus. There is deliberately **no third state** and in particular **no
/// session-bus fallback** — a silent fallback would make a misconfigured test pass against the
/// developer's real session bus, which is the exact class of bug a fixture exists to prevent.
///
/// ⚠️ **UNGATED, and the reason is a `cargo check` failure already recorded in this repo.**
/// `src/control/client.rs:375-384` documents that `BUS_ADDRESS_VAR` was originally gated inside the
/// transport module and broke `cargo check --no-default-features --features backend-hyprland` with
/// two `E0425`s, because the ungated probe message interpolates the name. A string constant has no
/// transport dependency, so it never belonged behind a transport gate.
pub fn geoclue_bus_address() -> Option<String> {
    parse_bus_address(std::env::var(GEOCLUE_BUS_ADDRESS_VAR).ok())
}

// ---------------------------------------------------------------------------
// The value that crosses the boundary, and the report that counts what happened
// ---------------------------------------------------------------------------

/// One accepted fix **as the SOURCE layer saw it**.
///
/// ⚠️ **NOT `core::solar::Location`**, and the reason is F2: that struct carries `lat` and `lon` and
/// nothing else — no accuracy, no age — while LOCATION-4's gates and LOCATION-7's status block need
/// both. `src/core/` is Phase 1's and stays untouched; the quality fields travel in the source
/// layer's own type, and D6 — landed in 05-02 — is what carries them inward on
/// `CoreMsg::LocationAccepted`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
    /// METRES. GeoClue2's `Accuracy` is a double in metres, which is why
    /// `RequestedAccuracyLevel` being a CATEGORY and not a radius matters: the metre gate reads THIS.
    pub accuracy_m: f64,
    /// 🔴 **`(u64, u64)`, AND THAT CORRECTS THE PLAN.** The plan writes `(i64, i64)` at both its
    /// `Fix` sketch and its `read_location` step, but GeoClue2's `Timestamp` has the D-Bus signature
    /// `tt` — `t` is UNSIGNED, `x` is signed. `zvariant` type-checks on the signature letter, not on
    /// the value's range, so a `(i64, i64)` extraction would reject every real `tt` as a type
    /// mismatch rather than merely accepting a range it happens to cover. The plan's own stated
    /// implementation therefore cannot work as written; `u64` is the reading of the signature it
    /// names. **05-02 consumes it:** `CoreMsg::LocationAccepted` now carries the fix's quality, and
    /// `quality.timestamp` is this field verbatim — so a wire correction here is a provenance
    /// correction there too, not merely a parse fix.
    pub timestamp: (u64, u64),
}

/// What the pump did. Separate from the loop's state so a test asserts on COUNTS rather than on side
/// effects — a test that watched for a frame could not tell a dropped fix from a slow one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PumpReport {
    pub fixes: usize,
    /// The `new` path was `/` — LOCATION-3's "no fix yet". **NOT an error** and not a failure.
    pub no_fix: usize,
    /// The bounded queue was full and a path was dropped. D3: it drops and counts, never blocks.
    pub dropped: usize,
    /// A path arrived and could not be read. One unreadable path must not end the thread.
    pub read_failures: usize,
    /// 🔴 **LOCATION-4's COUNT, AND IT IS VERDICT-BLIND ON PURPOSE.** The per-verdict detail lives on
    /// [`Gate`] — every variant of [`GateVerdict`] carries the numbers it rejected on, because
    /// LOCATION-7's status block must eventually say *why* in words and a rejection that has thrown its
    /// measurement away cannot. Here the pump only counts what it WITHHELD, because that is the claim
    /// this counter can actually make: N fixes were read and N were not passed inward.
    pub rejected: usize,
}

// ---------------------------------------------------------------------------
// LOCATION-4 — the sanity gates. PURE: no bus, no thread, no clock, no I/O.
// ---------------------------------------------------------------------------

/// 🔴 **THE SPHERE RADIUS THE GATE'S DISTANCES ARE MEASURED WITH — 6 371 008.8 m, NOT 6 371 000.**
///
/// The IUGG mean radius R₁ is 6 371 008.8 m; `05-RESEARCH.md`'s Q-E table measured London→Paris as
/// 343.6 km and London→Oxford as 82.6 km with exactly this constant, and
/// `tests/location_gates.rs::great_circle_matches_the_measured_table` asserts both. Spelling the
/// rounded 6 371 000 instead would make the fixture and the function disagree in the fifth significant
/// figure — which is a discrepancy nobody would notice and which would make the table a lie by
/// rounding.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// The great-circle distance between two coordinates, in METRES.
///
/// 🔴 **HAVERSINE, NOT THE SPHERICAL LAW OF COSINES.** The law of cosines is one fewer transcendental
/// per call, but it loses precision catastrophically for the SHORT distances this gate cares about —
/// London→Oxford is 82.6 km out of a 6 371 km radius, and the law of cosines rounds `1 - cos(dθ)`
/// towards zero there, which is exactly where a 100 km jump threshold must not be mushy. The haversine
/// form never takes that difference, so the short-distance arm keeps its accuracy.
///
/// ⚠️ **ANGLES ARE RADIANS.** The public signature is degrees because GeoClue2's `Latitude`/`Longitude`
/// are degrees and every caller in this file already holds degrees; converting here means no caller
/// can forget to. NaN in, NaN out: the gate's non-finite arm rejects before this ever sees a NaN.
pub fn great_circle_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (phi1, phi2) = (lat1.to_radians(), lat2.to_radians());
    let d_phi = (lat2 - lat1).to_radians();
    let d_lambda = (lon2 - lon1).to_radians();
    let h = (d_phi / 2.0).sin().powi(2) + phi1.cos() * phi2.cos() * (d_lambda / 2.0).sin().powi(2);
    // `asin(sqrt(h))`, not `atan2(sqrt(h), sqrt(1 - h))`: the haversine keeps `h` in [0, 1] up to
    // rounding, and `asin` of the square root is the form that stays accurate near h = 0.
    2.0 * EARTH_RADIUS_M * h.sqrt().clamp(0.0, 1.0).asin()
}

/// Where a fix came from — D6's provenance, and the answer to "should `status` trust this?".
///
/// ⚠️ **`Config` and `Cache` ARE 05-04's PRODUCERS, not this plan's.** They exist now so the enum is
/// the full vocabulary rather than a one-variant type that a later plan has to break, and so D6's
/// `status` consumer can already say "geoclue" honestly instead of printing a hardcoded string it would
/// later have to un-claim. `Geoclue` is the only variant 05-02 constructs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixSource {
    /// Read live from GeoClue2 on this thread. The only source the location thread produces.
    Geoclue,
    /// Read once from `[location]` in the config file, before any provider answered (05-04).
    Config,
    /// Served from the on-disk last-known-fix cache, because no provider answered (05-04).
    Cache,
}

/// 🔴 **D6's PAYLOAD: what the source layer knows about a fix BEYOND its coordinates.**
///
/// ⚠️ **`src/core/solar::Location` STAYS `{ lat, lon }` AND `src/core/` IS UNTOUCHED.** That struct is
/// Phase 1's, its module map is frozen, and the solar maths needs nothing else — but LOCATION-4's
/// gates, LOCATION-7's status block and LOCATION-8's movement threshold all need to know how GOOD a fix
/// was and HOW OLD it is, and a `CoreMsg` that carried only `{ lat, lon }` could not tell the loop
/// anything honest about its own inputs. So the quality travels beside the location, in this
/// source-layer type, rather than by widening a frozen core struct.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocationQuality {
    pub source: FixSource,
    /// METRES, **or `None` WHEN NO MEASUREMENT EXISTS.**
    ///
    /// 🔴 **`Option<f64>`, AND THE CONVERSION FROM 05-02's BARE `f64` IS DELIBERATE.** The Config
    /// tier of LOCATION-6 has no measurement at all: a user-typed coordinate comes with no error
    /// estimate, and the honest encoding of that is ABSENCE, not a sentinel. An infinite sentinel
    /// would have been the obvious filler and it is the wrong one — an infinity that later arithmetic,
    /// a `serde` round-trip or a status renderer could quietly turn into `"inf m"` or an inf-valued
    /// `min`. 05-05's `LocationStatus.accuracy_m` is already `Option<f64>` and renders `None` as the
    /// literal `n/a`, so this makes that honest end-to-end instead of mapping a sentinel.
    ///
    /// ⚠️ **`Fix::accuracy_m` STAYS A BARE `f64`, AND THE TWO TYPES ARE DIFFERENT FOR EXACTLY THIS
    /// REASON.** Every `Fix` this phase builds is built from a REAL measurement — a GeoClue fix read
    /// off the bus, or a cache record only the Geoclue accept path ever wrote — so a `Fix` never
    /// needs the absence case, and giving it one would let the gate accept a measurement-less value.
    pub accuracy_m: Option<f64>,
    /// The fix's OWN `Timestamp` as it came off the wire, `(seconds, microseconds)`.
    ///
    /// ⚠️ **`(0, 0)` FOR A SEEDED TIER, AND THAT IS INERT RATHER THAN LAZY.** `quality.timestamp` is
    /// only ever READ by the gate's out-of-order arm ([`Gate::check`]'s arm 4), which runs on the
    /// GeoClue path alone — a Config or Cache seed never passes through it, because a seed is POSTED
    /// INWARD, not offered to the gate. And `status` computes `age_s` from the cache FILE's
    /// `timestamp_s`, not from this field. So the zero pair is never observed as a time, and
    /// widening it to a second `Option` would encode a distinction nothing reads.
    pub timestamp: (u64, u64),
}

/// 🔴 **LOCATION-4's VERDICT, AND EVERY REJECTION CARRIES ITS NUMBERS.**
///
/// That is the whole reason this is an enum with payloads rather than a `bool`: LOCATION-7 requires
/// `status` to be able to say WHY a fix was dropped, and a rejection that has discarded its
/// measurement cannot be explained in words — it can only be counted. `RejectAccuracy` names the
/// accuracy and the ceiling, `RejectJump` the measured distance and the ceiling, and
/// `RejectOutOfOrder` both timestamps, so a diagnostic built on this type is derived rather than
/// guessed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GateVerdict {
    Accept,
    RejectAccuracy {
        accuracy_m: f64,
        max_m: f64,
    },
    /// `(0, 0)` exactly — the Null Island sentinel. See [`Gate::check`].
    RejectNullIsland,
    RejectJump {
        distance_m: f64,
        max_m: f64,
    },
    RejectOutOfOrder {
        got: (u64, u64),
        last: (u64, u64),
    },
}

/// 🔴 **LOCATION-4's THRESHOLDS, AS NAMED CONSTANTS RATHER THAN INLINE LITERALS.**
///
/// `.planning/REQUIREMENTS.md` states them as "default 50 km" and "default 100 km", and
/// `tests/location_gates.rs::defaults_are_the_requirements_numbers` asserts these two values against
/// the requirement's own numbers. They are `pub` so `[location]`'s defaults and the gate's defaults
/// cannot drift apart.
pub const DEFAULT_MAX_ACCURACY_M: f64 = 50_000.0;
pub const DEFAULT_MAX_JUMP_M: f64 = 100_000.0;

/// The pair [`Gate::new`] takes, in the ORDER the constructor takes it: `(max_accuracy_m,
/// max_jump_m)`, metres.
///
/// 🔴 **THE ONE PLACE THE REQUIREMENT'S DEFAULTS ARE RESOLVED, AND IT IS `pub` SO THE TWO CONSUMERS
/// CANNOT DISAGREE.** [`spawn_location_thread`](super::spawn_location_thread) hands this pair to the
/// thread when the caller has nothing better, and the `[location]` keys' `None` resolves to it on
/// the way in. A default spelled twice is two numbers to change when the requirement moves.
pub fn default_gate_config() -> (f64, f64) {
    (DEFAULT_MAX_ACCURACY_M, DEFAULT_MAX_JUMP_M)
}

/// 🔴 **LOCATION-4'S GATE, AND IT IS PURE STATE: TWO NUMBERS AND THE LAST ACCEPTED FIX.**
///
/// It holds no bus, no thread, no clock and no connection, which is what makes every rule below
/// testable with no `dbus-daemon` at all — the same reason `pump` takes its read as a parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gate {
    max_accuracy_m: f64,
    max_jump_m: f64,
    /// The reference for BOTH the jump arm and the ordering arm — and it is updated ONLY on
    /// [`GateVerdict::Accept`]. See [`Gate::check`].
    last: Option<Fix>,
}

impl Gate {
    pub fn new(max_accuracy_m: f64, max_jump_m: f64) -> Self {
        Self {
            max_accuracy_m,
            max_jump_m,
            last: None,
        }
    }

    /// 🔴 **THE FOUR RULES, IN THIS ORDER, AND THE ORDER IS THE ARGUMENT.**
    ///
    /// The order runs cheapest-and-most-catastrophic first, so a fix that is unusable for several
    /// reasons is reported for the one that makes the rest meaningless:
    ///
    /// 1. **accuracy (and non-finite)** — a 60 km-accuracy fix is garbage *wherever* it points, so
    ///    judging its position would be spending a measurement on a number that is already void.
    /// 2. **`(0, 0)`** — the Null Island sentinel. This is an EXACT zero comparison, not an epsilon
    ///    one: the requirement names `(0, 0)`, and the planted positive in
    ///    `null_island_is_rejected_even_with_good_accuracy` is `(0.0, 0.0001)` ACCEPTING, which is what
    ///    distinguishes the sentinel from "near the Gulf of Guinea". An epsilon here would silently
    ///    reject a real fix somewhere off the west coast of Africa.
    /// 3. **jump** — only meaningful once a reference exists, so the FIRST fix is exempt, exactly as
    ///    LOCATION-4's text says ("unless it is the first fix").
    /// 4. **ordering** — also relative to the reference. A tag EQUAL to the last accepted one is
    ///    rejected too: "out-of-order updates are ignored" and re-accepting an identical `tt` would be
    ///    re-accepting the same fix, which would move the jump reference without any new observation.
    #[must_use]
    pub fn check(&mut self, fix: &Fix) -> GateVerdict {
        // ARM 1 — accuracy, WITH THE NON-FINITE GUARD FOLDED IN.
        //
        // ⚠️ `NaN > x` is `false`, so a NaN accuracy would sail PAST a bare `>` and be ACCEPTED by
        // every other arm — the gate's one failure mode that turns a broken provider into a confident
        // schedule. Non-finite is therefore rejected here, in the arm that already measures accuracy,
        // because that is what a non-finite accuracy IS. `lat`/`lon` are checked for the same reason:
        // they reach `great_circle_m`, and a NaN there poisons every later comparison.
        if !fix.lat.is_finite()
            || !fix.lon.is_finite()
            || !fix.accuracy_m.is_finite()
            || fix.accuracy_m > self.max_accuracy_m
        {
            return GateVerdict::RejectAccuracy {
                accuracy_m: fix.accuracy_m,
                max_m: self.max_accuracy_m,
            };
        }

        // ARM 2 — the Null Island sentinel. EXACT zero, and the doc above says why.
        if fix.lat == 0.0 && fix.lon == 0.0 {
            return GateVerdict::RejectNullIsland;
        }

        // ARMS 3 and 4 — both relative to the last ACCEPTED fix, so both are inside the same `if let`
        // and both are skipped for the first fix.
        if let Some(last) = self.last {
            let distance_m = great_circle_m(last.lat, last.lon, fix.lat, fix.lon);
            if distance_m > self.max_jump_m {
                return GateVerdict::RejectJump {
                    distance_m,
                    max_m: self.max_jump_m,
                };
            }
            if fix.timestamp <= last.timestamp {
                return GateVerdict::RejectOutOfOrder {
                    got: fix.timestamp,
                    last: last.timestamp,
                };
            }
        }

        // 🔴 **`last` IS ADVANCED HERE AND NOWHERE ELSE.** This single line is the difference between a
        // GATE and a DRIFT. A rejected fix must move NEITHER the jump reference NOR the ordering
        // watermark: if a bad 60 km-accuracy fix in Paris advanced `last`, then the next perfectly good
        // fix in Oxford would be judged 411 km away from Paris and rejected for a jump that never
        // happened. `tests/location_gates.rs::a_rejected_fix_does_not_move_the_gate_reference` is that
        // mutation's tombstone.
        self.last = Some(*fix);
        GateVerdict::Accept
    }
}

// ---------------------------------------------------------------------------
// LOCATION-6 — the four-tier coordinate chain. PURE: no bus, no I/O, no clock.
//
// The requirement lists the tiers in an order and that order is the whole design: config `[location]`
// lat/lon → manual schedule times (no coordinates needed) → GeoClue2 → the cached last fix. Wiring
// them as a nest of `if`s in `run_code` would make the order a reading of control flow; making it ONE
// decision function makes it a tested fact, and makes tier 2's "skip everything" reachable from a
// test with no compositor and no bus.
// ---------------------------------------------------------------------------

/// 🔴 **WHAT THE DAEMON IS GOING TO DO ABOUT LOCATION, DECIDED ONCE AT STARTUP.**
///
/// The arms are the requirement's tiers, and the ORDER OF THE MATCH ARMS BELOW IS THE ORDER OF THE
/// REQUIREMENT — which is why the file's own ordering is the witness, and why each arm carries the
/// tier number it implements.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StartupPlan {
    /// 🔴 **TIER 2 — A MANUAL SCHEDULE WANTS NO LOCATION MACHINERY AT ALL.**
    ///
    /// No coordinates are needed, so no acquisition starts and NOTHING is posted: the behaviour is
    /// Phase 3's, byte for byte. A manual mode is a manual mode — `mode = "auto"` is the opt-in to
    /// the automatic schedule, and config coordinates alone must not resurrect a schedule the user
    /// switched off. [`plan_startup`] asserts this even when coordinates ARE present.
    ManualSchedule,
    /// 🔴 **TIER 1 — EXPLICIT `[location] lat` / `lon`. SEED THE SCHEDULE AND DO NOT ACQUIRE.**
    ///
    /// Battery, privacy and LOCATION-10's "works with geoclue entirely absent" all follow from the
    /// skip: with coordinates in the file there is nothing to ask a provider for, so the thread is
    /// never started and the provider is never contacted.
    UseConfig { lat: f64, lon: f64 },
    /// 🔴 **TIERS 3 AND 4 — ACQUIRE, AND MEANWHILE RUN ON THE CACHED LAST FIX IF THERE IS ONE.**
    ///
    /// The thread starts either way; `seed` is what the loop holds until a live fix supersedes it.
    /// If 05-02's gate rejects everything, the seed stands: a 40-hour-old cached fix still beats "no
    /// location", and the age (05-05's `age_s`) is what keeps that honest rather than silent.
    Acquire { seed: Option<CacheSeed> },
}

/// 🔴 **TIER 4's PAYLOAD: the cached fix, as the schedule will run on it.**
///
/// ⚠️ **THIS CARRIES MORE THAN THE PLAN'S THREE-FIELD SKETCH, AND THAT IS FORCED RATHER THAN
/// DECORATIVE.** A `{ lat, lon, age_s }` seed cannot produce the Cache-sourced message the wiring
/// must post: `LocationQuality::accuracy_m` needs a measurement and `quality.timestamp` needs the
/// record's own `timestamp_s`. So the seed carries both, copied out of the cache record the
/// Geoclue accept path wrote — which is also why `accuracy_m` here is a real measurement and only
/// the Config tier's is `None`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CacheSeed {
    pub lat: f64,
    pub lon: f64,
    pub accuracy_m: f64,
    pub timestamp_s: u64,
    /// Seconds between the record's `updated_s` and the startup instant. `u64`, saturating, so a
    /// cache file stamped in the future (a clock change) reads as `0` rather than wrapping.
    pub age_s: u64,
}

/// 🔴 **THE DECISION, AS ONE PURE FUNCTION OF THREE INPUTS AND A CLOCK READING PASSED IN.**
///
/// `now_s` is a PARAMETER rather than a `Utc::now()` read, for the same reason [`pump`] takes its
/// estimator as a parameter: the tier decision is then testable with no clock at all, and the caller
/// does the one read. A pure function that reads the system clock is not a pure function.
///
/// The match order is the requirement's order, and it is exhaustive with no `_` arm, so a new tier
/// cannot be added by falling through to a wrong default.
pub fn plan_startup(
    mode: &CoreScheduleMode,
    coords: Option<(f64, f64)>,
    cache: Option<&crate::privacy::location_cache::CacheFix>,
    now_s: u64,
) -> StartupPlan {
    // TIER 2 FIRST, and BEFORE the coordinates — see `StartupPlan::ManualSchedule` for why the
    // manual mode outranks a coordinate pair.
    if *mode != CoreScheduleMode::Auto {
        return StartupPlan::ManualSchedule;
    }
    match coords {
        // TIER 1: the file's own coordinates win outright, and the cache is not even read into the
        // decision. `coords + cache → UseConfig` is the precedence assertion, and the fact that the
        // cache argument is simply not consulted IS the precedence.
        Some((lat, lon)) => StartupPlan::UseConfig { lat, lon },
        // TIERS 3-4: acquire, seeded from the cache when it holds a usable fix.
        None => StartupPlan::Acquire {
            seed: cache.map(|fix| CacheSeed {
                lat: fix.lat(),
                lon: fix.lon(),
                accuracy_m: fix.accuracy_m(),
                timestamp_s: fix.timestamp_s,
                age_s: now_s.saturating_sub(fix.updated_s),
            }),
        },
    }
}

/// 🔴 **WHAT THE CONFIG FILE KNOWS THAT THE DAEMON CANNOT RE-DERIVE, RESOLVED ONCE BY THE CALLER.**
///
/// The engine's snapshot carries the schedule MODE (core was handed it inside `CoreConfig`), so why
/// does the mode travel here too? Because the alternative is a SECOND mapping of one concept: reading
/// the mode back out of `ScheduleKind` would spell the Auto/Manual translation a second time, beside
/// the one `config.rs` already owns, and two spellings of one rule is the drift shape this codebase
/// keeps catching. `src/main.rs` holds a `CoreScheduleMode` already, so it passes the same value
/// rather than asking the daemon to re-derive it.
///
/// `coords` and `gate_config` have no other source at all: `AppState` holds no `[location]` section,
/// because core is frozen and carries none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StartupInputs {
    /// The schedule mode, which decides whether any location machinery is wanted at all.
    pub mode: CoreScheduleMode,
    /// LOCATION-6 tier 1: the config file's validated coordinate pair, or its absence.
    pub coords: Option<(f64, f64)>,
    /// LOCATION-4's two thresholds, already resolved against the requirement's defaults.
    pub gate_config: (f64, f64),
    /// 🔴 05-06 / LOCATION-9 — the two elevation angles, resolved from `[location]` at PARSE time
    /// by [`LocationSection::event_angles`] and carried here as `core::solar::SolarAngle`s.
    ///
    /// Why the RESOLVED pair rather than the two `Option<f64>`s: `run_code` must hand core exactly
    /// one value per side and never re-derive "absent means `Upper`". Two spellings of that rule —
    /// one in `config.rs`, one in the daemon — is the drift shape this file keeps catching.
    ///
    /// ⚠️ **THE ORDER IS `(RISE, SET)`, WHICH IS `(elevation_low_deg, elevation_high_deg)`: the
    /// MORNING angle first.** `high` is the EVENING transition. See
    /// [`LocationSection::event_angles`].
    pub event_angles: (
        crate::core::solar::SolarAngle,
        crate::core::solar::SolarAngle,
    ),
}

impl StartupInputs {
    /// From a validated config file: the section's pair, the section's thresholds, the section's
    /// elevation angles.
    pub fn from_loaded(config: &CoreConfig, location: &LocationSection) -> Self {
        Self {
            mode: config.schedule.mode,
            coords: location.coordinates(),
            gate_config: location.gate_config(),
            event_angles: location.event_angles(),
        }
    }

    /// From the built-in defaults: no coordinates, the requirement's own thresholds, and the
    /// default upper-limb angles.
    ///
    /// This is the shape of a machine with no config file at all, and it is deliberately identical
    /// to what an EMPTY `[location]` table produces — `an_absent_table_deserialises_exactly_like_an_
    /// empty_one` in `config.rs` is the same property one layer down.
    pub fn from_core_config(config: &CoreConfig) -> Self {
        Self {
            mode: config.schedule.mode,
            coords: None,
            gate_config: default_gate_config(),
            // 05-06 / LOCATION-9: no file, so no `[location]` table, so no elevations — the same
            // pair an empty table produces.
            event_angles: LocationSection::default().event_angles(),
        }
    }
}

/// 🔴 **WHETHER THE GEOCLUE THREAD STARTS, DERIVED FROM THE SAME DECISION.**
///
/// Two independent questions — "does this run want automatic location at all?" and "does the file
/// already answer it?" — asked through ONE function, so the wiring and the tests cannot disagree
/// about when the thread starts. It calls [`plan_startup`] rather than restating its logic: a second
/// spelling of the rule is the shape that lets them drift.
///
/// The `None` cache and the `0` clock are inert here — neither can move an `Acquire` arm to a
/// different arm — and that is why this wrapper is total rather than a three-way match of its own.
pub fn should_acquire(mode: &CoreScheduleMode, coords: Option<(f64, f64)>) -> bool {
    matches!(
        plan_startup(mode, coords, None, 0),
        StartupPlan::Acquire { .. }
    )
}

/// 🔴 **THE SEED BLOCK OF `run_code`, EXTRACTED SO IT IS TESTABLE WITHOUT THE LOOP.**
///
/// `run_code` owns an event loop and a `calloop` channel, so a witness that had to drive it could
/// not observe what was posted. Returning the messages instead of sending them makes the whole
/// startup posting a value: the wiring is one `for` loop over this, and a test asserts on the
/// messages directly.
///
/// The `offset` is the ENGINE's, passed in exactly as the geoclue thread receives it — ONE offset,
/// sampled once by the caller, never re-derived here.
///
/// An empty `Vec` is a REAL ANSWER and not a failure: `ManualSchedule` posts nothing, and
/// `Acquire` without a cache posts nothing and waits for the provider.
pub fn startup_seeds(plan: &StartupPlan, offset: chrono::FixedOffset) -> Vec<CoreMsg> {
    let (location, quality) = match plan {
        // Nothing to post. The arm exists so the match is exhaustive over the enum rather than
        // relying on the other two arms covering everything.
        StartupPlan::ManualSchedule => return Vec::new(),
        StartupPlan::UseConfig { lat, lon } => (
            CoreLocation {
                lat: *lat,
                lon: *lon,
            },
            LocationQuality {
                source: FixSource::Config,
                // 🔴 NO MEASUREMENT EXISTS — absence, not a sentinel (see `LocationQuality::
                // accuracy_m`). 05-05 renders this `None` as `n/a`.
                accuracy_m: None,
                // Inert: the out-of-order gate only ever sees the GeoClue path. See the field's doc.
                timestamp: (0, 0),
            },
        ),
        StartupPlan::Acquire { seed: Some(seed) } => (
            CoreLocation {
                lat: seed.lat,
                lon: seed.lon,
            },
            LocationQuality {
                source: FixSource::Cache,
                // A cache record ALWAYS carries a real measurement, because only the Geoclue accept
                // path ever writes one — so this is `Some`, where tier 1's is `None`.
                accuracy_m: Some(seed.accuracy_m),
                // The record's own `timestamp_s`, not the daemon's: an age computed from the
                // measurement's clock is the one `status` can explain.
                timestamp: (seed.timestamp_s, 0),
            },
        ),
        StartupPlan::Acquire { seed: None } => return Vec::new(),
    };
    vec![CoreMsg::LocationAccepted {
        location,
        observed: crate::daemon::sample_now(offset),
        quality,
    }]
}

// ---------------------------------------------------------------------------
// The accept arm's tail — the cache write that must never be able to lose a fix
// ---------------------------------------------------------------------------

/// 🔴 **THE GEOCLUE ACCEPT ARM, PAST THE GATE: CACHE BEST-EFFORT, THEN POST UNCONDITIONALLY.**
///
/// The order is the requirement: a cache write failure must not cost the schedule its location, so
/// there is no early return, no `?` and no `unwrap` between the write attempt and the send. The
/// caller reads the clock ONCE, hands it here, and both the message and the cache record use it.
///
/// Returns whether an advisory was PRINTED — which is what makes LOCATION-5's warn-once rule
/// observable without scraping stderr: the second failure in a run returns `false`, and a caller can
/// assert that directly.
///
/// ⚠️ **`cache_path` IS A PARAMETER, so this function touches no environment.** The production caller
/// (`geoclue::serve_with`) resolves the path ONCE, at thread start, and passes it in — a second
/// resolution inside here would be a second thing to drift from the one the reader uses, and an
/// unused wrapper is scaffolding that rots. A witness injects a tempdir path instead; `set_var`
/// in-process is unsound in Rust 2024 and this repo has already recorded the hazard
/// (`tests/notify_cli.rs:109-110`).
pub fn accept_and_cache(
    inward: &ChannelSender<CoreMsg>,
    fix: Fix,
    offset: chrono::FixedOffset,
    cache_path: &std::path::Path,
    warned: &mut bool,
) -> bool {
    let observed = crate::daemon::sample_now(offset);
    let now_s = observed.utc_now.timestamp().max(0) as u64;
    let record = crate::privacy::location_cache::CacheFix::from_fix(
        fix.lat,
        fix.lon,
        fix.accuracy_m,
        fix.timestamp.0,
        // The clock read above, so the record's age is the age of the CACHE rather than of the
        // measurement — a fix can be minutes old by the time it is persisted.
        now_s,
    );
    let printed = match crate::privacy::location_cache::write_fix_to(cache_path, &record, now_s) {
        Ok(()) => false,
        Err(e) => {
            // Warn ONCE per run, in the same spirit as 05-02's `warned` backoff flag: a daemon on a
            // read-only $HOME must not print one line per fix for the life of the process.
            if *warned {
                false
            } else {
                eprintln!(
                    "meredian: could not cache the last fix to {}: {e}; the schedule is unaffected, \
                     but the last fix will not survive a restart",
                    cache_path.display()
                );
                *warned = true;
                true
            }
        }
    };
    let _ = inward.send(CoreMsg::LocationAccepted {
        location: CoreLocation {
            lat: fix.lat,
            lon: fix.lon,
        },
        observed,
        quality: LocationQuality {
            source: FixSource::Geoclue,
            accuracy_m: Some(fix.accuracy_m),
            timestamp: fix.timestamp,
        },
    });
    printed
}

// ---------------------------------------------------------------------------
// D3 — the bounded hand-off, and D4 — the bounded stop
// ---------------------------------------------------------------------------

/// 🔴 **THE BOUNDED QUEUE'S CAPACITY**, and it is small on purpose.
///
/// D3's rule is that a full queue **drops a path and counts it** rather than blocking, because a
/// blocked signal arm stalls the D-Bus executor for every client — control plane included — which is
/// a worse outage than one missed fix. A large queue would make that path hard to exercise; eight is
/// deep enough that a burst of fixes is not thrown away and shallow enough that
/// `tests/location_thread.rs` can fill it deterministically.
pub const PATH_QUEUE_CAPACITY: usize = 8;

/// 🔴 **THE STOP BOUND, and it is a PARAMETER OF THE DESIGN rather than a tuning knob.**
///
/// D4 requires `drop(stop)` → the thread returns → `join()` cannot hang, and that bound is this
/// value: the stop check is non-blocking and runs once per poll period, so stop latency is at most
/// one `PUMP_POLL`. `tests/location_thread.rs` asserts the constant's own ceiling, which constrains
/// the design parameter — the legitimate thing to constrain — and it derives its stop-latency
/// threshold from the estimator it supplies to `pump`, never from a number chosen to make a run
/// green.
pub const PUMP_POLL: StdDuration = StdDuration::from_millis(50);

/// 🔴 **LOCATION-5's FIRST-FIX WINDOW — A DESIGN PARAMETER, LIKE `PUMP_POLL`, NOT A TUNING KNOB.**
///
/// After a successful `Start()`, the thread waits at most this long for the FIRST accepted fix.
/// None arriving is F4's second failure class — "started, no fix yet" — and it goes through the
/// same backoff as a denial, because a client that starts and never answers is exactly as unusable
/// as one that was refused.
///
/// 🔴 **WHY LATER SILENCE IS *NOT* A FAILURE, and that is a decision, not an omission.** Once one
/// fix has been accepted the watchdog stands down for the connection's life: a provider that stops
/// updating is not a broken client, and tearing down a healthy subscription because GeoClue has
/// nothing new to say would turn an idle afternoon into an acquisition loop. The requirement's
/// "silence" word is read as the NEVER-answered case; the stopped-answering case leaves the last
/// accepted fix in place (05-04's cache is what makes that durable, and 05-05's age display is what
/// makes it honest). 60 s is a production choice sized by the same reasoning as `PUMP_POLL`:
/// `the_first_fix_window_is_a_bounded_design_parameter` pins it ≤ 300 s so it cannot quietly become
/// "wait forever".
pub const FIRST_FIX_TIMEOUT: StdDuration = StdDuration::from_secs(60);

/// 🔴 **THE WATCHDOG'S IN-WINDOW POLL CEILING — the cadence BEFORE the first fix, and unchanged.**
///
/// While the first-fix window is still open the watchdog must notice a stop promptly, and it cannot
/// wait on the stop channel directly because it also has to watch the clock. So it naps for the
/// smaller of what remains of the window and this ceiling, waking at least this often to re-check
/// the stop channel and the deadline. Five milliseconds is small enough that a stop is translated
/// almost immediately and large enough that the poll is not itself a spin.
pub const WATCHDOG_POLL_NAP: StdDuration = StdDuration::from_millis(5);

/// 🔴 **THE WATCHDOG'S POST-FIX NAP — once a fix has landed the deadline is MOOT, not merely missed.**
///
/// After the first ACCEPTED fix the timeout arm is suppressed for the connection's life (see
/// [`FIRST_FIX_TIMEOUT`]: later silence is not a failure), so the watchdog has exactly one duty
/// left — translating a real stop into the attempt's channel. Nothing about that duty is
/// deadline-shaped, so it naps at [`PUMP_POLL`]'s cadence rather than the in-window 5 ms. The point
/// is that it MUST be a real, non-zero nap: the bug this replaces computed `(deadline - now)`,
/// which saturates to zero once the deadline passes, and `sleep(ZERO)` does not sleep — so the
/// "stood down" watchdog spun at 100 % of a core for the whole life of a healthy connection.
pub const WATCHDOG_IDLE_NAP: StdDuration = StdDuration::from_millis(50);

/// 🔴 **LOCATION-5's BACKOFF SCHEDULE, AS DATA RATHER THAN AS CONTROL FLOW.**
///
/// The requirement names it — "5 s → 30 min, exponentially" — and the two numbers live here once
/// so a test can inject 20 ms/160 ms and still exercise the REAL loop rather than a copy of it.
/// The attempt loop in [`geoclue::serve_with`] reads only this struct and the stop sender; nothing
/// in it knows what the production delays are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackoffSchedule {
    /// The delay after the FIRST failure — `next_delay(0)`.
    pub initial: StdDuration,
    /// The ceiling every attempt's delay saturates at.
    pub cap: StdDuration,
    /// The per-attempt multiplier.
    pub factor: u32,
}

impl BackoffSchedule {
    /// 🔴 **LOCATION-5's VERBATIM NUMBERS: 5 s initial, 30 min cap, doubling.**
    pub const DEFAULT: BackoffSchedule = BackoffSchedule {
        initial: StdDuration::from_secs(5),
        cap: StdDuration::from_secs(30 * 60),
        factor: 2,
    };

    /// The delay after attempt number `attempt` (0 = the first failure).
    ///
    /// 🔴 **`min(cap)` IS APPLIED UNCONDITIONALLY, INCLUDING WHEN `cap < initial`.** A schedule
    /// configured smaller than its own first delay returns exactly `cap` for every attempt — never
    /// `initial`, which would silently exceed the cap the caller asked for.
    ///
    /// 🔴 **BINARY EXPONENTIATION, NOT `attempt` MULTIPLICATIONS — and that was measured, not
    /// assumed.** The obvious loop (`for _ in 0..attempt`) makes `next_delay(u32::MAX)` four
    /// billion iterations: a pure test that probes the saturation arm took **111.91 seconds**, which
    /// is a test that would be "optimised" by deleting the probe. Squaring through the BITS of
    /// `attempt` is at most 32 multiplications for any input, and the squaring saturates just as
    /// the multiplication does, so the result is identical and the absurd input is answerable in
    /// microseconds.
    #[must_use]
    pub fn next_delay(&self, attempt: u32) -> StdDuration {
        let mut delay = self.initial;
        let mut factor = self.factor;
        let mut remaining = attempt;
        while remaining > 0 {
            if remaining & 1 == 1 {
                delay = delay.saturating_mul(factor);
            }
            remaining >>= 1;
            // Squaring the factor rather than doubling it: once either saturates, the clamp below
            // reduces the product to `cap`, so precision beyond saturation is irrelevant.
            factor = factor.saturating_mul(factor);
        }
        delay.min(self.cap)
    }
}

/// 🔴 D3's WHOLE HAND-OFF IN ONE EXPRESSION. Returns whether the path was ACCEPTED.
///
/// 🔴 **`try_send`, AND THAT IS LOAD-BEARING.** A full queue returns `false` here and the caller
/// counts the drop; it **NEVER blocks**. The alternative — `send` — would block the signal arm until
/// the reader caught up, which is a stall of the D-Bus dispatch loop for every client on the bus,
/// and a worse outage than the one missing fix the drop represents.
pub fn offer_path(tx: &SyncSender<String>, path: &str) -> bool {
    tx.try_send(path.to_owned()).is_ok()
}

/// 🔴 **THE REAL PARK LOOP — D4.** This is the function `pump_returns_when_its_stop_sender_drops`
/// calls, deliberately: Phase 4's `M100` survived because nothing exercised the real stop path, and a
/// test against a reimplementation of a loop proves only that the reimplementation works.
///
/// `poll` is a **PARAMETER, not a constant**, so a test supplies its own estimator and derives its own
/// ceiling from it. That is what lets the stop-latency threshold be a function of the estimator
/// rather than a constant picked after seeing a run — the difference between a real bound and a
/// number that happens to be large.
///
/// 🔴 **`stop_rx` IS BORROWED, AND 05-02's RETRY LOOP IS WHY.** The loop re-runs the pump once per
/// acquisition attempt, and a `Receiver` is not `Clone` — taking it by value would hand the channel
/// away on the first attempt and leave every later one with no stop signal at all. `try_recv` and
/// `recv_timeout` both take `&self`, so the borrow costs nothing and lets the caller keep examining
/// the channel after the pump returns (which is how the loop tells a real stop from its own
/// watchdog's teardown). `path_rx` is still taken by value: it is consumed, exactly as before.
///
/// 🔴 **A STOP IS THE STOP SENDER BEING DROPPED — WHICH IS WHY BOTH DISCONNECTED ARMS MATTER.**
/// `src/daemon.rs`'s own secondary thread stops on `while rx.recv().is_ok() {}` (`daemon.rs:660`),
/// and the caller drops the sender before joining — a stop is not a message anyone has to remember to
/// send. Accepting only `try_recv().is_ok()` would therefore stop the pump on a message sent *while
/// the thread was being spawned* and on nothing else, leaving `drop(stop) → join()` — the exact
/// discipline this whole design exists to make safe — unable to return. So both halves are honoured:
/// a delivered stop message, **and** a disconnected channel.
pub fn pump(
    path_rx: Receiver<String>,
    stop_rx: &Receiver<String>,
    poll: StdDuration,
    mut read_fix: impl FnMut(&str) -> Result<Option<Fix>, String>,
    mut on_fix: impl FnMut(Fix),
) -> PumpReport {
    let mut report = PumpReport::default();
    loop {
        // STEP 1 — THE STOP CHECK, FIRST AND EVERY ITERATION, and it is non-blocking.
        //
        // Two reasons, both load-bearing. It runs before the wait so a shutdown that arrived while
        // this thread was being spawned is not missed; and it runs AGAIN on every iteration, so
        // stop latency is bounded by one `poll` — which is precisely what makes `drop(stop_sender)`
        // followed by `join()` unable to hang. A check placed only before the wait would leave the
        // thread parked forever on an empty queue.
        //
        // ⚠️ `TryRecvError`, NOT `RecvTimeoutError` — `try_recv` reports its own error type. And
        // `Disconnected` is the arm that makes the drop discipline work; `Empty` is the only arm that
        // falls through to the wait.
        match stop_rx.try_recv() {
            Ok(_) => return report,
            Err(TryRecvError::Disconnected) => return report,
            Err(TryRecvError::Empty) => {}
        }

        // STEP 2 — ONE PATH, or one poll period of patience.
        match path_rx.recv_timeout(poll) {
            Ok(path) => match read_fix(&path) {
                // A real fix. Counted and handed on.
                Ok(Some(fix)) => {
                    report.fixes += 1;
                    on_fix(fix);
                }
                // 🔴 LOCATION-3: `/` means "no fix yet". It is NOT an error, it is not a read
                // failure, and it must never be treated as one — a thread that counted it as a
                // failure would look broken on a machine where GeoClue has simply not answered yet.
                Ok(None) => report.no_fix += 1,
                // One unreadable path must not end the thread: the next signal may be perfectly
                // readable, and a daemon that stops listening after one bad path is worse than one
                // that reports the path as unreadable.
                Err(_) => report.read_failures += 1,
            },
            Err(RecvTimeoutError::Timeout) => {}
            // Every sender is gone, so no further path can ever arrive. Returning is the only honest
            // outcome; looping would spin at `poll` intervals for the life of the process.
            Err(RecvTimeoutError::Disconnected) => return report,
        }
    }
}

// ---------------------------------------------------------------------------
// D1 — the thread itself
// ---------------------------------------------------------------------------

/// D1's third named thread. One spawn; returns the stop sender and the handle so the caller
/// **drops the sender BEFORE joining**.
///
/// 🔴 **THE BODY ORDER IS THE SAME ONE `daemon::start_secondary_thread` USES, AND FOR THE SAME
/// REASONS: STOP CHECK, THEN CONNECT, THEN PARK.** A shutdown that arrives while the thread is being
/// spawned must not be missed, so the check is first and non-blocking.
///
/// 🔴 **`gate_config` IS SAMPLED ONCE, BY THE CALLER, AND NEVER RE-READ ON THIS THREAD.** The two
/// numbers are LOCATION-4's thresholds — `(max_accuracy_m, max_jump_m)` in metres — resolved at
/// startup and handed across the thread boundary as a plain pair, exactly as the offset is. That
/// is deliberate: thread 3 must not read configuration after hand-off, because a threshold that
/// changed under a running gate would move the jump reference mid-flight and nothing downstream
/// could tell. Re-resolving them means editing one call site in [`crate::daemon`], not a re-read
/// here.
///
/// ⚠️ **UNLIT, WITH THE TRANSPORT HALF GATED — and that is deliberate.** `src/daemon.rs`'s
/// `run_code` is ungated, so a `#[cfg]`-gated spawn would force a `cfg` pair into the event-loop
/// wiring, and `daemon::start_secondary_thread` sets the precedent this mirrors: an ungated function
/// whose body compiles away to a park on a build with no bus support. Both arms park on the same
/// stop sender, so `drop(stop)` → `join()` is bounded in either.
pub fn spawn_location_thread(
    inward: ChannelSender<CoreMsg>,
    offset: chrono::FixedOffset,
    gate_config: (f64, f64),
) -> (Sender<String>, std::thread::JoinHandle<()>) {
    let (stop_tx, stop_rx): (Sender<String>, Receiver<String>) = std::sync::mpsc::channel();
    let handle = std::thread::Builder::new()
        .name(LOCATION_THREAD_NAME.to_string())
        .spawn(move || {
            #[cfg(feature = "dbus")]
            geoclue::serve(inward, offset, gate_config, stop_rx);
            // 🔴 The no-D-Bus build carries no bus at all: the parameters are consumed and the thread
            // parks exactly as it would if the acquisition had failed, so the stop discipline is
            // identical and an unused parameter is not an error under `-D warnings`.
            //
            // ⚠️ It calls THE SAME `park`, not a private `while … recv()` copy. Two reasons, and both
            // load-bearing: the two arms then share one definition of "park until the stop sender
            // drops", so they cannot drift; and `park` would otherwise be **unused in this
            // configuration**, which is a `-D warnings` failure waiting for whoever gates the
            // no-D-Bus closure last.
            #[cfg(not(feature = "dbus"))]
            {
                let _ = (inward, offset, gate_config);
                park(&stop_rx);
            }
        })
        .expect("spawn the named location thread");
    (stop_tx, handle)
}

/// 🔴 **PARK UNTIL THE STOP SENDER DROPS.** Used by the no-D-Bus half of
/// [`spawn_location_thread`], so the thread's lifetime is uniformly bounded by the stop sender in
/// every configuration. A failure that returned immediately would make `join()` timing depend on
/// whether the bus happened to be up, which is the kind of conditional hang this whole design is
/// arranged to avoid.
///
/// ⚠️ **GATED, AND THE GATE IS THE POINT.** The `dbus` half does NOT park on failure: since 05-02 a
/// denied or absent provider RETRIES on LOCATION-5's backoff schedule, because parking would leave
/// the daemon without a location for the process's whole life on a machine whose geoclue agent came
/// up a minute late. The no-bus BUILD keeps parking because there is no bus to retry against — and
/// retrying there would be a busy loop. Gating the fn to that build keeps it from being dead code in
/// the build that does not call it, which is the `-D warnings` failure the spawn's own note warns
/// about.
#[cfg(not(feature = "dbus"))]
fn park(stop_rx: &Receiver<String>) {
    while stop_rx.recv().is_ok() {}
}

// ---------------------------------------------------------------------------
// `#[cfg(feature = "dbus")]` — the client half
// ---------------------------------------------------------------------------

#[cfg(feature = "dbus")]
mod geoclue {
    use super::{
        BackoffSchedule, FIRST_FIX_TIMEOUT, Fix, Gate, GateVerdict, PATH_QUEUE_CAPACITY, PUMP_POLL,
        PumpReport, WATCHDOG_IDLE_NAP, WATCHDOG_POLL_NAP, accept_and_cache, geoclue_bus_address,
        offer_path, pump,
    };
    use crate::daemon::CoreMsg;
    use calloop::channel::Sender as ChannelSender;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{
        Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, channel, sync_channel,
    };
    use std::time::{Duration as StdDuration, Instant};
    use zbus::blocking::Connection;
    use zbus::names::InterfaceName;
    use zbus::proxy;
    use zbus::zvariant::{OwnedObjectPath, Value};

    // ── The two proxies ────────────────────────────────────────────────────────────────

    /// 🔴 **`gen_async` IS LEFT AT ITS DEFAULT AND THAT IS LOAD-BEARING.** With `gen_async = false`
    /// the blocking proxy is named `GeoClueManagerProxy` (`zbus_macros-5.19.0/src/proxy.rs:105`)
    /// but `#[zbus(object = …)]` looks for `GeoClueClientProxyBlocking` (`proxy.rs:520`), which
    /// would not exist — a COMPILE failure, not a warning. Do not set `gen_async`, and do not "fix"
    /// the breakage with `blocking_object`.
    ///
    /// 🔴 **`object` INHERITS THE CONNECTION (`builder(&self.0.connection())`, `proxy.rs:618`) BUT
    /// NOT THE DESTINATION ON A METHOD** — compare the property path, which also emits
    /// `.destination(…)` (`proxy.rs:791-797`). Harmless while both proxies carry the same
    /// `default_service` and `.destination(…)` is never overridden on the Manager; do not "tidy"
    /// that, and do not override the destination.
    #[proxy(
        interface = "org.freedesktop.GeoClue2.Manager",
        default_service = "org.freedesktop.GeoClue2",
        default_path = "/org/freedesktop/GeoClue2/Manager"
    )]
    pub trait GeoClueManager {
        /// 🔴 F1: GeoClue2 creates on first call from a peer and returns the SAME client
        /// thereafter. `CreateClient()` would make a new one every time and is wrong here.
        ///
        /// The trait method spells the WIRE form (`OwnedObjectPath`); the macro rewrites the return
        /// type to the client proxy built at the returned path (`proxy.rs:612-645`).
        #[zbus(object = "GeoClueClient")]
        fn get_client(&self) -> zbus::Result<OwnedObjectPath>;
    }

    /// The client, at whatever path `GetClient()` returned.
    ///
    /// 🔴 **NO `default_path`, and that is intentional.** The path is the method's return, and
    /// `build()` fails with `Error::MissingParameter("path")` (`zbus-5.19.0/src/proxy/builder.rs:
    /// 100`) without one — which is why only the builder is ever used for this trait and `new()`
    /// never is.
    ///
    /// Wire property names are the PascalCase of the Rust method
    /// (`src/control/mod.rs:347-356` records the `override_state` → `OverrideState` counterexample).
    /// All six GeoClue2 names here are the plain PascalCase, so no `name = "…"` override is needed —
    /// and the fixture's introspection assertion is what keeps that true.
    #[proxy(
        interface = "org.freedesktop.GeoClue2.Client",
        default_service = "org.freedesktop.GeoClue2"
    )]
    pub trait GeoClueClient {
        #[zbus(property)]
        fn desktop_id(&self) -> zbus::Result<String>;
        #[zbus(property)]
        fn set_desktop_id(&self, value: &str) -> zbus::Result<()>;
        #[zbus(property)]
        fn requested_accuracy_level(&self) -> zbus::Result<u32>;
        #[zbus(property)]
        fn set_requested_accuracy_level(&self, value: u32) -> zbus::Result<()>;
        #[zbus(property)]
        fn distance_threshold(&self) -> zbus::Result<u32>;
        #[zbus(property)]
        fn set_distance_threshold(&self, value: u32) -> zbus::Result<()>;
        #[zbus(property)]
        fn time_threshold(&self) -> zbus::Result<u32>;
        #[zbus(property)]
        fn set_time_threshold(&self, value: u32) -> zbus::Result<()>;
        #[zbus(property)]
        fn location(&self) -> zbus::Result<OwnedObjectPath>;
        #[zbus(property)]
        fn active(&self) -> zbus::Result<bool>;

        fn start(&self) -> zbus::Result<()>;
        fn stop(&self) -> zbus::Result<()>;

        /// 🔴 **THE PARAMETER NAMES BECOME THE ARG-STRUCT FIELDS** (`zbus_macros-5.19.0/src/proxy.rs:
        /// 1117-1142`), which is why they are `old` and `new` rather than positional — but they are
        /// **fields, not methods**, so the receiver closure reads `args.new`, not `args.new()`.
        ///
        /// 🔴 **THE WIRE FORM IS `oo` — TWO OBJECT PATHS AND NOTHING ELSE.** GeoClue2 does NOT put
        /// coordinates in this signal: `Latitude`, `Longitude`, `Accuracy` and `Timestamp` are
        /// properties of the two `org.freedesktop.GeoClue2.Location` objects the paths name, which is
        /// why the receiver posts a **path** and the reader reads the object. RESEARCH's `oo` claim is
        /// corroborated by GeoClue's own reference manual
        /// (`LocationUpdated (o old, o new)`), not merely asserted.
        ///
        /// ⚠️ `OwnedObjectPath`, not `ObjectPath<'_>`: the args struct is generic over `'s`, so an
        /// owned path keeps it `'static` and needs no lifetime plumbing in the receiver closure.
        #[zbus(signal)]
        fn location_updated(&self, old: OwnedObjectPath, new: OwnedObjectPath) -> zbus::Result<()>;
    }

    /// 🔴 **THE MANAGER IS SERVED ON THE SYSTEM BUS, THE CLIENT ON WHATEVER PATH IT RETURNS.** No
    /// `NewClient(desktop_id)` exists in GeoClue2 and none is invented here.
    pub const CLIENT_INTERFACE: &str = "org.freedesktop.GeoClue2.Client";
    pub const LOCATION_INTERFACE: &str = "org.freedesktop.GeoClue2.Location";

    /// 🔴 **THE BUS NAME GeoClue2 IS SERVED ON — AND IT IS ALSO EVERY `Properties` PROXY'S
    /// DESTINATION.**
    ///
    /// 🔴 **`zbus::blocking::fdo::PropertiesProxy` CARRIES NO `default_service`, AND `build()`
    /// REQUIRES A DESTINATION.** `zbus-5.19.0/src/fdo/properties.rs:16-19` declares the standard
    /// interface's proxy as `proxy(visibility = "pub")` and nothing else — no `default_service`, no
    /// `default_path` — while `ProxyBuilder::build_internal` *hard-fails* without one
    /// (`zbus-5.19.0/src/proxy/builder.rs:95-99`:
    /// `self.destination.ok_or(Error::MissingParameter("destination"))?`). So
    /// `PropertiesProxy::builder(conn).path(p).build()` returns
    /// `MissingParameter("destination")` **every time**, on a real bus, with no compile error and no
    /// warning.
    ///
    /// ⚠️ **THIS WAS A LIVE BUG IN BOTH HALVES, AND ONLY A REAL BUS FOUND IT.** `acquire_and_start`
    /// and `read_location` both built this proxy without a destination, so acquisition failed at the
    /// first `Properties.Set` with `AcquireError::GetClient("Parameter \`destination\` was not
    /// specified but it is required")`. Because every bus-side failure in `serve` is advisory
    /// (LOCATION-5), the daemon did not crash — it printed one line and parked, so the whole location
    /// feature was DEAD while every compile-time and unit-level gate stayed green. That is why this
    /// constant exists rather than a repeated literal: it is the single spelling both call sites must
    /// supply, and `tests/location_geoclue.rs` asserts it against the interface names beside it.
    pub const SERVICE: &str = "org.freedesktop.GeoClue2";

    /// 🔴 F1: `DesktopId`'s value is a PROPERTY VALUE, not a method argument. It is the variant
    /// WITHOUT a `.desktop` suffix, because GeoClue matches it against the installed desktop file's
    /// basename.
    pub const DESKTOP_ID: &str = "org.meredian.Meredian";

    /// 🔴 PD-6: this is a CATEGORY, not a radius in metres. GeoClue2's enum is `0 = City`,
    /// `1 = Neighborhood`, `2 = Street`, `3 = Exact`. F2's correction, in code.
    pub const REQUESTED_ACCURACY_LEVEL: u32 = 1;

    /// 🔴 `0` IS A DELIBERATE CHOICE, NOT AN OVERSIGHT. Zero metres means "report every fix", which
    /// is what a scheduler wants — it re-evaluates cheaply and the sanity gates downstream are what
    /// decide whether a fix is usable.
    pub const DISTANCE_THRESHOLD_M: u32 = 0;

    /// 🔴 `0` SECONDS IS THE SAME DELIBERATE CHOICE: report every fix rather than one per interval.
    pub const TIME_THRESHOLD_S: u32 = 0;

    /// The four property NAMES, as constants rather than literals at four call sites.
    ///
    /// 🔴 A property name spelled twice is a second thing to change when GeoClue2 renames it, and
    /// the journal in the fixture asserts these exact spellings — so a divergence cannot be a quiet
    /// one.
    pub const DESKTOP_ID_PROPERTY: &str = "DesktopId";
    pub const REQUESTED_ACCURACY_LEVEL_PROPERTY: &str = "RequestedAccuracyLevel";
    pub const DISTANCE_THRESHOLD_PROPERTY: &str = "DistanceThreshold";
    pub const TIME_THRESHOLD_PROPERTY: &str = "TimeThreshold";

    /// 🔴 F4 / D5: **TWO DISTINGUISHABLE CONDITIONS, NEVER DIAGNOSED FROM A MISSING SIGNAL.** A
    /// `Start()` error is reported with the error's OWN words, because GeoClue2's `AccessDenied`
    /// carries the agent's explanation and that string is the only place it exists. "Started, no fix
    /// yet" is **not** an `Err` from here: it is a `Fix`-less success whose `Location` is `/`.
    #[derive(Debug, PartialEq)]
    pub enum AcquireError {
        GetClient(String),
        SetProperty {
            property: &'static str,
            detail: String,
        },
        Subscribe(String),
        StartDenied(String),
    }

    /// 🔴 D5 / F4's other half is a SUCCESSFUL start. A successful acquisition carrying no fix is
    /// `Acquired`, not `AcquireError::StartDenied`.
    pub struct Acquired<'p> {
        pub client: GeoClueClientProxyBlocking<'p>,
        /// 🔴 **THE GENERATED ITERATOR, NOT A BARE `SignalIterator`.** The plan's sketch says
        /// `zbus::blocking::proxy::SignalIterator<'p>`, but the `#[zbus(signal)]` declaration makes the
        /// macro emit a typed newtype — `LocationUpdatedIterator`, whose `Item` is `LocationUpdated` and
        /// which carries the `.args()` accessor the receiver closure is written against
        /// (`zbus_macros-5.19.0/src/proxy.rs:1177-1183, 1235-1256`). A bare `SignalIterator`
        /// would yield a raw `Message` and would have no `.args()` at all. ⚠️ The newtype takes **NO**
        /// lifetime of its own — the `SignalIterator<'static>` it wraps is what is pinned, and
        /// `proxy.rs:1237` declares the struct with no generic parameter at all.
        pub updates: LocationUpdatedIterator,
    }

    /// D7's connect. The override bus if one is named, else **the system bus** — and there is no
    /// session fallback, for the reason [`geoclue_bus_address`](super::geoclue_bus_address) gives.
    pub fn connect() -> zbus::Result<Connection> {
        match geoclue_bus_address() {
            // 🔴 `&str`, NOT `String`: `ProxyBuilder::address` wants `A: TryInto<Address>`, and
            // `Address` implements `TryFrom<&str>` and `From<Transport>` but NOT `From<String>`
            // (`zbus-5.19.0/src/address/mod.rs:174-182`). The borrow also keeps `geoclue_bus_address`
            // free of an allocation on the common override path.
            Some(addr) => zbus::blocking::connection::Builder::address(addr.as_str())?.build(),
            None => zbus::blocking::connection::Builder::system()?.build(),
        }
    }

    /// 🔴 **THE SETTLED SEQUENCE, ONE FUNCTION BODY (PD-3).** The order IS LOCATION-1's, and putting
    /// it in one body is what makes that order a checkable fact rather than a claim about two
    /// functions: ordering across two bodies is not a byte offset.
    ///
    /// 1. `GetClient` — the client proxy, on the SAME connection (`#[zbus(object)]` inherits it).
    /// 2. One `Properties` proxy, from the SAME connection, at the client's path.
    /// 3. Four `Properties.Set` calls, in LOCATION-1's order: `DesktopId`,
    ///    `RequestedAccuracyLevel`, `DistanceThreshold`, `TimeThreshold`.
    /// 4. `receive_location_updated` — **before** `Start`, because `receive_signal` performs
    ///    `conn.add_match(…)` synchronously (`zbus-5.19.0/src/proxy/mod.rs:1156` →
    ///    `message_stream.rs:134`) and a signal emitted between `Start()` and that round trip is
    ///    DROPPED by the bus: there is nowhere for it to queue. This order also satisfies a
    ///    prerequisite for free — for a well-known destination `receive_signal` first does a
    ///    `GetNameOwner` (`blocking/proxy/mod.rs:281-283`), which succeeds precisely because
    ///    `GetClient()` already answered.
    /// 5. `Start`, with its `Result` **INSPECTED**.
    pub fn acquire_and_start<'p>(conn: &'p Connection) -> Result<Acquired<'p>, AcquireError> {
        let manager = GeoClueManagerProxyBlocking::builder(conn)
            .build()
            .map_err(|e| AcquireError::GetClient(e.to_string()))?;
        let client = manager
            .get_client()
            .map_err(|e| AcquireError::GetClient(e.to_string()))?;

        // 🔴 THE SAME CONNECTION, not a second one. `builder` takes `&Connection` and this is that
        // connection; nothing below re-derives it.
        let client_iface =
            InterfaceName::try_from(CLIENT_INTERFACE).map_err(|e| AcquireError::SetProperty {
                property: "InterfaceName",
                detail: e.to_string(),
            })?;

        // 🔴 **THE PATH IS COPIED OUT BEFORE THE PROXY IS BUILT, AND THAT IS LOAD-BEARING.** Reading
        // `client.0.path().as_str()` inline keeps a borrow of `client` alive inside `props`, and
        // `props` lives until the end of this function — so `client` could not then be moved into
        // the returned `Acquired` (E0505). The `OwnedObjectPath` ends the borrow at the semicolon.
        //
        // 🔴 `client.0` — the blocking proxy is a TUPLE NEWTYPE over the async proxy
        // (`zbus_macros-5.19.0/src/proxy.rs:398`) and the blocking half exposes `connection()`,
        // `destination()` and `interface()` but **NOT** `path()`
        // (`zbus-5.19.0/src/blocking/proxy/mod.rs:135-156`), so the object path is reached through
        // the inner proxy. `ObjectPath<'p> → OwnedObjectPath` is the widening step
        // (`zvariant-5.15.0/src/object_path.rs:312`).
        let client_path: OwnedObjectPath = client.0.path().clone().into();

        let props = zbus::blocking::fdo::PropertiesProxy::builder(conn)
            // 🔴 `.destination(..)` IS LOAD-BEARING — see `SERVICE`. Without it `build()` fails with
            // `MissingParameter("destination")` and the acquisition dies at the first `Set`.
            .destination(SERVICE)
            .map_err(|e| AcquireError::GetClient(e.to_string()))?
            .path(client_path)
            .map_err(|e| AcquireError::GetClient(e.to_string()))?
            .build()
            .map_err(|e| AcquireError::GetClient(e.to_string()))?;

        // 🔴 F1 IS THIS LINE: `DesktopId` is a PROPERTY, written after `GetClient`, not an argument
        // to a constructor that does not exist.
        set_one(
            &props,
            &client_iface,
            DESKTOP_ID_PROPERTY,
            Value::from(DESKTOP_ID),
        )?;
        set_one(
            &props,
            &client_iface,
            REQUESTED_ACCURACY_LEVEL_PROPERTY,
            Value::from(REQUESTED_ACCURACY_LEVEL),
        )?;
        set_one(
            &props,
            &client_iface,
            DISTANCE_THRESHOLD_PROPERTY,
            Value::from(DISTANCE_THRESHOLD_M),
        )?;
        set_one(
            &props,
            &client_iface,
            TIME_THRESHOLD_PROPERTY,
            Value::from(TIME_THRESHOLD_S),
        )?;

        // 🔴 BEFORE `Start` — see the doc comment above for the mechanism.
        let updates = client
            .receive_location_updated()
            .map_err(|e| AcquireError::Subscribe(e.to_string()))?;

        client.start().map_err(classify_start_error)?;

        Ok(Acquired { client, updates })
    }

    /// One `Properties.Set`, mapped to a `SetProperty` that NAMES the property — so a failure says
    /// WHICH one failed, rather than collapsing four possible causes into one string.
    fn set_one(
        props: &zbus::blocking::fdo::PropertiesProxy<'_>,
        iface: &InterfaceName<'_>,
        property: &'static str,
        value: Value<'_>,
    ) -> Result<(), AcquireError> {
        props
            .set(iface.clone(), property, value)
            .map_err(|e| AcquireError::SetProperty {
                property,
                detail: e.to_string(),
            })
    }

    /// 🔴 **D5: THE ERROR'S OWN WORDS ARE THE DIAGNOSIS.** GeoClue2's `AccessDenied` carries the
    /// agent's explanation (`'meredian' disallowed, no agent for UID 1001`) and it is the ONLY place
    /// that explanation exists; discarding it turns an actionable error into "something went wrong".
    ///
    /// `zbus::Error::MethodError(OwnedErrorName, Option<String>, Message)`
    /// (`zbus-5.19.0/src/error.rs:40`) is the shape, so a missing message gets a visibly DIFFERENT
    /// form rather than being flattened onto the same text.
    fn classify_start_error(err: zbus::Error) -> AcquireError {
        let words = match &err {
            zbus::Error::MethodError(name, Some(msg), _) => format!("{name}: {msg}"),
            zbus::Error::MethodError(name, None, msg) => format!("{name}: <no message> {msg:?}"),
            other => format!("{other}"),
        };
        AcquireError::StartDenied(words)
    }

    /// 🔴 **LOCATION-3, AND THE FUNCTION'S WHOLE SHAPE IS THE REQUIREMENT.**
    ///
    /// `Ok(None)` ⇔ the path is `/` ⇔ "no fix yet" — and the function returns **before any read is
    /// attempted**, so nothing is parsed from a path that does not exist. Every other path is read
    /// through `Properties.GetAll` on the SAME connection, and the four fields are extracted through
    /// their D-Bus types rather than stringly.
    pub fn read_location(conn: &Connection, new_path: &str) -> Result<Option<Fix>, String> {
        if new_path == "/" {
            return Ok(None);
        }
        let iface = InterfaceName::try_from(LOCATION_INTERFACE).map_err(|e| e.to_string())?;
        // 🔴 `ProxyBuilder::path` wants `TryInto<ObjectPath<'static>>` (`zbus-5.19.0/src/proxy/
        // builder.rs:60`). A `&str` here is NOT `'static`, and the only `From<&ObjectPath<'o>>`
        // impl (`zvariant-5.15.0/src/object_path.rs:172`) preserves `'o` rather than widening it, so
        // the borrowed object path cannot be passed either. `OwnedObjectPath` → `ObjectPath<'static>`
        // (`object_path.rs:294`) is the route that does widen, and it is where the validation error
        // belongs anyway.
        let owned = OwnedObjectPath::try_from(new_path).map_err(|e| e.to_string())?;
        let props = zbus::blocking::fdo::PropertiesProxy::builder(conn)
            // 🔴 `.destination(..)` IS LOAD-BEARING HERE TOO — see `SERVICE`. Its absence is why a
            // real-bus run found this: every read failed the same way every write did.
            .destination(SERVICE)
            .map_err(|e| e.to_string())?
            .path(owned)
            .map_err(|e| e.to_string())?
            .build()
            .map_err(|e| e.to_string())?;
        let all = props.get_all(iface).map_err(|e| e.to_string())?;
        Ok(Some(Fix {
            lat: double_field(&all, "Latitude")?,
            lon: double_field(&all, "Longitude")?,
            accuracy_m: double_field(&all, "Accuracy")?,
            timestamp: timestamp_field(&all, "Timestamp")?,
        }))
    }

    /// One `d` out of the `GetAll` map. 🔴 Typed through the `OwnedValue`'s D-Bus type, NOT
    /// stringly — RESEARCH's Don't-Hand-Roll table names this. A missing key is an `Err` naming the
    /// key, because 05-02 turns it into a diagnostic and a diagnostic that cannot say which field
    /// is missing is not one.
    fn double_field(
        all: &std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        key: &str,
    ) -> Result<f64, String> {
        let raw = all
            .get(key)
            .ok_or_else(|| format!("the location object has no `{key}` property"))?;
        f64::try_from(raw).map_err(|e| format!("`{key}` is not a double: {e}"))
    }

    /// `tt` is a D-Bus STRUCT of two int64 — seconds since the epoch, then microseconds. Read as a
    /// `Structure` and then as the typed pair, never as text.
    fn timestamp_field(
        all: &std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        key: &str,
    ) -> Result<(u64, u64), String> {
        let raw = all
            .get(key)
            .ok_or_else(|| format!("the location object has no `{key}` property"))?;
        // 🔴 **DIRECTLY FROM THE `OwnedValue` — NOT VIA A `Structure`.** `zvariant` implements
        // `TryFrom<OwnedValue>` for tuples (`zvariant-5.15.0/src/structure.rs:366-368`), which is the
        // typed route and checks both the `(tt)` signature and each field's `t`. There is deliberately
        // **no** `Structure` intermediate: `Structure<'_>: TryFrom<&OwnedValue>` does not exist (only
        // `TryFrom<&Value>` at `structure.rs:340`), so reaching for it is a compile error, and the
        // hand-rolled "read field 0 and field 1" alternative is exactly the stringly-adjacent
        // extraction RESEARCH's Don't-Hand-Roll table warns against.
        <(u64, u64)>::try_from(raw.clone())
            .map_err(|e| format!("`{key}` is not a `(tt)` pair of uint64: {e}"))
    }

    /// 🔴 **THE WHOLE LOCATION THREAD, AND THE STOP PATH IS ITS FIRST STEP.** Separated from
    /// [`spawn_location_thread`](super::spawn_location_thread) so the live-bus witnesses can drive
    /// the REAL assembly — the receiver, the bounded queue, the reader and the drop count — against
    /// a private bus without mutating the process environment.
    ///
    /// Step order is `start_secondary_thread`'s, for its reasons: **stop check, then connect, then
    /// acquire.** Every failure past the stop check is ADVISORY — it prints, then retries on
    /// LOCATION-5's schedule, because GeoClue is advisory and a machine with no geoclue, no agent
    /// and no bus must still dim on time.
    ///
    /// ⚠️ This is the PRODUCTION entry point and it owns the stderr report. The reasoning — the
    /// gate, the counters, the attempt loop — lives in [`serve_with`], which takes the seams a test
    /// needs (an injectable connection factory, backoff schedule, first-fix window and log line)
    /// and RETURNS what it counted instead of printing it.
    pub fn serve(
        inward: ChannelSender<CoreMsg>,
        offset: chrono::FixedOffset,
        gate_config: (f64, f64),
        stop_rx: Receiver<String>,
    ) {
        // 🔴 RESOLVED HERE, ONCE, ON THE PRODUCTION PATH — and nowhere else. `serve_with` takes
        // the path as a seam (see `ServeSeams::cache_path`), so the production resolution sits
        // in this one function beside the other production defaults, and a witness injects a
        // tempdir instead of reaching for the environment.
        let cache_path = crate::privacy::location_cache::cache_path();
        match serve_with(
            inward,
            offset,
            gate_config,
            stop_rx,
            connect,
            ServeSeams {
                schedule: BackoffSchedule::DEFAULT,
                first_fix_timeout: FIRST_FIX_TIMEOUT,
                log: &advisory_line,
                cache_path: &cache_path,
                watchdog_sleep: &|nap| std::thread::sleep(nap),
            },
        ) {
            // 05-01's behaviour on the advisory paths: the advisory itself already said why, and a
            // second line about a thread that never ran would be noise.
            ServeOutcome::NeverAcquired => {}
            ServeOutcome::Stopped(report) => {
                if report.pump.read_failures > 0 || report.pump.no_fix > 0 {
                    eprintln!(
                        "meredian: the location thread stopped after {} acquisition attempts, {} \
                         fixes ({} withheld by the sanity gates, {} retries silenced), {} 'no fix \
                         yet', {} dropped and {} unreadable paths",
                        report.attempts,
                        report.pump.fixes,
                        report.pump.rejected,
                        report.retries_silenced,
                        report.pump.no_fix,
                        report.pump.dropped,
                        report.pump.read_failures
                    );
                } else {
                    eprintln!(
                        "meredian: the location thread stopped after {} acquisition attempts, {} \
                         fixes ({} withheld by the sanity gates, {} retries silenced, {} paths \
                         dropped)",
                        report.attempts,
                        report.pump.fixes,
                        report.pump.rejected,
                        report.retries_silenced,
                        report.pump.dropped
                    );
                }
            }
        }
    }

    /// 🔴 **WHAT THE LOCATION THREAD DID WITH ITS LIFE, REPORTED ONCE WHEN IT RETURNS.**
    ///
    /// The distinction the enum exists for: a thread that never acquired a client has NOTHING to
    /// report — its advisory already said why — and a caller that printed a zero-filled summary for
    /// it would describe a run that never happened.
    #[derive(Debug, PartialEq)]
    pub enum ServeOutcome {
        /// Acquisition never succeeded — no bus, a denied or absent client — and the stop arrived
        /// before any pump ran. Nothing was ever read.
        NeverAcquired,
        /// The bounded queue and the pump ran at least once. Carries every count, INCLUDING the
        /// sanity gates' withheld fixes on [`PumpReport::rejected`].
        Stopped(ServeReport),
    }

    /// 🔴 **WHAT ENDED AN ATTEMPT, AS THE WATCHDOG SAW IT.**
    ///
    /// Three outcomes rather than two, and the third is the point: the pump can return because the
    /// caller stopped it, because the silence window expired, or because the BUS died under a
    /// healthy subscription. Collapsing the last two into "the connection ended" would retry a
    /// provider that was simply idle; collapsing the first into either would hang a shutdown or end
    /// the thread on a vanished provider. The watchdog is the only consumer of the real stop
    /// channel, so its reading is authoritative rather than inferred.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum WatchdogVerdict {
        /// A stop arrived — the caller's drop or message.
        Stopped,
        /// The first accepted fix landed, or the pump returned on its own: the window stood down.
        /// The pump returning in this state means the bus went away.
        StandDown,
        /// The first-fix window expired with nothing accepted.
        TimedOut,
    }

    /// 🔴 **THE THREE KNOBS A WITNESS INJECTS, GROUPED SO `serve_with` STAYS READABLE.**
    ///
    /// Grouped rather than positional because a live witness needs all three and mixing them into
    /// eight positional parameters makes a call site a test of the reader's memory: three of them
    /// are durations or closures, and two adjacent `StdDuration`s are exactly the pair a tired
    /// hand transposes. Production builds one with [`BackoffSchedule::DEFAULT`],
    /// [`FIRST_FIX_TIMEOUT`] and the stderr sink.
    ///
    /// ⚠️ `log` is a SHARED reference, not a `Box`: the sink is the caller's object, and a witness
    /// reads it back after the thread returns, which a boxed-and-forgotten closure could not do.
    #[derive(Clone, Copy)]
    pub struct ServeSeams<'a> {
        /// The backoff schedule every failure class sleeps on.
        pub schedule: BackoffSchedule,
        /// How long a started-but-silent client is given before its connection is torn down.
        pub first_fix_timeout: StdDuration,
        /// The advisory DETAIL sink — the capture point, so no witness scrapes stderr.
        pub log: &'a dyn Fn(&str),
        /// 🔴 **05-05's SEAM, AND IT CLOSES A HOLE 05-04 LEFT OPEN RATHER THAN OPENING A NEW ONE.**
        ///
        /// Where the tier-4 cache and the advisory record are written. [`serve`] resolves it once
        /// from the environment and nothing downstream re-reads it.
        ///
        /// ⚠️ **BEFORE THIS FIELD EXISTED, `serve_with` RESOLVED THE PATH ITSELF — SO EVERY WITNESS
        /// THAT DROVE IT WROTE TO THE REAL `$XDG_STATE_HOME/meredian/location.toml`.** On this host
        /// the directory does not exist, so the writes failed harmlessly and nothing noticed. On a
        /// machine where it DOES exist, a test that accepted a fix would have overwritten the
        /// operator's last-known location with a fixture's — and with 05-05's advisory record the
        /// DENIAL witnesses would have done the same, leaving `unavailable` on a machine whose
        /// geoclue is fine. A seam that only the new tests need is not the reason to add it; the
        /// reason is that the old ones should never have been able to reach the file.
        pub cache_path: &'a std::path::Path,
        /// 🔴 **THE WATCHDOG'S NAP, AND IT IS A SEAM BECAUSE THE BUG IT HOLDS FIXED IS *THE LOOP NOT
        /// SLEEPING AT ALL*.**
        ///
        /// The failure this seam makes observable is not "the watchdog slept too long" or "too
        /// briefly" in the ordinary sense — it is that past the deadline the loop's nap computed to
        /// zero and `sleep(ZERO)` returned instantly, turning a thread that should wake twice a
        /// second into a silent 100 %-of-a-core spin whose every symptom is invisible: no log line,
        /// no reconnect, a healthy location thread, and a burner visible only in `ps -L`. A test that
        /// wants to falsify that has to be able to READ the naps the loop actually took, which is
        /// exactly what this records.
        ///
        /// The production sink is `&|nap| std::thread::sleep(nap)`.
        pub watchdog_sleep: &'a (dyn Fn(StdDuration) + Sync),
    }

    /// 🔴 **ONE THREAD'S LIFE, ADDED UP.** The pump's counts, plus the attempt loop's own
    /// accounting — so the suppressed advisories LOCATION-5's warn-once rule elides are still
    /// observable in the end-of-thread line rather than being invisible.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ServeReport {
        /// What the pump counted, the gate's withheld fixes included.
        pub pump: PumpReport,
        /// Acquisition attempts made — **one connection each** (RESEARCH OQ-1).
        pub attempts: u32,
        /// Retries whose advisory the warn-once rule suppressed.
        pub retries_silenced: u32,
    }

    /// 🔴 **THE THREAD, WITH ITS SEAMS EXPOSED — and this is what the live-bus witnesses drive.**
    ///
    /// Every parameter beyond [`serve`]'s own exists so a test can observe the real assembly without
    /// touching the process environment or scraping stderr:
    ///
    /// - `connect_once` is the connection FACTORY, not a connection. It is called once per attempt,
    ///   which is RESEARCH OQ-1's "one connection per attempt": a wedged GeoClue connection is
    ///   discarded with its attempt rather than inherited by the next one. A test hands it a private
    ///   bus address's connection, which is also why this module never reads
    ///   [`GEOCLUE_BUS_ADDRESS_VAR`](super::GEOCLUE_BUS_ADDRESS_VAR) on a test's behalf — the env
    ///   var is a PRODUCTION override, and `set_var` on a thread-spawning test is unsound.
    /// - `seams` carries the three knobs: the backoff schedule, the first-fix window and the log
    ///   sink. Injected so a witness can prove the loop's SHAPE with 20 ms delays instead of waiting
    ///   five seconds for the first retry, and can COUNT advisories instead of scraping stderr.
    ///
    /// The attempt loop it runs is LOCATION-5 in full: both failure classes D5 names — an
    /// [`AcquireError`] (including a denied `Start()` and a `connect()` that could not reach a bus)
    /// and SILENCE (started, no accepted fix within the window) — go through the same schedule,
    /// warn once per failure run, and never take the daemon down.
    ///
    /// ⚠️ **THE TWO ATOMICS ARE ATTEMPT-SCOPED AND NEVER CROSS INTO THE LOOP.** `arrived` and
    /// `pump_done` are created per attempt, seen by that attempt's watchdog and its pump closure,
    /// and dropped with it — they are not shared state in the sense this module's doc rules out,
    /// which is about `src/daemon.rs` gaining interior mutability. The GATE, the withheld count and
    /// the warn-once flag all live on this thread's stack for the thread's whole life.
    pub fn serve_with(
        inward: ChannelSender<CoreMsg>,
        offset: chrono::FixedOffset,
        gate_config: (f64, f64),
        stop_rx: Receiver<String>,
        connect_once: impl Fn() -> zbus::Result<Connection>,
        seams: ServeSeams<'_>,
    ) -> ServeOutcome {
        // Shadowed once, so the body below reads as the field names the plan's sketch used.
        let ServeSeams {
            schedule,
            first_fix_timeout,
            log,
            cache_path,
            watchdog_sleep,
        } = seams;
        // 🔴 LOCATION-4's gate, owned for the THREAD'S LIFE — not per attempt. Its `last` reference
        // and ordering watermark survive a reconnect, which is the whole point: a re-acquired
        // provider must not be allowed to re-post a fix this thread has already judged, and a fresh
        // gate per attempt would let a restarting GeoClue replay its last fix forever.
        let mut gate = Gate::new(gate_config.0, gate_config.1);
        let mut withheld = 0usize;
        // 🔴 The warn-once state: set by a failure, CLEARED by the first accepted fix. Per failure
        // RUN, not per process — see `an_authorising_retry_clears_the_warned_flag`.
        let mut warned = false;
        // 🔴 LOCATION-6 tier 4's OWN warn-once flag, and it is NOT cleared by an accepted fix. An
        // accepted fix is exactly what tries to write the cache, so clearing it there would defeat
        // it: the advisory is about a filesystem that cannot take the write, and a read-only
        // `$XDG_STATE_HOME` does not become writable because a fix arrived. 05-03's mutation row
        // records the same shape on the 05-02 flag — here the flag is load-bearing from the first
        // fix onward, so there is no reachability gap to record.
        let mut cache_warned = false;
        // 🔴 RESOLVED ONCE, AT THREAD START, AND NEVER RE-READ. The path is configuration-shaped
        // (`$XDG_STATE_HOME` / `$HOME`), and thread 3 reads no configuration after hand-off for the
        // same reason the gate thresholds do not: a value that moved mid-run would write some fixes
        // to one place and the rest to another, and the reader at startup would have no way to tell.
        // 05-05 hands it in through `ServeSeams::cache_path` — see that field's own note for why the
        // witness seam is a hygiene fix and not a convenience.
        //
        // 🔴 05-05's advisory writer, built beside the path it shares. One value for the thread's
        // whole life, exactly like the gate and the two warn-once flags: a writer whose path was
        // re-resolved per failure would write some reasons to one place and the rest to another,
        // and the reader at `status` time would have no way to tell.
        let mut advisory = AdvisoryRecord::new(cache_path, offset);
        let mut attempts = 0u32;
        let mut retries_silenced = 0u32;
        let mut pump_total = PumpReport::default();
        let mut ever_ran = false;

        // 🔴 `mut` because each attempt's watchdog takes the channel BY VALUE and hands it back
        // through its join — see the watchdog's own note.
        #[allow(unused_mut)]
        let mut stop_rx = stop_rx;

        loop {
            // THE STOP CHECK, first and every iteration — including before the first attempt.
            match stop_rx.try_recv() {
                Ok(_) | Err(TryRecvError::Disconnected) => {
                    return finish(ever_ran, pump_total, attempts, retries_silenced);
                }
                Err(TryRecvError::Empty) => {}
            }

            attempts += 1;
            // The delay THIS attempt's failure will sleep, by attempt number: the first failure
            // sleeps `initial` (`next_delay(0)`), the second `initial × factor`, and so on.
            let delay = schedule.next_delay(attempts - 1);

            // ── ONE ATTEMPT: a fresh connection (OQ-1), the settled sequence, the bounded queue,
            // the receiver, the first-fix watchdog, and the pump with the gate on its accept path.
            let conn = match connect_once() {
                Ok(conn) => conn,
                Err(e) => {
                    report_failure(
                        log,
                        &mut warned,
                        &mut retries_silenced,
                        &format!("no usable GeoClue bus ({e})"),
                        attempts,
                        delay,
                        schedule.cap,
                        &mut advisory,
                    );
                    if !stop_aware_sleep(&stop_rx, delay) {
                        return finish(ever_ran, pump_total, attempts, retries_silenced);
                    }
                    continue;
                }
            };

            let acquired = match acquire_and_start(&conn) {
                Ok(acquired) => acquired,
                Err(e) => {
                    report_failure(
                        log,
                        &mut warned,
                        &mut retries_silenced,
                        &format!("could not acquire a GeoClue2 client: {e:?}"),
                        attempts,
                        delay,
                        schedule.cap,
                        &mut advisory,
                    );
                    if !stop_aware_sleep(&stop_rx, delay) {
                        return finish(ever_ran, pump_total, attempts, retries_silenced);
                    }
                    continue;
                }
            };

            let (path_tx, path_rx): (SyncSender<String>, Receiver<String>) =
                sync_channel(PATH_QUEUE_CAPACITY);
            let updates = acquired.updates;
            // A SECOND HANDLE ON THE SAME CONNECTION, and it is load-bearing. `Connection: Clone`
            // shares one socket, so closing this handle closes the socket the receiver is parked on —
            // which is what makes the receiver's blocked `next()` return and bounds the scope's join.
            // The main handle cannot be used for that: it is immutably borrowed by `updates`.
            let closer = conn.clone();
            // The watchdog's own handle, closed when it fires.
            let watchdog_closer = conn.clone();

            let arrived = Arc::new(AtomicBool::new(false));
            let watchdog_arrived = Arc::clone(&arrived);
            let pump_done = Arc::new(AtomicBool::new(false));
            let watchdog_done = Arc::clone(&pump_done);
            // 🔴 THE RECEIVER'S OWN HANDLE ON THE SAME FLAG, and it is the fix for the closed-
            // connection spin: the watchdog's close makes a zbus blocking signal iterator yield
            // errors in a tight loop rather than terminate, so the receiver must be able to see
            // that the attempt is over. `pump_done` is stored `true` BEFORE `closer.close()` in
            // the scope below, and this clone rides into `forward_updates`.
            let receiver_done = Arc::clone(&pump_done);
            // A fresh inward handle per attempt: the closure that posts is consumed by the pump,
            // and the next attempt needs one too.
            let attempt_inward = inward.clone();
            // 🔴 THE ATTEMPT'S OWN STOP CHANNEL, and why the pump no longer watches the caller's
            // directly. The real channel is a `Receiver` — not `Clone` — and it has exactly one
            // consumer. Handing it to the pump would let the pump swallow a stop message nothing
            // else could then observe, making "the pump returned" ambiguous between a stop and a
            // dead bus; handing it to a forwarder makes the forwarder the ONLY consumer, so every
            // stop is seen exactly once and translated. One channel per attempt costs a single
            // allocation on a path that already opens a D-Bus connection.
            let (attempt_stop_tx, attempt_stop_rx): (Sender<String>, Receiver<String>) = channel();

            // 🔴 THE CHANNEL CROSSES INTO THE SCOPE AND IS ASSIGNED BACK. The scope's closure is
            // `FnOnce`, so it takes the real stop channel by value, the watchdog owns it for the
            // attempt, and the scope hands it back — the only legal route for a `Send`-but-not-
            // `Sync` value that both this loop and a scoped thread must use. The assignment back
            // (rather than a shadowing `let`) is what keeps the channel available to the NEXT
            // iteration: a `let` inside the body would die with it.
            let (mut report, verdict) = {
                let (report, verdict, returned) = std::thread::scope(|scope| {
                    // 🔴 THE RECEIVER, and **PD-4 + D3 IN ITS ENTIRETY** — [`forward_updates`], called
                    // rather than inlined. For each signal it takes the `new` argument and `offer_path`s
                    // it. No method call, no read, no loop body of its own. A blocking read here would
                    // stall the D-Bus dispatch loop for every client on the bus. It also takes the
                    // attempt's `done` flag, so the watchdog's close ends it rather than spinning.
                    let receiver =
                        scope.spawn(move || forward_updates(updates, &path_tx, &receiver_done));

                    // 🔴 THE WATCHDOG: the attempt's first-fix window AND its stop translator.
                    //
                    // On a STOP it forwards into the attempt's own channel and lets the pump's existing
                    // stop arm end it — through the mechanism that already exists, not a second one —
                    // and being the ONLY consumer of the real channel is what makes a message stop
                    // observable instead of consumed and lost. On SILENCE it closes the connection:
                    // the receiver's blocked `next()` returns, the path queue's senders drop, and the
                    // pump's `Disconnected` arm ends it.
                    // 🔴 THE WATCHDOG OWNS THE REAL STOP CHANNEL FOR THIS ATTEMPT AND HANDS IT BACK.
                    // `Receiver` is `Send` but NOT `Sync` — it can be moved to another thread, never
                    // shared with one — so the ownership transfer is the only shape available, and the
                    // join below returns the channel for the next attempt to use. The watchdog's body
                    // contains nothing that can panic, which is what makes that join total.
                    let watchdog = scope.spawn(move || {
                        let deadline = std::time::Instant::now() + first_fix_timeout;
                        loop {
                            // THE STOP CHECK, first: the caller's drop OR message, consumed here.
                            match stop_rx.try_recv() {
                                Ok(_) | Err(TryRecvError::Disconnected) => {
                                    let _ = attempt_stop_tx.send(String::new());
                                    return (WatchdogVerdict::Stopped, stop_rx);
                                }
                                Err(TryRecvError::Empty) => {}
                            }
                            // 🔴 THE PUMP RETURNED ON ITS OWN — the watchdog's reason to exist is over.
                            //
                            // ⚠️ **`arrived` IS DELIBERATELY *NOT* AN EXIT CONDITION, AND IT WAS A LIVE
                            // BUG WHEN IT WAS ONE.** Standing down on the first accepted fix dropped the
                            // watchdog's `attempt_stop_tx`, which disconnected the pump's stop channel
                            // and ended the pump IMMEDIATELY — so every healthy accepted fix was followed
                            // by a spurious "the bus went away" retry. The first fix suppresses only the
                            // TIMEOUT arm below: the watchdog keeps translating stops for the rest of the
                            // connection's life, which is exactly what "later silence is not a failure"
                            // requires — the connection is watched, not re-timed.
                            if watchdog_done.load(Ordering::SeqCst) {
                                return (WatchdogVerdict::StandDown, stop_rx);
                            }
                            let now = std::time::Instant::now();
                            // 🔴 LOADED ONCE, AND BOTH READERS USE THE SAME SAMPLE. Reading the
                            // atomic twice would let the timeout arm and the nap disagree about
                            // which side of "the first fix landed" this iteration is on — a fix
                            // landing between the two loads would have the nap take the in-window
                            // branch for a deadline that has already been stood down.
                            let arrived_now = watchdog_arrived.load(Ordering::SeqCst);
                            if !arrived_now && now >= deadline {
                                let _ = watchdog_closer.close();
                                return (WatchdogVerdict::TimedOut, stop_rx);
                            }
                            watchdog_sleep(watchdog_nap(deadline, now, arrived_now));
                        }
                    });

                    // 🔴 `pump` IS THE PARK LOOP — the only one. `read_location` is the ONLY place a
                    // blocking `GetAll` is issued, and it is reached only from this closure.
                    let mut report = pump(
                        path_rx,
                        &attempt_stop_rx,
                        PUMP_POLL,
                        |path| read_location(&conn, path),
                        |fix| {
                            // 🔴 THE LOOP'S OWN SENDER, and `send` rather than `try_send` is CORRECT
                            // here: this is a DIFFERENT channel from D3's bounded path queue — the
                            // loop's `calloop` channel, which blocks only until the loop drains it.
                            // Dropping a fix because the loop was busy for a microsecond would be
                            // losing data to avoid a wait that is bounded by construction.
                            //
                            // 🔴 LOCATION-4: the gate runs BEFORE the send, so a rejected fix never
                            // reaches the loop's channel and never moves the gate's reference.
                            //
                            // 🔴 D6: an ACCEPTED fix posts its provenance with it — `source`,
                            // `accuracy_m` and the fix's OWN `Timestamp` — because a loop that could
                            // not attribute a fix could not tell `status` anything honest about its
                            // own inputs.
                            //
                            // 🔴 AND `on_fix` IS THE ONLY CLOCK READ on this thread: `sample_now(offset)`
                            // with the offset the loop already sampled, never a second derivation.
                            match gate.check(&fix) {
                                GateVerdict::Accept => {
                                    // The FIRST accepted fix stands the watchdog down for the
                                    // connection's life and ends the failure run.
                                    arrived.store(true, Ordering::SeqCst);
                                    warned = false;
                                    // 🔴 LOCATION-6 tier 4's WRITE, and `accept_and_cache` is the
                                    // whole tail: the best-effort cache write with its warn-once
                                    // advisory, then the inward post, unconditionally. A read-only
                                    // `$HOME` must not cost the schedule its location. The clock is
                                    // read inside, ONCE, for both the record's `updated_s` and the
                                    // message's `observed`.
                                    //
                                    // The return value is the "did it print" signal a witness asserts
                                    // on; production needs nothing from it because `cache_warned` was
                                    // advanced inside.
                                    // 05-06 / LOCATION-10: the live feed is now real, so from
                                    // here on an advisory IS allowed to overwrite the fix record —
                                    // losing a live provider is an honest `unavailable`, where a
                                    // tier-4 seed losing its provider is not. See
                                    // `AdvisoryRecord::write`.
                                    advisory.note_fix_accepted();
                                    let _ = accept_and_cache(
                                        &attempt_inward,
                                        fix,
                                        offset,
                                        cache_path,
                                        &mut cache_warned,
                                    );
                                }
                                // Counted, and never posted. The per-verdict NUMBERS stay on the
                                // `GateVerdict` — this counter's claim is only "N were read, N were
                                // withheld", which is exactly the claim it can make.
                                _ => withheld += 1,
                            }
                        },
                    );

                    // The pump has returned — a stop, or the watchdog's close. Either way the watchdog
                    // has nothing left to wait for, and releasing it here bounds the scope's join.
                    pump_done.store(true, Ordering::SeqCst);
                    // The watchdog's body has no panic path, so this join is total — and it is also
                    // where the real stop channel comes back for the next attempt.
                    let (verdict, stop_rx) = watchdog
                    .join()
                    .expect("the watchdog's body cannot panic: every call it makes is fallible, not panicking");
                    let _ = closer.close();
                    report.dropped = receiver.join().unwrap_or(0);
                    (report, verdict, stop_rx)
                });
                stop_rx = returned;
                (report, verdict)
            };

            report.rejected = withheld;
            ever_ran = true;
            pump_total.fixes += report.fixes;
            pump_total.no_fix += report.no_fix;
            pump_total.dropped += report.dropped;
            pump_total.read_failures += report.read_failures;
            pump_total.rejected += report.rejected;

            match verdict {
                // A REAL stop arrived, and the thread's life is over.
                WatchdogVerdict::Stopped => {
                    return ServeOutcome::Stopped(ServeReport {
                        pump: pump_total,
                        attempts,
                        retries_silenced,
                    });
                }
                // The bus died under a healthy subscription — not a stop, not a silence, and not
                // something to sit still about: re-acquire on the schedule, because a location
                // provider that vanished must not silently end the thread's usefulness.
                WatchdogVerdict::StandDown => {
                    report_failure(
                        log,
                        &mut warned,
                        &mut retries_silenced,
                        "the GeoClue bus went away mid-run",
                        attempts,
                        delay,
                        schedule.cap,
                        &mut advisory,
                    );
                }
                // 🔴 F4's SECOND FAILURE CLASS: started, but no accepted fix within the window. It
                // goes through the SAME schedule as a denial — LOCATION-5's "silence backs off" —
                // and the advisory says which of the two it was, because they have different
                // remedies.
                WatchdogVerdict::TimedOut => {
                    report_failure(
                        log,
                        &mut warned,
                        &mut retries_silenced,
                        "started, but no fix arrived within the window",
                        attempts,
                        delay,
                        schedule.cap,
                        &mut advisory,
                    );
                }
            }
            if !stop_aware_sleep(&stop_rx, delay) {
                return ServeOutcome::Stopped(ServeReport {
                    pump: pump_total,
                    attempts,
                    retries_silenced,
                });
            }
        }
    }

    /// 🔴 **HOW LONG THE WATCHDOG NAPS — AND THE INVARIANT IS THAT IT IS *NEVER* ZERO.**
    ///
    /// `sleep(ZERO)` does not sleep: it returns immediately, so a zero-length nap turns a polling
    /// loop into a busy loop that burns a whole core silently. That is not a hypothetical — it was
    /// a live daemon burning 86–100 % of a core from `t + FIRST_FIX_TIMEOUT` for as long as the
    /// connection lived, and the arithmetic that produced the zero is the exact expression below.
    ///
    /// `Instant` subtraction has SATURATED since Rust 1.60 rather than panicking, so once the
    /// deadline is in the past `(deadline - now)` — spelled here as the explicit
    /// [`Instant::saturating_duration_since`] — is zero, and `min(WATCHDOG_POLL_NAP)` leaves it
    /// zero. The `.clamp` floor is therefore the fix, not a nicety: it guarantees a floor of 1 ms
    /// in the in-window branch, and the `arrived` branch returns a constant
    /// [`WATCHDOG_IDLE_NAP`] that is non-zero by construction.
    ///
    /// The two branches are the two states the watchdog can be in, and they nap for different
    /// reasons: past the first accepted fix the deadline is MOOT (the timeout arm is suppressed),
    /// so the loop naps at the pump's cadence with stop-translation as its only duty; before it,
    /// the loop naps up to [`WATCHDOG_POLL_NAP`] so it can still catch the deadline and a stop
    /// promptly.
    fn watchdog_nap(deadline: Instant, now: Instant, arrived: bool) -> StdDuration {
        if arrived {
            return WATCHDOG_IDLE_NAP;
        }
        deadline
            .saturating_duration_since(now)
            .clamp(StdDuration::from_millis(1), WATCHDOG_POLL_NAP)
    }

    /// The thread's return value, chosen by whether a pump ever RAN. A thread whose acquisition
    /// never succeeded has nothing to summarise — and a zero-filled summary would describe a run
    /// that never happened.
    fn finish(ran: bool, pump: PumpReport, attempts: u32, retries_silenced: u32) -> ServeOutcome {
        if ran {
            ServeOutcome::Stopped(ServeReport {
                pump,
                attempts,
                retries_silenced,
            })
        } else {
            ServeOutcome::NeverAcquired
        }
    }

    /// 🔴 **LOCATION-5's WARN-ONCE, IN ONE FUNCTION.** The first advisory of a failure RUN is
    /// printed; every later retry while that advisory still stands is COUNTED, not printed — and
    /// the count rides the end-of-thread report, so what the rule suppressed is observable rather
    /// than invisible.
    ///
    /// The line itself carries the delay it is about to sleep AND the cap, so the printed text
    /// proves the next delay follows the schedule instead of asking the reader to trust it.
    ///
    /// 🔴 **AND 05-05 MAKES THIS THE ONE PLACE AN ADVISORY RECORD IS WRITTEN, WHICH IS WHY THE
    /// RECORD IS A PARAMETER RATHER THAN FOUR CALL SITES.** Every failure class D5 names — a
    /// `connect()` that reached no bus, a denied or failed acquisition, a bus that died mid-run and
    /// a started-but-silent client — reaches the daemon's operator through THIS function. Handing the
    /// write to each of the four callers would be four chances to forget one, and the forgotten one
    /// would be the class whose reason nobody could read.
    /// ⚠️ **EIGHT ARGUMENTS, AND THE COUNT IS THE POINT RATHER THAN AN OVERSIGHT.** This is the ONE
    /// place every failure class D5 names funnels through, so each parameter is a distinct obligation
    /// rather than a convenience: the log sink, the warn-once flag, the suppressed-retry counter, the
    /// failure's own words, the attempt number, the delay it is about to sleep, the cap that delay
    /// saturates at, and the record the reason is written to. Collapsing any pair into a tuple or a
    /// small struct would hide one of those obligations inside a name, and the 05-06 attempt number
    /// is exactly the kind of value that gets dropped that way.
    #[allow(clippy::too_many_arguments)]
    fn report_failure(
        log: &dyn Fn(&str),
        warned: &mut bool,
        retries_silenced: &mut u32,
        detail: &str,
        attempt: u32,
        retry_in: StdDuration,
        cap: StdDuration,
        record: &mut AdvisoryRecord<'_>,
    ) {
        // 🔴 05-06 / LOCATION-10: ONE text for BOTH channels, and it carries the ATTEMPT NUMBER.
        //
        // The printed line and the recorded reason are the SAME string — "two spellings of one
        // failure is how the diagnosis and the record start to diverge" was 05-05's own rationale
        // for the record, and it holds a fortiori once the record has to prove retries happened.
        // A reason that says `retry 3` is a witness that the loop is alive and backing off, which is
        // what a user reading `unavailable (...)` on a machine with no geoclue needs to know: this
        // is not a one-shot error that already gave up.
        let text =
            format!("{detail}; retry {attempt}, retrying in {retry_in:?} (capped at {cap:?})");
        if *warned {
            *retries_silenced += 1;
        } else {
            log(&text);
            *warned = true;
        }
        // 🔴 **THE RECORD IS WRITTEN ON EVERY FAILURE, NOT ONCE PER RUN — AND THAT IS DELIBERATE.**
        //
        // The warn-once rule above is about the STDOUT/STDERR channel: a daemon on a 30-minute
        // backoff must not print a line per retry. The advisory RECORD answers a different question
        // — "why is the location unavailable RIGHT NOW" — and a reason that is one failure-run old
        // is a reason that has gone stale. The three classes that can follow each other inside one
        // run (a denial, then a successful start with no fix, then a bus that died) have DIFFERENT
        // remedies, so the newest one is the one worth reading.
        //
        // The cost is one remove-and-rewrite per backoff delay, on a path that already opens a
        // file — and `AdvisoryRecord::write` is where its own warn-once AND 05-06's precedence
        // exception live, so a read-only `$XDG_STATE_HOME` still produces exactly one line.
        record.write(&text);
    }

    /// 🔴 **05-05's DAEMON → `status` CHANNEL, AS ONE VALUE ON THE THREAD'S STACK.**
    ///
    /// `meredian status` is a LOCAL ASSEMBLER with no channel to the running loop, so the only way
    /// it can learn WHY GeoClue is silent is a file the location thread leaves behind. This is that
    /// writer: the path resolved once at thread start (the same one the fix write uses, so the two
    /// cannot disagree about where the state lives), the offset the loop already sampled (so the
    /// record's `updated_s` comes from the ONE clock this thread is allowed to read), and its OWN
    /// warn-once flag.
    ///
    /// ⚠️ **WHY THE FLAG IS NOT THE FIX WRITE'S `cache_warned`.** Sharing it would mean that on a
    /// read-only `$XDG_STATE_HOME` the FIRST failing write — an advisory — silences the advisory
    /// line for the FIX write as well, which is 05-04's only way to tell a user their last fix is
    /// not surviving a restart. Two records, two obligations, two flags: the cost is a second line
    /// on a machine that is already broken, and the gain is that neither obligation can swallow the
    /// other.
    struct AdvisoryRecord<'a> {
        path: &'a std::path::Path,
        offset: chrono::FixedOffset,
        warned: bool,
        /// 🔴 05-06 / LOCATION-10 — whether THIS RUN has accepted a fix. The gate for the
        /// precedence exception [`AdvisoryRecord::write`] applies, and the reason it is a RUN flag
        /// rather than a per-write check is in that doc.
        fix_accepted: bool,
    }

    impl AdvisoryRecord<'_> {
        fn new(path: &std::path::Path, offset: chrono::FixedOffset) -> AdvisoryRecord<'_> {
            AdvisoryRecord {
                path,
                offset,
                warned: false,
                fix_accepted: false,
            }
        }

        /// Called from the accept arm, once per accepted fix, before any later failure could run.
        fn note_fix_accepted(&mut self) {
            self.fix_accepted = true;
        }

        /// Write `reason` as the newest advisory record. Warns once on failure, for the reason
        /// [`AdvisoryRecord`]'s own doc gives.
        ///
        /// 🔴 **05-06 / LOCATION-10 — THE PRECEDENCE EXCEPTION, AND IT IS A DELIBERATE MIRROR OF
        /// `plan_startup`'s OWN ORDER.**
        ///
        /// 05-05's rule is "newest record wins", and this is the ONE case where the newest record is
        /// deliberately NOT written:
        ///
        /// - **The newest record is still a `fix`, and no fix has been accepted in THIS run.** The
        ///   schedule is demonstrably NOT unavailable — it is running on tier 4, the cached last fix
        ///   that `plan_startup` seeded before GeoClue was ever contacted. Overwriting that record
        ///   with an advisory would make `status` report `unavailable (<reason>)` while the tint is
        ///   in fact resolving from real coordinates, which is precisely the silent-lie shape this
        ///   phase exists to prevent. So the fix record stands.
        /// - **A fix HAS been accepted in this run.** From that moment the live feed is real, so
        ///   losing it is an honest `unavailable`, and the advisory overwrites as 05-05 says.
        ///
        /// ⚠️ **WHY THE BOUND IS "THIS RUN" AND NOT "IS THERE A FIX ON DISK".** A `fix` written by a
        /// PREVIOUS process is tier 4's seed and is what the schedule is already running on; a fix
        /// accepted by THIS process is evidence the provider is live. The first is not lost by an
        /// advisory, the second is — and the difference between them is exactly the flag.
        fn write(&mut self, text: &str) {
            if !self.fix_accepted {
                // Read-only probe of what is currently on disk: a `fix` there is tier 4's seed.
                if matches!(
                    crate::privacy::location_cache::read_record_at(self.path),
                    Some(crate::privacy::location_cache::CacheRecord::Fix(_))
                ) {
                    return;
                }
            }
            // 🔴 THE ONE CLOCK READ, and it is `daemon::sample_now` with the offset the loop
            // already sampled — never a second derivation of "now" on this thread. Read only when a
            // write is actually attempted, which is also the only branch that can fail.
            let now_s = crate::daemon::sample_now(self.offset)
                .utc_now
                .timestamp()
                .max(0) as u64;
            if let Err(e) =
                crate::privacy::location_cache::write_advisory_to(self.path, text, now_s)
            {
                if self.warned {
                    return;
                }
                eprintln!(
                    "meredian: could not record why GeoClue is unavailable in {}: {e}; `meredian \
                     status` will not be able to name the reason",
                    self.path.display()
                );
                self.warned = true;
            }
        }
    }

    /// 🔴 **THE BACKOFF SLEEP IS STOP-AWARE, AND THAT IS LOAD-BEARING.** A plain
    /// `std::thread::sleep` here would break D4 mid-retry: a shutdown arriving during a cap-sized
    /// 30-minute backoff would wait the whole sleep out before `join()` could return.
    /// `recv_timeout` returns the moment the stop sender is dropped (`Disconnected`) or a stop
    /// message arrives — and `stop_during_a_backoff_sleep_returns_immediately` is the mutation's
    /// tombstone, because reverting this to `sleep` turns that test into a 30-minute hang.
    ///
    /// Returns `true` when the delay elapsed (retry) and `false` when a stop arrived (return).
    fn stop_aware_sleep(stop_rx: &Receiver<String>, delay: StdDuration) -> bool {
        match stop_rx.recv_timeout(delay) {
            Ok(_) | Err(RecvTimeoutError::Disconnected) => false,
            Err(RecvTimeoutError::Timeout) => true,
        }
    }

    /// 🔴 **THE RECEIVER, EXTRACTED INTO A NAMED FUNCTION AND `pub` SO A TEST DRIVES *THIS*, NOT A
    /// COPY.** The obvious live-bus test is one that opens its own subscription and re-spells this
    /// loop — and that test would pass with `args.old` in production, because it would be exercising
    /// its OWN closure. Which argument is posted is **the whole of LOCATION-3**, and the only way a
    /// mutation of it can be caught is if the mutation lands in the code the test runs. So `serve`
    /// calls this and `tests/location_geoclue.rs` calls this, and `args.new` → `args.old` here
    /// fails four tests there.
    ///
    /// The body is PD-4 and D3 in their entirety: **no method call, no read, no work of its own.**
    /// A blocking `GetAll` here would stall the D-Bus dispatch loop for every client on the bus —
    /// the control plane included — which is a worse outage than a missed fix.
    ///
    /// Returns the number of paths the bounded queue **refused**, which is D3's drop count.
    ///
    /// 🔴 **`done` IS THE ATTEMPT'S END, AND IT IS CHECKED FIRST EVERY ITERATION.** When the
    /// first-fix watchdog times out it closes the connection and the pump returns; `serve_with`
    /// stores `pump_done` BEFORE that close, and this receiver shares the flag. Without the
    /// check, a zbus blocking signal iterator on a closed connection does not terminate — it
    /// yields errors in a tight loop, so `forward_updates` spun at 100% of a core and
    /// `receiver.join()` never returned, wedging the attempt scope (and the whole `serve_with`
    /// loop) forever and silently. The check is at the TOP of the body, because that is where a
    /// spinning iterator comes back around; with `done == false` the loop is the old one.
    pub fn forward_updates(
        updates: LocationUpdatedIterator,
        path_tx: &SyncSender<String>,
        done: &AtomicBool,
    ) -> usize {
        let mut dropped = 0usize;
        // `for`, not `while let … = updates.next()`: clippy's `while_let_on_iterator` fires under the
        // gate's `-D warnings`, and the `for` is also the honest spelling — this is a loop over an
        // iterator, not a manual polling protocol.
        for signal in updates {
            // 🔴 THE ATTEMPT IS OVER: stand down BEFORE touching the signal. This is what bounds
            // `receiver.join()` after the watchdog's close, instead of a 100%-CPU spin on the
            // closed connection's errors. `Relaxed` is enough for a stop flag: the only ordering
            // that matters is "the store happened-before the close that wakes this iterator", and
            // that is already ordered by the connection's own synchronization.
            if done.load(Ordering::Relaxed) {
                break;
            }
            // A malformed signal is SKIPPED, not fatal and not propagated: one undecodable message
            // must not end the subscription that LOCATION-1's ordering bought.
            let Ok(args) = signal.args() else { continue };
            // 🔴 `args.new` IS A FIELD, not a method: `zbus_macros` puts the signal's parameter names
            // on the args struct (`proxy.rs:1117-1142`). And it is the **`new`** path, never `old` and
            // never a hardcoded one — the whole of LOCATION-3.
            if !offer_path(path_tx, args.new.as_str()) {
                dropped += 1;
            }
        }
        dropped
    }

    /// 🔴 **ADVISORY, NEVER FATAL (LOCATION-5).** A daemon with no geoclue, no agent and no bus must
    /// still dim on time, so every bus-side failure is REPORTED and RETRIED — never a `panic!`, and
    /// never `std::process::exit`. Production's sink is [`advisory_line`]; the retry text is
    /// assembled by [`report_failure`], which is also where warn-once lives.
    fn advisory_line(detail: &str) {
        eprintln!("meredian: {detail}; the schedule and the fade are unaffected");
    }

    // ---------------------------------------------------------------------------
    // The watchdog's nap — the invariant that `sleep(0)` is not a sleep
    // ---------------------------------------------------------------------------
    #[cfg(test)]
    mod tests {
        use super::{WATCHDOG_IDLE_NAP, WATCHDOG_POLL_NAP, watchdog_nap};
        use std::time::{Duration as StdDuration, Instant};

        /// 🔴 **THE INVARIANT IS "NEVER ZERO", AND IT HOLDS ON BOTH SIDES OF THE DEADLINE.**
        ///
        /// The pre-fix expression was `(deadline - now).min(WATCHDOG_POLL_NAP)`, and `Instant`
        /// subtraction SATURATES (since 1.60) rather than panicking — so `now` at or past the
        /// deadline produced a zero-length nap, and `sleep(ZERO)` returned immediately. This walks
        /// `now` from far before the deadline to far past it, with the first fix both absent and
        /// present, and asserts the one property every case must hold: the nap is a real sleep.
        #[test]
        fn the_watchdog_nap_is_never_zero_on_either_side_of_the_deadline() {
            let deadline = Instant::now() + StdDuration::from_secs(60);
            let cases = [
                ("far before", deadline - StdDuration::from_secs(30)),
                ("1 ms before", deadline - StdDuration::from_millis(1)),
                ("exactly at", deadline),
                ("far past", deadline + StdDuration::from_secs(30)),
            ];
            for (name, now) in cases {
                for arrived in [true, false] {
                    let nap = watchdog_nap(deadline, now, arrived);
                    assert!(
                        nap >= StdDuration::from_millis(1),
                        "🔴 a {name} deadline with arrived == {arrived} napped {nap:?}; a \
                         zero-length nap is `sleep(0)`, which does not sleep — it is the busy loop \
                         this helper exists to forbid"
                    );
                }
            }
        }

        /// The post-fix branch is a CONSTANT, not a clamped remainder: once a fix has landed the
        /// deadline is moot, so the nap must not vary with it — and must be the pump's cadence,
        /// since translating a stop is the watchdog's only remaining duty.
        #[test]
        fn an_arrived_watchdog_naps_at_the_idle_cadence_whatever_the_clock_says() {
            let deadline = Instant::now() + StdDuration::from_secs(60);
            for now in [
                deadline - StdDuration::from_secs(30),
                deadline,
                deadline + StdDuration::from_secs(30),
            ] {
                assert_eq!(
                    watchdog_nap(deadline, now, true),
                    WATCHDOG_IDLE_NAP,
                    "🔴 with a fix accepted the deadline cannot matter — the nap is a constant"
                );
            }
        }

        /// And in the window, the nap never EXCEEDS the poll ceiling: the deadline is still live,
        /// so the watchdog must come back at least every `WATCHDOG_POLL_NAP` to catch it.
        #[test]
        fn an_in_window_watchdog_nap_never_exceeds_the_poll_ceiling() {
            let deadline = Instant::now() + StdDuration::from_secs(60);
            for now in [
                deadline - StdDuration::from_secs(30),
                deadline - StdDuration::from_millis(1),
                deadline,
                deadline + StdDuration::from_secs(30),
            ] {
                assert!(
                    watchdog_nap(deadline, now, false) <= WATCHDOG_POLL_NAP,
                    "🔴 the in-window ceil is WATCHDOG_POLL_NAP: a longer nap would let the \
                     deadline pass unnoticed"
                );
            }
        }
    }
}
#[cfg(feature = "dbus")]
pub use geoclue::{
    AcquireError, Acquired, CLIENT_INTERFACE, DESKTOP_ID, DESKTOP_ID_PROPERTY,
    DISTANCE_THRESHOLD_M, DISTANCE_THRESHOLD_PROPERTY, GeoClueClientProxyBlocking,
    GeoClueManagerProxyBlocking, LOCATION_INTERFACE, LocationUpdated, LocationUpdatedArgs,
    LocationUpdatedIterator, REQUESTED_ACCURACY_LEVEL, REQUESTED_ACCURACY_LEVEL_PROPERTY, SERVICE,
    ServeOutcome, ServeReport, ServeSeams, TIME_THRESHOLD_PROPERTY, TIME_THRESHOLD_S,
    acquire_and_start, connect, forward_updates, read_location, serve, serve_with,
};
