//! The single public behavioural boundary of the core.
//!
//! Everything the outside world observes is a value core **produces**; everything
//! the outside world tells core arrives as **data**. There is exactly one
//! state-transition entry point — [`Engine::handle`] — and it is the only way to
//! change anything. `new` builds an inert machine; `snapshot` observes it.
//!
//! The adapter on the far side is a thin interpreter and nothing more:
//!
//! ```text
//! reconcile_transition_timer(output.transition_timer);
//! if let Some(frame) = output.frame { wayland_backend.present(frame) }
//! for n in output.notices { log(n) }
//! ```
//!
//! Adding calloop, D-Bus, Wayland, logging, or changing the tick rate must never
//! require a core change. **That is the acceptance test for this seam.**
//!
//! ## Why `transition_timer` is a singleton field and not an effect list
//!
//! An effect list (`Vec<Effect>` of `ArmTimer` commands) would leave "exactly one
//! timer" as an adapter *convention*, and two `ArmTimer` entries could be misread
//! as append; a singleton field makes the invariant true **by construction**, and
//! it avoids scattering the "who cancels the old timer / who decides snap-vs-continue"
//! policy across `Schedule`, `Fade`, and the adapter.
//!
//! ## Why there is no clock here
//!
//! Time arrives inside every `Input` variant as a `TimeSample` value. Core never
//! calls `now()`, never holds a `trait Clock`, and never starts a thread. A
//! direct clock read in this directory is a **correctness bug**, not a layering
//! smell — see `01-CONTEXT.md`'s boundary-gate extension.

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, Utc};

use crate::core::fade::{Curve, Fade, FadeState};
use crate::core::localtime::DstResolutionPolicy;
use crate::core::mat3::{ColorDomain, Mat3};
use crate::core::phase::Phase;
use crate::core::schedule::{Schedule, ScheduleSnapshot};
use crate::core::solar::{Location, SolarAngle};
use crate::core::tint::TintSpec;
use crate::core::{CoreConfig, ScheduleMode};

// ---------------------------------------------------------------------------
// Time as data
// ---------------------------------------------------------------------------

/// Local time as SAMPLED BY THE OUTER LAYER. Core never reads a clock.
///
/// Three timelines, deliberately separated: `utc_now` is the civil timeline that
/// solar instants and the schedule live on; `offset` is what the local wall clock
/// looked like at that instant; `monotonic_elapsed` is the outer's `Instant` delta,
/// which exists so CORE-13's skew detector can tell a suspend/resume gap from
/// ordinary timer jitter. `None` on the very first sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeSample {
    /// civil timeline: solar instants, local date, phase
    pub utc_now: DateTime<Utc>,
    /// local UTC offset, sampled by the outer layer
    pub offset: FixedOffset,
    /// from std::time::Instant, OUTER layer only. `None` on the very first sample.
    pub monotonic_elapsed: Option<Duration>,
}

// ---------------------------------------------------------------------------
// The one timer
// ---------------------------------------------------------------------------

/// Bumped every time the transition deadline moves. A callback carrying a stale
/// generation is silently ignored, so a late/stale timer can never corrupt state.
///
/// **Plan 01-05 owns the counter.** `Schedule::arm` is the ONLY place a generation
/// is ever incremented, and `Engine` merely mirrors it (see
/// `Engine::drain_schedule_notices`) — one counter, one write path. Before 01-05 this
/// method was private and dead; it is `pub` now because `schedule.rs` reaches it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TimerGeneration(pub u64);

impl TimerGeneration {
    pub fn next(self) -> Self {
        TimerGeneration(self.0.wrapping_add(1))
    }
}

/// The single authoritative transition-timer intent.
///
/// This is **not** the 20 Hz fade tick. That is a separate, outer-owned periodic
/// source (`Input::FadeTick`) and CORE-11's "exactly one timer" refers only to this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TransitionTimer {
    pub at_utc: DateTime<Utc>,
    pub generation: TimerGeneration,
}

// ---------------------------------------------------------------------------
// What core produces
// ---------------------------------------------------------------------------

/// One compositor update.
///
/// `Copy` because it is three plain fields handed out once per output. `PartialEq`
/// but deliberately **not** `Eq`: `Frame` holds a `Mat3`, `Mat3` holds `[f64; 9]`,
/// and `f64` is not `Eq` — `#[derive(Eq)]` here is a hard compile error, not a
/// warning. The rule this encodes: **only a type that provably holds no `f64` gets
/// `Eq`.**
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// CORE-1's domain marker travels WITH the matrix, which is why `ColorDomain` is
    /// a field here rather than a newtype over `Mat3`: the same `Mat3` can then never
    /// be silently interpreted differently by two backends.
    pub matrix: Mat3,
    /// always `LinearLight` in v0.1 — the Hyprland CTM protocol operates on linear RGB
    pub domain: ColorDomain,
    /// the CURVE-APPLIED progress, clamped to `0.0..=1.0`
    pub progress: f64,
}

/// Structured diagnostics, NOT formatted log lines.
///
/// CORE-2 requires an out-of-band Kelvin to be *"clamped and a warning is logged,
/// not silently accepted"* — the clamp alone satisfies only half of that. CORE-7's
/// 10 s floor is the same shape. Both are therefore observable values, not prose.
///
/// The seven variants plan 01-05 appends are **`Notice`s, not `Error`s**, and that
/// distinction is deliberate: a modelled phase (polar day), a resolved ambiguity, and a
/// detected skew are all *diagnostics*, not failures. A daemon that treated "the sun
/// does not set today" as an error would either refuse to start at a polar site or
/// arm a timer for an instant that does not exist.
///
/// ⚠️ **Ordering note for the next plan:** `LocalTimeAmbiguous` / `LocalTimeNonexistent`
/// carry `DstResolutionPolicy`, which lives in plan 01-05's `localtime.rs` — so
/// pre-declaring them in plan 01-03 would not have compiled. That is why they land here
/// rather than in the earlier plan.

// ---------------------------------------------------------------------------
// `Override` — the user's override of the schedule (plan 04-04, CONTROL-5).
//
// ⚠️ IT LIVES IN `core`, NOT IN `control`, AND THAT IS THE POINT.
//
// The obvious implementation — core importing the override type from the layer
// ABOVE it — INVERTS the
// layering. Measured fact, and the reason this placement is a decision rather than a
// preference:
//
//     grep -rnE 'crate::(control|adapters|daemon|config|backend)' src/core/
//
// returns NOTHING. `src/core/` is self-contained today, and `pub mod core;` is
// `src/lib.rs` line 10, ahead of every other module. So the engine's own state must name
// the type itself, and `src/control/mod.rs` re-exports it with
// `pub use crate::core::engine::Override;`.
//
// TWO copies of this enum would be worse than either placement: `standing pin <=> !enabled`
// is CONTROL-5's invariant and `apply()` is CONTROL-2's contract, so two definitions could
// drift and break that invariant in OPPOSITE directions in the two modules — a bug no
// test would catch, because each module's own tests would still pass.
//
// PURE DATA, and that is load-bearing, not a style note: `CORE-15` fails the build if any
// `wayland_*`, `zbus`, `zvariant` or protocol type is imported under `src/core/`. This
// enum mentions no such type, which is what keeps that gate green.
//
// The BEHAVIOUR distinction was decided in `04-CONTEXT.md` and in `04-04-PLAN.md` BEFORE
// any of this was implemented, which is exactly what CONTROL-5 demands. The PIN MODEL
// below is that decision factored into its two independent dimensions: a VALUE (warm or
// neutral) and a LIFETIME (until the next transition, or standing):
//
//     pin                          fade target            transition timer
//     --------------------------   --------------------   -----------------
//     None                         warm iff Night         armed normally
//     Pin { Warm,    ephemeral }   tint_target            STAYS armed
//     Pin { Neutral, ephemeral }   Mat3::IDENTITY         STAYS armed
//     Pin { Warm,    standing  }   tint_target            SUPPRESSED (`out_timer = None`)
//     Pin { Neutral, standing  }   Mat3::IDENTITY         SUPPRESSED (`out_timer = None`)
//
// The two rows that were the OLD enum are `OffForNow` =
// `Pin { Neutral, ephemeral }` and `Disabled` = `Pin { Neutral, standing }`; those
// names survive as associated consts so existing call sites keep compiling. The two
// warm rows are new: before the pin model a warm override was unrepresentable, so
// "on" had to be spelled `None` and could not express "warm even if the schedule
// later says day".
//
// The target is a PURE FUNCTION of `(override, phase)` via `Override::wants_tint`, and
// every target table in `Engine::handle` plus `AppState::desired_matrix` call it. That
// is what makes `desired` and the engine's fade direction agree by construction rather
// than by three copies of the same match.
//
// ⚠️ **09-02'S HISTORY IS KEPT, BECAUSE IT EXPLAINS WHY `None` IS PHASE-DEPENDENT.** A
// scheduled `off` boundary must COOL the screen; before 09-02 the transition arm faded
// toward the tint unconditionally, so it never did. `None` therefore means "whatever
// the schedule says at the observed instant", never "warm now". The pin rows above are
// the user's exception to that, and their lifetime decides whether the schedule ever
// gets to speak again.
//
// `OffForNow` means "stop the effect, but the schedule still speaks at the next
// transition" — CONTROL-5's "resume the schedule at the next transition". `Disabled`
// means "the schedule is ignored" until cleared. In pin terms those are the same value
// with different lifetimes, which is why the old model needed two variants to say one
// thing and the new one needs one variant to say four.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Override {
    /// No pin: the schedule owns both the value and the lifetime.
    None,
    /// The user pinned a VALUE for a LIFETIME.
    Pin {
        value: PinValue,
        lifetime: PinLifetime,
    },
}

/// What an [`Override::Pin`] wants the screen to show.
///
/// Two values, not three: "neutral" is one state whether it came from a temporary
/// `off` or a standing disable, which is exactly what the pre-pin model got wrong by
/// encoding the same value twice under two lifetime names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinValue {
    /// Aim at the configured tint.
    Warm,
    /// Aim at the identity matrix.
    Neutral,
}

/// How long an [`Override::Pin`] survives.
///
/// This is the ONLY dimension the transition timer consults: an ephemeral pin resumes
/// the schedule at the next transition, a standing pin ignores it until the user
/// lifts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinLifetime {
    /// Ends at the next scheduled transition (`OffForNow`'s old meaning).
    UntilNextTransition,
    /// Survives every scheduled transition (`Disabled`'s old meaning).
    Standing,
}

/// `OffForNow` is the naming that survives contact with a real bug report: "off" would be
/// ambiguous with `Disabled`, and "paused" would promise resumption that `Disabled` cannot
/// offer — this pair's whole meaning is that one resumes and one does not.
impl Override {
    /// The LEGACY spelling of `Pin { value: Neutral, lifetime: UntilNextTransition }`.
    ///
    /// Kept as an associated const rather than a variant so every existing call site
    /// and test pattern keeps compiling while there is exactly ONE representation of
    /// the state. `non_upper_case_globals` because the name is deliberately the old
    /// variant's: renaming it would be a silent interface change to the vocabulary
    /// CONTROL-5's tests pin.
    #[allow(non_upper_case_globals)]
    pub const OffForNow: Override = Override::Pin {
        value: PinValue::Neutral,
        lifetime: PinLifetime::UntilNextTransition,
    };

    /// The LEGACY spelling of `Pin { value: Neutral, lifetime: Standing }`.
    ///
    /// Same rationale as [`Override::OffForNow`]: the standing disable is now a pin
    /// with a standing lifetime, and this const is the old name for exactly that.
    #[allow(non_upper_case_globals)]
    pub const Disabled: Override = Override::Pin {
        value: PinValue::Neutral,
        lifetime: PinLifetime::Standing,
    };

    /// EVERY distinct state, so a test can enumerate the type rather than restate it.
    ///
    /// FOUR of the five are pins and the two legacy consts are two of them, so the
    /// array spells the remaining two combinations out literally. `ALL.len()` is
    /// asserted by the matrix test — an empty `ALL` makes that matrix vacuously true.
    pub const ALL: [Override; 5] = [
        Override::None,
        Override::OffForNow,
        Override::Disabled,
        Override::Pin {
            value: PinValue::Warm,
            lifetime: PinLifetime::UntilNextTransition,
        },
        Override::Pin {
            value: PinValue::Warm,
            lifetime: PinLifetime::Standing,
        },
    ];

    /// THE ONE TARGET PREDICATE. Every fade-target table in `Engine::handle` and the
    /// daemon's `desired_matrix` call this instead of matching variants, so the
    /// engine's fade direction and the status surface cannot drift apart:
    ///
    /// * `None` asks for whatever the SCHEDULE says: warm at night, neutral by day.
    /// * A pin asks for its own value, in either lifetime. A standing neutral pin is
    ///   what makes `disabled` mean "no tint even at night", and a standing warm pin
    ///   is the symmetric case the old two-variant model could not express.
    ///
    /// `night` is the phase at the OBSERVED instant, never a stored one.
    pub fn wants_tint(self, night: bool) -> bool {
        match self {
            Override::None => night,
            Override::Pin {
                value: PinValue::Warm,
                ..
            } => true,
            Override::Pin {
                value: PinValue::Neutral,
                ..
            } => false,
        }
    }

    /// True for a [`PinLifetime::Standing`] pin: the schedule is ignored until the
    /// user lifts it. This is the predicate the transition timer is suppressed on,
    /// in the engine AND in the daemon.
    pub fn is_standing(self) -> bool {
        matches!(
            self,
            Override::Pin {
                lifetime: PinLifetime::Standing,
                ..
            }
        )
    }

    /// True for a [`PinLifetime::UntilNextTransition`] pin: the next scheduled
    /// transition ends it. `None` is neither ephemeral nor standing — it IS the
    /// schedule.
    pub fn is_ephemeral(self) -> bool {
        matches!(
            self,
            Override::Pin {
                lifetime: PinLifetime::UntilNextTransition,
                ..
            }
        )
    }

    /// Collapse an EPHEMERAL pin whose target equals what the schedule would produce
    /// at `night`, so "pin the schedule's own answer" is stored as `None` rather than
    /// as a pin that happens to agree with it.
    ///
    /// ⚠️ **STANDING PINS ARE NEVER NORMALIZED.** A standing neutral pin at night
    /// targets neutral while the schedule targets warm; collapsing it would erase the
    /// user's standing disable the moment the schedule changed its mind. The lifetime
    /// is what distinguishes "I agree right now" from "I have decided".
    pub(crate) fn normalized(self, night: bool) -> Self {
        match self {
            Override::Pin {
                lifetime: PinLifetime::UntilNextTransition,
                ..
            } if self.wants_tint(night) == night => Override::None,
            other => other,
        }
    }

    /// The `u32` the D-Bus `Override` property carries.
    ///
    /// The first three numbers are the LEGACY wire values and must not move: `0` none,
    /// `1` off-for-now, `2` disabled. The two warm pins are appended (`3`, `4`) so an
    /// older client keeps reading the three states it knows.
    pub fn as_u(self) -> u32 {
        match self {
            Override::None => 0,
            Override::Pin {
                value: PinValue::Neutral,
                lifetime: PinLifetime::UntilNextTransition,
            } => 1,
            Override::Pin {
                value: PinValue::Neutral,
                lifetime: PinLifetime::Standing,
            } => 2,
            Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::UntilNextTransition,
            } => 3,
            Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::Standing,
            } => 4,
        }
    }

    pub fn from_u(v: u32) -> Option<Self> {
        match v {
            0 => Some(Override::None),
            1 => Some(Override::OffForNow),
            2 => Some(Override::Disabled),
            3 => Some(Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::UntilNextTransition,
            }),
            4 => Some(Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::Standing,
            }),
            _ => None,
        }
    }

    /// The JSON spelling. `Status()` emits the STRING; the D-Bus property emits the `u32`.
    pub fn as_str(self) -> &'static str {
        match self {
            Override::None => "none",
            Override::Pin {
                value: PinValue::Neutral,
                lifetime: PinLifetime::UntilNextTransition,
            } => "off-for-now",
            Override::Pin {
                value: PinValue::Neutral,
                lifetime: PinLifetime::Standing,
            } => "disabled",
            Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::UntilNextTransition,
            } => "warm-for-now",
            Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::Standing,
            } => "warm-standing",
        }
    }

    /// ⚠️ NAMED `from_key`, NOT `from_str`, AND THE NAME IS LOAD-BEARING.
    /// `cargo clippy --all-targets -- -D warnings` rejects a `from_str` inherent method with
    /// `clippy::should_implement_trait`, because `std::str::FromStr::from_str` is the obvious
    /// reading and returns `Result<Self, Err>` — a different shape from this `Option`.
    /// Renaming is the fix; an `#[allow]` would suppress the lint for the whole crate and
    /// hide the next real occurrence. `from_key` also names the domain honestly: these are
    /// the `override` KEY strings of the `Status()` JSON.
    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Override::None),
            "off-for-now" => Some(Override::OffForNow),
            "disabled" => Some(Override::Disabled),
            "warm-for-now" => Some(Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::UntilNextTransition,
            }),
            "warm-standing" => Some(Override::Pin {
                value: PinValue::Warm,
                lifetime: PinLifetime::Standing,
            }),
            _ => None,
        }
    }

    /// CONTROL-5's invariant in one line: `Enabled` is false exactly for a STANDING
    /// pin, because that is the only state in which the schedule is not permitted to
    /// act. An ephemeral pin still lets the schedule speak at the next transition, so
    /// it stays enabled. The test re-asserts it after EVERY transition rather than
    /// trusting this definition, because a self-consistent implementation can still
    /// contradict CONTROL-5.
    pub fn enabled(self) -> bool {
        !self.is_standing()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    KelvinClamped {
        requested: f64,
        applied: f64,
    },
    /// 🔴 **CORE-7's floor, for one of the three `[fade]` durations — and the KEY is
    /// what tells the three apart.** `key` is `"duration_secs"`, `"warm_secs"` or
    /// `"cool_secs"`, the spelling of the TOML key whose value was raised, so two
    /// clamped values can never be confused in a log or a test.
    FadeDurationClamped {
        key: &'static str,
        requested_s: u32,
        applied_s: u32,
    },
    StaleTimerIgnored {
        got: TimerGeneration,
        current: TimerGeneration,
    },
    /// `solar()` reported a polar day for `date`: the sun stays above the horizon, so
    /// the day has no night half and no transition.
    PolarDay {
        date: NaiveDate,
    },
    /// `solar()` reported a polar night for `date`: the sun never rises, so the day is
    /// entirely Night.
    PolarNight {
        date: NaiveDate,
    },
    /// CORE-13. Δ wall-clock minus Δ monotonic exceeded `TOLERATED_SKEW`: a
    /// suspend/resume discontinuity rather than ordinary timer jitter. Signed, so a
    /// clock that jumped backwards is distinguishable from one that jumped forwards.
    WakeSkewDetected {
        wall_minus_mono: Duration,
    },
    /// CORE-12(c). The sampled civil offset changed.
    ///
    /// ⚠️ `FixedOffset`, never `UtcOffset`: chrono 0.4.45 has no crate-level type by
    /// the latter name (it was merged into `FixedOffset`), so writing `UtcOffset` is
    /// `error[E0433]: could not find UtcOffset in chrono`.
    OffsetChanged {
        from: FixedOffset,
        to: FixedOffset,
    },
    /// A manual wall-clock rule resolved to TWO instants (an autumn fall-back hour).
    LocalTimeAmbiguous {
        local: NaiveTime,
        policy: DstResolutionPolicy,
    },
    /// A manual wall-clock rule resolved to NO instant (a spring-forward gap).
    LocalTimeNonexistent {
        local: NaiveTime,
        policy: DstResolutionPolicy,
    },
    /// The schedule was recomputed, and here is why. One notice per recompute, so the
    /// three CORE-12 triggers are individually observable from the outside.
    ScheduleRecomputed {
        reason: RecomputeReason,
    },
}

/// Why a recompute happened.
///
/// Precedence when more than one applies to a single observation is
/// **WakeSkew > OffsetChanged > LocalDayRollover**, which is the order
/// `Engine::observe` establishes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RecomputeReason {
    Startup,
    LocationAccepted,
    LocalDayRollover,
    OffsetChanged,
    WakeSkew,
}

/// Everything the adapter learns from one `handle` call.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// AUTHORITATIVE desired state, not a command. The adapter keeps exactly one
    /// mutable timer slot and reconciles to this field on every output.
    /// `None` means "no transition timer" -> the adapter cancels its slot.
    pub transition_timer: Option<TransitionTimer>,
    /// `None` = no compositor update needed. Never re-send an unchanged matrix.
    pub frame: Option<Frame>,
    /// Structured diagnostics, NOT formatted log lines.
    pub notices: Vec<Notice>,
}

// ---------------------------------------------------------------------------
// What core is told
// ---------------------------------------------------------------------------

/// The complete input vocabulary. Every variant carries the instant it was observed
/// at — there is no arm that can be dispatched without one, because `handle` extracts
/// a `TimeSample` from all six before it does anything else, so a variant that forgot
/// to carry `observed` would not compile.
///
/// `PartialEq` is derived because the integration tests drive a real engine through
/// these and compare whole `Output`s when a property must be pinned exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Startup(TimeSample),
    TransitionTimerFired {
        generation: TimerGeneration,
        observed: TimeSample,
    },
    /// 20 Hz, an outer-owned periodic source — **never** the schedule-transition
    /// timer. Conflating the two is how "exactly one timer" turns into two.
    FadeTick {
        observed: TimeSample,
    },
    Resumed {
        observed: TimeSample,
    },
    LocationAccepted {
        location: Location,
        observed: TimeSample,
    },
    OffsetChanged {
        observed: TimeSample,
    },
    /// 04-04 / CORRECTION #4's FIRST permitted item: the user overrode the
    /// schedule. Pure data — `Override` is an enum of plain values with no
    /// protocol, compositor or D-Bus type, so CORE-15's import gate stays green.
    ///
    /// ⚠️ The field is `override_state`, NOT `override`: `override` is a
    /// reserved word, so the obvious spelling would need `r#override` and would
    /// read as if it were a modifier keyword at every use site.
    ///
    /// (`observed` like every other inward variant — see `sample_of`.)
    OverrideChanged {
        override_state: Override,
        observed: TimeSample,
    },
}

// ---------------------------------------------------------------------------
// Inspectable state
// ---------------------------------------------------------------------------

/// Inspectable state, for property tests and for `status`-style surfaces.
///
/// ## `Snapshot.phase` provenance — the SCHEDULE is the only source of truth
///
/// `Snapshot.phase` is `self.schedule.phase_at(self.last_utc)`. Plan 01-03 shipped an
/// `Engine.night` flag that its `TransitionTimerFired` arm flipped independently of any
/// schedule; two sources of truth diverge on the first transition and nothing reconciles
/// them, so the flag is gone and this field is the only reader-facing day/night value.
///
/// ## ⚠️ `Snapshot.phase` and `Snapshot.schedule.phase` are NOT interchangeable
///
/// `phase` is **computed** — the half-open `[rise, set)` test against the stored
/// `SunTimes`. `schedule.phase` is the **stored** field, which `Schedule` only updates
/// inside `advance` and `recompute`. Mid-fade — specifically between the transition
/// instant and the next callback — the computed value has already flipped while the
/// stored one has not, so the two disagree **by design**, and neither is a bug. Any
/// test or verifier that reads both must state which one it means. This is not a second
/// source of truth: there is still exactly one *writer* of day-vs-night.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub fade: FadeState,
    /// The RAW ramp parameter `t`, always recomputed from `(now − anchor) / duration`
    /// — never a tick count, never a cached remainder, never curve-applied (the
    /// curve-applied value is `Frame.progress`; keeping the two distinct is what lets
    /// a test assert `progress ≈ 0.3` after 3 s of a 10 s fade on a `smoothstep`
    /// config without the curve silently moving the number).
    pub progress: f64,
    pub curve: Curve,
    pub target: Mat3,
    pub current: Mat3,
    pub generation: TimerGeneration,
    /// The phase TRUE at `last_utc`, computed from the schedule. See the provenance note
    /// above.
    pub phase: Phase,
    /// The local calendar date at `last_utc`, under the sampled offset.
    pub local_date: NaiveDate,
    /// The sampled civil offset — `FixedOffset`, never `UtcOffset` (chrono 0.4.45
    /// merged the latter away; writing it is `error[E0433]`).
    pub offset: FixedOffset,
    /// The location the schedule is currently resolving sun times for, if any.
    pub location: Option<Location>,
    /// The schedule's own projection, including the STORED phase and the armed deadline.
    pub schedule: ScheduleSnapshot,
    /// The previous `(utc_now, monotonic_elapsed)` pair, when the outer layer supplies a
    /// monotonic source. `None` means skew detection is disabled, not that there was a
    /// discontinuity.
    pub last_obs: Option<(DateTime<Utc>, Duration)>,
}

// ---------------------------------------------------------------------------
// The machine
// ---------------------------------------------------------------------------

/// CORE-7's floor. A fade shorter than this is clamped AND announced. Note what
/// it is and is not: it rules out the degenerate case — 0 has no ramp (`progress`
/// would divide by zero) and a sub-second fade reads as a switch, not a
/// transition — and it is **not** a wire-level distinctness guarantee (see the
/// s24.8 arithmetic at the top of `src/core/fade.rs`).
const MIN_FADE_SECS: u32 = 1;

/// CORE-13. Δ wall-clock vs Δ monotonic above this is a DISCONTINUITY, not jitter:
/// ordinary 20 Hz timer jitter and NTP slew are tens of milliseconds, while a
/// suspend/resume gap is orders of magnitude larger. 2 s sits in the wide empty space
/// between those two populations, so the threshold is not a delicate tuning choice.
/// A named `pub const` so changing it is a one-line, reviewable act.
pub const TOLERATED_SKEW: Duration = Duration::seconds(2);

/// What changed between the previous observation and this one.
///
/// Precedence is **WakeSkew > OffsetChanged > LocalDayRollover**, established by
/// `observe`'s ordering: each later check only assigns if nothing has claimed a verdict
/// yet. A skew supersedes the other two because a wall-clock discontinuity can *cause*
/// an apparent offset change or date rollover, so it has to be diagnosed first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Observation {
    Unchanged,
    LocalDayRollover,
    OffsetChanged,
    WakeSkew,
}

/// `Debug` is derived deliberately: `Engine` is the adapter's boundary value, and an
/// adapter that cannot print the state it just received cannot log it either.
#[derive(Debug)]
pub struct Engine {
    /// The CLAMPED config, not the requested one — see `Engine::new`.
    config: CoreConfig,
    /// The resolved tint, kept as the boundary value an adapter or a `status` surface
    /// reads.
    ///
    /// ⚠️ 01-03 annotated this `#[allow(dead_code, reason = "read from 01-05, which
    /// appends the applied Kelvin to Snapshot"]`. Plan 01-05's `Snapshot` list does NOT in
    /// fact include a Kelvin field, so that promise was not kept and the allow is
    /// restored with an accurate reason rather than left asserting a reader that does not
    /// exist. (`Snapshot.target` is the *matrix* this tint produced, and the APPLIED
    /// Kelvin is already observable through `Notice::KelvinClamped` in `Output.notices`.)
    /// A derived `Debug` does NOT satisfy dead-code analysis — the compiler explicitly
    /// ignores derived impls for this lint — so this needs saying out loud rather than
    /// being rediscovered as a warning.
    #[allow(
        dead_code,
        reason = "the applied Kelvin reaches the outside via Notice::KelvinClamped"
    )]
    tint: TintSpec,
    tint_target: Mat3,
    fade: Fade,
    /// CORE-11/12/13. **THE** scheduler, and the single source of truth for day-vs-night.
    schedule: Schedule,
    /// 04-04: the user's override of `schedule`. Private, owned by the ENGINE —
    /// `AppState` keeps its own copy for reporting, and the loop is what pushes
    /// changes in here via `Input::OverrideChanged`. No shared mutable state.
    override_state: Override,
    /// The generation the stale-callback guard compares against.
    ///
    /// ⚠️ **This is a MIRROR, never a second source of truth.** `Schedule::arm` owns the
    /// counter and increments it; the ONLY write here is the single line inside
    /// `drain_schedule_notices`, which every recompute path already calls. Re-assigning
    /// it at an individual `recompute` / `advance` call site is precisely how the two
    /// counters drift apart — and the drift is silent: the stale guard would compare a
    /// live counter against a frozen one, so the first legitimate callback would read as
    /// stale and **no transition would ever fire**.
    generation: TimerGeneration,
    /// The instant of the most recent observation. A sentinel until the first
    /// `handle`, so `snapshot()` before anything has happened honestly reports
    /// `progress_at(sentinel) == resting_t()`.
    last_utc: DateTime<Utc>,
    /// The last observed offset, written by `observe()` ONLY.
    ///
    /// ⚠️ **The single most fragile invariant in this file.** `observe()` detects a
    /// change by COMPARING `self.offset` against the sample's, so an assignment made
    /// anywhere BEFORE that comparison makes `self.offset != new_offset` permanently
    /// false: `Observation::OffsetChanged` never fires, `Notice::OffsetChanged` never
    /// fires, and CORE-12(c) becomes dead code that still compiles. `offset_changed_
    /// rearm_without_changing_solar_instants` is the test that fails if anyone
    /// re-introduces such an assignment.
    offset: FixedOffset,
    /// The local calendar date at `last_utc`, written by `observe()` ONLY. `NaiveDate::MIN`
    /// is a sentinel that no real observation can equal, so the first observation always
    /// overwrites it.
    local_date: NaiveDate,
    /// The accepted location, mirrored from `Schedule` so `Snapshot` can report it
    /// without reaching into the schedule's private field.
    location: Option<Location>,
    /// The previous `(utc_now, monotonic_elapsed)` pair — CORE-13's skew detector's
    /// whole input.
    ///
    /// RESEARCH's skeleton called this `last_delta`; it is named for what it holds (a
    /// PAIR), not for a pre-computed delta, because the wall side is a `DateTime` and
    /// the monotonic side a `Duration` and only the pair makes the subtraction readable.
    last_obs: Option<(DateTime<Utc>, Duration)>,
    /// Accumulated during `handle`, drained into each `Output` via `mem::take`.
    notices: Vec<Notice>,
}

impl Engine {
    /// Build an inert machine from a validated config.
    ///
    /// Two things happen here that are easy to get wrong, so they are done in this
    /// exact order and both are covered by tests:
    ///
    /// 1. **Both clamps are announced, and they are independent.** A config can be
    ///    in-band Kelvin *and* a 3 s fade, so the two notices are separate clauses.
    /// 2. **The CLAMPED config is what gets stored.** Writing a throwaway copy and
    ///    storing `config` unmodified would leave `TransitionTimerFired` calling
    ///    `Fade::begin` with the *requested* duration, make
    ///    `Notice::FadeDurationClamped { applied_s: 1 }` a lie, and put
    ///    `snapshot().progress` at `1.0` after 0.5 s of ticks instead of `0.5`.
    ///
    /// `CoreConfig` is `Copy`, so reassigning the whole struct is legal and is the
    /// only spelling that cannot mutate a copy and forget.
    ///
    /// The notices are **not** consumed here. They sit in `self.notices` until the
    /// first `handle` drains them into that call's `Output` — which is what makes
    /// them observable at all.
    pub fn new(config: CoreConfig) -> Self {
        // CORE-2: an out-of-band Kelvin is clamped AND announced — "clamped and a
        // warning is logged, not silently accepted" is the whole requirement, and the
        // clamp alone satisfies only half of it. `applied_kelvin()` is the post-clamp
        // value; re-deriving it here would duplicate the clamp and could disagree.
        let tint = TintSpec::from_config(config.tint);
        let mut notices: Vec<Notice> = Vec::new();
        if tint.kelvin_clamped() {
            notices.push(Notice::KelvinClamped {
                requested: config.tint.kelvin,
                applied: tint.applied_kelvin(),
            });
        }
        let tint_target = tint.matrix();

        // CORE-7's 10 s floor. Core defends its own invariant rather than trusting
        // the caller: CORE-14's rejection lives in `src/config.rs`, but core must not
        // be breakable by a short fade reaching it. Kept as a separate clause from
        // the Kelvin notice because the two are independent.
        //
        // 🔴 **THE SAME FLOOR APPLIES TO THE TWO DIRECTIONAL DURATIONS, EACH
        // ANNOUNCED UNDER ITS OWN KEY.** A `warm_secs = 3` that reached core — only
        // reachable from a hand-built `CoreConfig`, because `validate()` rejects it —
        // would step visibly exactly like a short `duration_secs`, and "clamped and a
        // warning is logged" is the whole requirement for both. `key` is what keeps
        // two clamped values distinguishable.
        let requested_s = config.fade.duration_secs;
        let applied_s = requested_s.max(MIN_FADE_SECS);
        if applied_s != requested_s {
            notices.push(Notice::FadeDurationClamped {
                key: "duration_secs",
                requested_s,
                applied_s,
            });
        }

        // The CLAMPED config is what gets STORED, not a copy of it. Writing
        // `let mut faded = config.fade; faded.duration_secs = applied_s;` and then
        // storing `config` unmodified mutates a throwaway copy: `CoreConfig` is
        // `Copy`, so `TransitionTimerFired` would later call
        // `self.fade.begin(…, self.config.fade.duration_for(warm))` with the **requested**
        // duration, `Notice::FadeDurationClamped { applied_s: 1 }` would be a lie,
        // and `a_zero_second_fade_is_clamped_and_warns` would fail — after
        // 0.5 s of ticks `snapshot().progress` would be `1.0`, not `0.5`. Reassign the
        // whole `CoreConfig`, which is legal precisely because it is `Copy`.
        let mut clamped = config;
        clamped.fade.duration_secs = applied_s;
        // The two directional durations, clamped and announced the same way. `None`
        // stays `None` — absence is resolved at the READ (`duration_for`), so it must
        // not be frozen into a `Some` here, or a later change to the base would not
        // propagate to the direction that omitted its own key.
        for (key, slot) in [
            ("warm_secs", &mut clamped.fade.warm_secs),
            ("cool_secs", &mut clamped.fade.cool_secs),
        ] {
            let Some(requested) = *slot else { continue };
            let applied = requested.max(MIN_FADE_SECS);
            if applied != requested {
                notices.push(Notice::FadeDurationClamped {
                    key,
                    requested_s: requested,
                    applied_s: applied,
                });
            }
            *slot = Some(applied);
        }

        // CORE-8: the curve has to reach the evaluator here, or `smoothstep` from
        // config would be silently evaluated as `linear`. `Fade::idle()` starts at
        // `Curve::Linear` and nothing else writes it, so this line is the only thing
        // that makes the config's curve spelling mean anything.
        let mut fade = Fade::idle();
        fade.set_curve(clamped.fade.curve.into());

        // `config.schedule` is the validated `[schedule]` section (01-01's
        // `ScheduleConfig`, filled in by 01-06's `validate()`). Applying it here is what
        // makes `ScheduleKind::Manual` reachable AT ALL — without these two lines, mode/
        // on/off are parsed, validated, and then discarded, and the phase goal ("a
        // validated `Config` plus a timestamp becomes a per-output `Mat3`") would have no
        // config-to-schedule path whatsoever.
        //
        // ⚠️ Only `mode == Manual` acts. In `Auto` the wall-clock rules are ignored, which
        // is why `ScheduleConfig`'s default `on`/`off` are documented as placeholders.
        let mut schedule = Schedule::unresolved();
        if clamped.schedule.mode == ScheduleMode::Manual {
            schedule.set_manual(clamped.schedule.on, clamped.schedule.off);
        }

        Self {
            config: clamped,
            tint,
            tint_target,
            fade,
            schedule,
            // CONTROL-6: a fresh process has no override. It is NOT read from
            // disk, so a restart cannot inherit yesterday's warm screen.
            override_state: Override::None,
            generation: TimerGeneration(0),
            last_utc: DateTime::from_timestamp(0, 0).expect("epoch is representable"),
            offset: FixedOffset::east_opt(0).expect("UTC offset is representable"),
            // `NaiveDate::MIN` rather than a plausible-looking sentinel like the epoch:
            // it is outside the representable range of any real observation, so the first
            // one ALWAYS overwrites it and a rollover can never be missed by accident.
            local_date: NaiveDate::MIN,
            location: None,
            last_obs: None,
            notices,
        }
    }

    /// 🔴 **05-06 / LOCATION-9 — the engine's whole participation in the elevation re-plumb: ONE
    /// delegation of six lines or fewer, and nothing else.**
    ///
    /// No new [`Input`] variant, no new or edited match arm (`Input::LocationAccepted`'s arm is
    /// untouched and is NOT where this is called), no change to [`Engine::new`], `handle`,
    /// `snapshot`, [`TimerGeneration`] or any fade behaviour. The angles are configuration: they are
    /// installed once by `src/daemon.rs` at startup, before the first recompute, so the first armed
    /// deadline already carries them.
    ///
    /// Like [`crate::core::schedule::Schedule::set_event_angles`], this is set-only — it does not
    /// arm, does not emit a `Notice` and does not advance `generation`.
    pub fn set_event_angles(&mut self, rise: SolarAngle, set: SolarAngle) {
        self.schedule.set_event_angles(rise, set);
    }

    /// **THE ONLY** state-transition entry point.
    ///
    /// Every arm must REACH the final `Output`. That is the whole reason the
    /// stale-generation arm below does not `return` early.
    pub fn handle(&mut self, input: Input) -> Output {
        // ONE call, BEFORE the match. `observe()` is the only writer of `self.offset`,
        // `self.local_date` and `self.last_obs` — and it must run before ANY arm reads
        // them, or every arm would need its own call and could be forgotten. Every arm
        // therefore observes the sample even though most ignore the returned
        // `Observation`; that is the entire point of a single choke point.
        let observed = sample_of(&input);
        let what = self.observe(observed);

        // ⚠️ Both are declared `mut` and seeded `None`, and the match is now purely a
        // sequence of assignments. `None` is the MEANINGFUL value "no transition timer" /
        // "no compositor update" (= the adapter cancels its slot / sends nothing), so an
        // arm that deliberately does nothing leaves the seed in place. Those seeds ARE
        // read on exactly those paths, which is what keeps `unused_assignments` quiet
        // under `-D warnings`.
        let (mut out_timer, mut out_frame) = (None, None);
        match input {
            Input::Startup(_) => {
                // CORE-12's startup trigger: resolve the day's schedule and publish the
                // first deadline. With no location there is nothing to arm and the intent
                // stays `None` — see `location_accepted_recomputes_and_rearms`.
                self.schedule.recompute(
                    RecomputeReason::Startup,
                    observed.utc_now,
                    observed.offset,
                );
                self.drain_schedule_notices();
                out_timer = self.schedule.transition();
                // EXPLICIT identity apply, kept from 01-03. The daemon must ASSERT a
                // known state at startup rather than assume one — "the compositor is
                // neutral because nothing has set it yet" is not the same claim as "we
                // set it neutral".
                out_frame = Some(Frame {
                    matrix: Mat3::IDENTITY,
                    domain: ColorDomain::LinearLight,
                    progress: 0.0,
                });
            }
            Input::TransitionTimerFired {
                generation,
                observed: _,
            } => {
                // `observed: _` because the prologue already destructured the sample
                // into `observed`; writing `observed` in the pattern would shadow it and
                // be an unused-binding warning.
                if generation == self.generation {
                    // CORE-11: the schedule owns the phase, so `advance` flips it and
                    // re-arms for the OTHER side. Calling only `fade.begin` would leave
                    // `Schedule.next` at the deadline that has JUST FIRED — a timer
                    // pointing into the past, which the adapter cannot honour. That is
                    // the whole content of
                    // `firing_the_transition_timer_arms_a_timer_for_the_next_transition`.
                    //
                    // CORE-11/one-timer: `observed.utc_now`, NOT the nominal deadline, is
                    // authoritative, so late delivery degrades gracefully instead of
                    // jumping.
                    //
                    // `what` is intentionally NOT consulted here: an offset change
                    // observed on the same callback is already handled, because `advance`
                    // re-resolves manual wall-clock rules itself against
                    // `observed.offset`.
                    self.schedule.advance(observed.utc_now, observed.offset);
                    self.drain_schedule_notices();
                    // 🔴 **09-02 / audit F2 — THE TARGET IS CHOSEN BY PHASE, NOT FIXED.**
                    // Until this plan the arm always faded toward `self.tint_target`, so a
                    // scheduled `off` boundary never cooled the screen and `desired`
                    // (which mirrors this table through `(override_state, phase)`) read
                    // warm all day.
                    //
                    // `phase_at` is read EXACTLY as `snap_after_discontinuity` reads it:
                    // the phase TRUE AT the observed instant, never the phase a stale
                    // deadline would have implied. For a Manual rule that is the stored
                    // phase `resolve_next` just derived from the wall-clock rules; for an
                    // Auto one it is today's solar window's half-open answer.
                    //
                    // The table is `Input::OverrideChanged`'s, the same pin model:
                    //
                    //     wants_tint(night)  -> tint_target
                    //     otherwise          -> Mat3::IDENTITY
                    //
                    // i.e. `None` follows the phase (the `off`/rise side cools), while
                    // a pin imposes its own value in either lifetime.
                    //
                    // `fade.begin` FOLLOWS `schedule.advance`, never the reverse: `advance`
                    // may have changed which phase we are in, and the fade must anchor at
                    // the instant that is actually current. Reading the phase BEFORE the
                    // advance would pick the half the boundary just LEFT.
                    let night = self.schedule.phase_at(observed.utc_now) == Phase::Night;
                    // THE pin-model table, in one predicate: `None` follows the phase, a
                    // pin imposes its own value. `wants_tint` is shared with the other two
                    // target arms and with `AppState::desired_matrix`.
                    let target = if self.override_state.wants_tint(night) {
                        self.tint_target
                    } else {
                        Mat3::IDENTITY
                    };
                    // 🔴 **THE DIRECTION PICKS THE DURATION.** A target that IS the
                    // tint target is a WARMING fade and takes `warm_secs`; the
                    // identity target is a COOLING fade and takes `cool_secs`. Both
                    // fall back to `duration_secs` through the one resolver, so a
                    // config that sets neither behaves exactly as it did before the
                    // keys existed.
                    //
                    // ⚠️ **AND THE SAME-TARGET GUARD IS LOAD-BEARING — `begin` IS
                    // `retarget`, AND A RETARGET TO THE SAME TARGET IS NOT A NO-OP.**
                    // A sunset that arrives while the screen is already warm (the
                    // machine's endpoint IS `tint_target`) must not re-anchor: an
                    // unconditional `begin` would restart `progress` at 0.0, clear the
                    // dedup baseline and report `FadingIn` for a phantom "warming" for
                    // the whole `warm_secs`, for a matrix that never moves. The
                    // `OverrideChanged` and `LocationAccepted` arms carry the same
                    // guard for the same reason; `Fade::target()` is the machine's own
                    // endpoint read. The re-arm and the frame below stay
                    // unconditional: a fired boundary re-asserts the current state
                    // either way.
                    if self.fade.target() != target {
                        let warm = target == self.tint_target;
                        self.fade.begin(
                            target,
                            observed.utc_now,
                            self.config.fade.duration_for(warm),
                        );
                    }
                    out_timer = self.schedule.transition();
                    out_frame = Some(self.snap_frame(observed.utc_now));
                } else {
                    // Stale callback: ignored — no error, no frame, no re-arm.
                    //
                    // ⚠️ **NO EARLY RETURN.** `Output`'s notices come from
                    // `mem::take(&mut self.notices)`, so an early return would build an
                    // empty `Vec` and silently DISCARD the notice pushed here — and two
                    // tests (this plan's `stale_generation_after_a_recompute_is_ignored`
                    // and 01-03's `stale_generation_is_silently_ignored`) assert it is
                    // observable. This `else` IS what the plan means by a "no-else
                    // fall-through": `out_timer` and `out_frame` keep their `None` seeds.
                    self.notices.push(Notice::StaleTimerIgnored {
                        got: generation,
                        current: self.generation,
                    });
                }
            }
            Input::FadeTick { observed: _ } => {
                // `observe()` already ran in the prologue; `what` is its verdict.
                match what {
                    Observation::WakeSkew => {
                        // A skew is a skew however it is noticed — identical CORE-13 path.
                        let (t, frame) =
                            self.snap_after_discontinuity(observed, RecomputeReason::WakeSkew);
                        out_timer = t;
                        out_frame = Some(frame);
                    }
                    Observation::LocalDayRollover => {
                        if self
                            .schedule
                            .refresh_on_local_day_rollover(observed.utc_now, observed.offset)
                        {
                            self.drain_schedule_notices();
                            out_timer = self.schedule.transition();
                            out_frame = Some(self.snap_frame(observed.utc_now));
                        } else if let Some(frame) = self.fade.poll(observed.utc_now) {
                            // A rollover with nothing to recompute is still an
                            // observation the fade must SEE, so the tick is polled either
                            // way rather than swallowed.
                            out_frame = Some(frame);
                        }
                    }
                    Observation::OffsetChanged => {
                        // CORE-12(c) on the DETECTED path — the `Input::OffsetChanged`
                        // arm below is the ANNOUNCED one, and both reach the same
                        // `recompute`.
                        self.schedule.recompute(
                            RecomputeReason::OffsetChanged,
                            observed.utc_now,
                            observed.offset,
                        );
                        self.drain_schedule_notices();
                        out_timer = self.schedule.transition();
                        out_frame = Some(self.snap_frame(observed.utc_now));
                    }
                    Observation::Unchanged => {
                        // A tick with no in-flight fade produces NO frame, and a tick that
                        // reproduces the last emitted matrix produces no frame either
                        // (CORE-7, re-expressed). See `src/core/fade.rs` for the honest
                        // account of what that dedup does and does not achieve.
                        if let Some(frame) = self.fade.poll(observed.utc_now) {
                            out_frame = Some(frame);
                        }
                    }
                }
            }
            Input::Resumed { observed: _ } => {
                // CORE-13, in CONTEXT's mandated order: recompute the schedule, then
                // evaluate the intended phase at `utc_now`, then emit a SNAPPED frame,
                // then replace the timer intent. Never finish a stale fade; never freeze
                // mid-fade; never resume "the remaining duration".
                //
                // (`observe()` already ran in the prologue — do not call it again.)
                let (t, frame) = self.snap_after_discontinuity(observed, RecomputeReason::WakeSkew);
                out_timer = t;
                out_frame = Some(frame);
            }
            Input::LocationAccepted {
                location,
                observed: _,
            } => {
                // CORE-12(a).
                self.location = Some(location);
                self.schedule.set_location(location);
                self.schedule.recompute(
                    RecomputeReason::LocationAccepted,
                    observed.utc_now,
                    observed.offset,
                );
                self.drain_schedule_notices();
                out_timer = self.schedule.transition();
                // 🔴 **09-02's PHASE TABLE, REACHED FROM THE LOCATION PATH — AND THE
                // LIVE BUG THIS CLOSES.**
                //
                // MEASURED on a real daemon: meredian started with no location, so the
                // schedule rested on its stored `Phase::Night` and the startup snap
                // warmed the screen. The first GeoClue fix arrived seconds later;
                // `recompute` flipped the phase to Day, `desired` became `neutral` —
                // and the screen stayed WARM, because nothing re-aimed the fade. The
                // user saw a night tint persist through a sunlit morning until the
                // next scheduled boundary, hours away.
                //
                // The table is `TransitionTimerFired`'s, EXACTLY: `wants_tint(night)`
                // chooses between the tint and the identity. `night` is read the
                // same way: the phase TRUE AT the observed instant, AFTER the
                // recompute above, never the stored phase the location just changed
                // the meaning of. A location change can cross a solar boundary in
                // either direction, so both rows are live here, not just the flip
                // toward identity.
                let night = self.schedule.phase_at(observed.utc_now) == Phase::Night;
                // The same predicate as `TransitionTimerFired` and `OverrideChanged`:
                // `None` follows the phase, a pin imposes its own value.
                let target = if self.override_state.wants_tint(night) {
                    self.tint_target
                } else {
                    Mat3::IDENTITY
                };
                // ⚠️ **THE COMPARISON IS LOAD-BEARING — `retarget` TO THE SAME TARGET
                // IS NOT A NO-OP.** It re-anchors the fade (`state` becomes
                // `FadingIn`, `progress` restarts at 0.0) and clears the
                // `last_emitted` baseline, so a routine fix that does NOT move the
                // phase would emit redundant frames and report a fade in flight for a
                // matrix that never moves. `Fade::target()` is the read of the
                // machine's own endpoint; see its doc for the three observables.
                //
                // CORE-9 shape, mirrored from `Input::OverrideChanged`: `retarget`
                // reads the CURRENT INTERPOLATED MATRIX as `from`, so a fix that
                // arrives mid-fade turns smoothly from wherever the ramp is instead
                // of jumping. The frame below still re-asserts the reconcile state
                // either way, which is the pre-existing behaviour.
                //
                // 🔴 The duration follows the DIRECTION, exactly as the transition
                // arm's does: this retarget's target comes from the same
                // `(override_state, night)` table, so a fix that re-aims the fade
                // toward the tint warms at `warm_secs` and one that re-aims it at the
                // identity cools at `cool_secs`.
                let warm = target == self.tint_target;
                if self.fade.target() != target {
                    self.fade.retarget(
                        target,
                        observed.utc_now,
                        self.config.fade.duration_for(warm),
                    );
                }
                out_frame = Some(self.snap_frame(observed.utc_now));
            }
            Input::OverrideChanged {
                override_state: new,
                observed,
            } => {
                // (`observe()` already ran in the prologue — do not call it again, and
                // use the PROLOGUE's `observed` local, never a second clock sample.)
                //
                // 🔴 CONTROL-5's decided table, now expressed by the pin model. The
                // TARGET is `wants_tint(night)` and the TIMER depends only on the
                // LIFETIME:
                //
                //     pin                  target              timer
                //     ------------------   -----------------   ---------
                //     None                 warm iff Night      armed
                //     Pin { Warm,    _ }   tint_target         ephemeral armed / standing SUPPRESSED
                //     Pin { Neutral, _ }   Mat3::IDENTITY      ephemeral armed / standing SUPPRESSED
                //
                // ⚠️ THE `None` ROW IS PHASE-DEPENDENT, EXACTLY LIKE THE TWO OTHER
                // ARMS (`TransitionTimerFired` and `LocationAccepted`). An earlier
                // version made "on" mean "tint NOW" regardless of the schedule. That
                // made the engine's target disagree with the daemon's own
                // `desired_matrix` — which IS phase-aware — so a daytime "on" warmed
                // the screen while `meredian status --json` still reported
                // `desired = neutral`. The Noctalia tile then showed "Neutral" over a
                // red screen, and clicking it sent another "on": a no-op, because the
                // engine had already reached its target. The composite table is now
                // the SAME in all three arms, so status and pixels cannot diverge.
                //
                // ⚠️ `Override::enabled()` is TRUE for an ephemeral pin, so `enabled()`
                // may NOT be used to pick the TARGET — that is exactly the boolean-fold
                // mistake that made `Toggle` perform the forbidden transition in 04-01.
                // `is_standing()` IS the right predicate for the TIMER, because that is
                // precisely what standing means.
                self.override_state = new;
                let night = self.schedule.phase_at(observed.utc_now) == Phase::Night;
                let target = if new.wants_tint(night) {
                    self.tint_target
                } else {
                    Mat3::IDENTITY
                };
                // CORE-9: `retarget` reads the CURRENT INTERPOLATED MATRIX as `from`,
                // so a second rapid toggle reverses from wherever `t` is (CONTROL-9).
                //
                // 🔴 The duration follows the DIRECTION: a target that is the tint
                // warms at `warm_secs`; one that is the identity cools at `cool_secs`.
                //
                // ⚠️ **AND THE SAME-TARGET GUARD IS LOAD-BEARING — `retarget` TO THE
                // TARGET THE MACHINE ALREADY HOLDS IS NOT A NO-OP.** A day-time `off`
                // pressed while the screen is already neutral asked for the state the
                // machine already holds; retargeting anyway would re-anchor the fade,
                // restart `progress` at 0.0, clear the dedup baseline and report
                // `FadingOut` for a full `cool_secs` — a phantom "cooling" a
                // status/plugin consumer would read as a real fade while no pixels
                // move. `Fade::target()` is the machine's own endpoint, and the
                // `LocationAccepted` arm above holds the identical comparison for the
                // identical three observables.
                if self.fade.target() != target {
                    let warm = target == self.tint_target;
                    self.fade.retarget(
                        target,
                        observed.utc_now,
                        self.config.fade.duration_for(warm),
                    );
                }
                out_frame = Some(self.snap_frame(observed.utc_now));
                if new.is_standing() {
                    // SUPPRESS. `out_timer` keeps its `None` seed, and `None` is the
                    // MEANINGFUL value here ("cancel your transition slot"), not
                    // "nothing happened" — CORE-11 depends on the difference. The
                    // schedule is NOT re-armed, so no deadline can fire and nothing
                    // can move the screen until the standing pin is lifted.
                    //
                    // ⚠️ NO `schedule.recompute(...)` HERE, and that is deliberate: a
                    // new `RecomputeReason` variant would be a THIRD edit to `src/core/`
                    // and CORRECTION #4 permits exactly two items. The schedule keeps
                    // whatever it already resolved; we only decline to ARM it.
                } else {
                    out_timer = self.schedule.transition();
                }
            }
            Input::OffsetChanged { observed: _ } => {
                // CORE-12(c), the ANNOUNCED path. Manual `NaiveTime` rules are
                // RE-RESOLVED by this recompute; solar `DateTime<Utc>` instants are not
                // re-shifted by it.
                self.schedule.recompute(
                    RecomputeReason::OffsetChanged,
                    observed.utc_now,
                    observed.offset,
                );
                self.drain_schedule_notices();
                out_timer = self.schedule.transition();
                out_frame = Some(self.snap_frame(observed.utc_now));
            }
        }

        Output {
            transition_timer: out_timer,
            frame: out_frame,
            // `mem::take` empties the buffer, which is exactly why `Engine::new`'s
            // pending clamp notices survive until the first `handle` and appear in
            // THAT call's output rather than being lost at construction.
            notices: std::mem::take(&mut self.notices),
        }
    }

    /// Inspectable state. Note `progress` is recomputed from
    /// `(now − anchor) / duration` on every call and `current` from the same
    /// instant — never a tick count, never a cached remainder.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            fade: self.fade.state(self.last_utc),
            progress: self.fade.progress_at(self.last_utc),
            curve: self.config.fade.curve.into(),
            target: self.tint_target,
            current: self.fade.matrix_at(self.last_utc),
            generation: self.generation,
            // Provenance documented on `Snapshot`: the schedule is the ONLY source of
            // truth for day-vs-night, and this is a COMPUTED read of it.
            phase: self.schedule.phase_at(self.last_utc),
            local_date: self.local_date,
            offset: self.offset,
            location: self.location,
            schedule: self.schedule.snapshot(),
            last_obs: self.last_obs,
        }
    }

    /// One frame at `now`, from whatever the fade currently evaluates to.
    fn snap_frame(&self, now: DateTime<Utc>) -> Frame {
        Frame {
            matrix: self.fade.matrix_at(now),
            domain: ColorDomain::LinearLight,
            progress: self.fade.progress(now).clamp(0.0, 1.0),
        }
    }

    /// CORE-13's four steps, in CONTEXT's order, defined in **ONE** place.
    ///
    /// CONTEXT: "recompute the schedule if local date or offset changed → evaluate the
    /// intended phase at `utc_now` → emit a SNAPPED frame → replace the timer intent with
    /// the next transition."
    ///
    /// Returns `(Option<TransitionTimer>, Frame)`.
    ///
    /// **Why step 3 makes the headline assertion provable rather than hoped for.**
    /// `Fade::snap_to` CLEARS `anchor`, and `Fade::progress_at` returns `resting_t()`
    /// when `anchor` is `None` — and `resting_t()` is `0.0` or `1.0` and nothing else. So
    /// `snapshot().progress` after a snap is *structurally* in `{0.0, 1.0}`; that is what
    /// makes `wake_from_suspend_snaps_to_the_phase_the_schedule_says`'s assertion
    /// "progress is 0.0 or 1.0, not ≈ 0.4" a consequence of the mechanism rather than a
    /// lucky value.
    ///
    /// **Why step 2 must read the phase at `utc_now`.** It feeds `night` from
    /// `schedule.phase_at(t.utc_now)` — the phase true at the observed instant, never the
    /// phase a stale deadline would have implied. That is what makes the snap land on the
    /// side the schedule actually believes, and therefore what makes "current == target
    /// iff the schedule says Night" follow.
    fn snap_after_discontinuity(
        &mut self,
        t: TimeSample,
        reason: RecomputeReason,
    ) -> (Option<TransitionTimer>, Frame) {
        // 1. recompute the schedule (observe() already detected whether it changed)
        self.schedule.recompute(reason, t.utc_now, t.offset);
        self.drain_schedule_notices();
        // 2. evaluate the intended phase at `utc_now` — never at a stale deadline
        let night = self.schedule.phase_at(t.utc_now) == Phase::Night;
        // 3. emit a SNAPPED frame: abandon the in-flight fade, no residual progress.
        //
        // 🔴 THE OVERRIDE IS PART OF THE SNAP, not just the phase. A resume while a
        // NEUTRAL pin is standing must snap to NEUTRAL even at night: otherwise the
        // screen turns red while `status` says `desired = neutral`, and the tile reports
        // "Neutral" over a warm screen. The pin model makes this the same
        // `wants_tint(night)` predicate as every target arm, so a WARM pin snaps warm by
        // day too — the symmetric case the old `== None && night` could not express.
        let warm = self.override_state.wants_tint(night);
        self.fade.snap_to(warm, self.tint_target);
        // 4. replace the timer intent with the next transition
        (self.schedule.transition(), self.snap_frame(t.utc_now))
    }

    /// The ONLY place `Engine.generation` is written, and the ONLY path by which the
    /// schedule's notices reach `Output`.
    ///
    /// `Schedule::arm` owns the counter; this MIRRORS it. Every recompute path in
    /// `handle` — `Startup`, `TransitionTimerFired`, `LocationAccepted`, `OffsetChanged`,
    /// the `FadeTick` rollover / offset branches, and `snap_after_discontinuity` — calls
    /// this, so there is no path that can arm a deadline without the generation being
    /// brought along with it.
    ///
    /// ⚠️ Do NOT move the first line into an individual call site. That is precisely how
    /// the two counters drift apart again, and the failure is SILENT: the guard would
    /// compare a live counter against a frozen one, so the first legitimate callback
    /// would read as stale and **no transition would ever fire**.
    fn drain_schedule_notices(&mut self) {
        // ONE counter, read by BOTH the stale-callback guard and `Snapshot.generation`.
        self.generation = self.schedule.generation();
        self.notices.extend(self.schedule.take_notices());
    }

    /// Pure observation bookkeeping. Always run, before dispatch, by `handle`'s prologue.
    ///
    /// This is the SOLE writer of `self.offset`, `self.local_date` and `self.last_obs`,
    /// and the sole detector of all three `Observation` conditions. Nothing else in the
    /// file compares or assigns them.
    ///
    /// ⚠️ `monotonic_elapsed: None` (the very first sample, or an outer layer with no
    /// monotonic source at all) simply DISABLES skew detection for that observation. It
    /// is not a report of a discontinuity, and reporting one would fire CORE-13's snap on
    /// a machine that has no way to know whether time moved.
    fn observe(&mut self, t: TimeSample) -> Observation {
        let mut what = Observation::Unchanged;

        // ---- CORE-13: wall-clock vs monotonic discontinuity ----
        if let Some(mono) = t.monotonic_elapsed {
            if let Some((prev_utc, prev_mono)) = self.last_obs {
                let skew_ms = ((t.utc_now - prev_utc) - (mono - prev_mono)).num_milliseconds();
                if skew_ms.abs() > TOLERATED_SKEW.num_milliseconds() {
                    what = Observation::WakeSkew;
                    self.notices.push(Notice::WakeSkewDetected {
                        wall_minus_mono: Duration::milliseconds(skew_ms),
                    });
                }
            }
            self.last_obs = Some((t.utc_now, mono));
        }

        self.last_utc = t.utc_now;

        // ---- CORE-12(c): civil offset change ----
        // `TimeSample::offset` is ALREADY a `FixedOffset`, so this is a MOVE, not a
        // conversion: there is nothing to `.into()`. A `UtcOffset` alias does not exist
        // in chrono 0.4.45.
        let new_offset: FixedOffset = t.offset;
        if self.offset != new_offset {
            if what == Observation::Unchanged {
                what = Observation::OffsetChanged;
            }
            self.notices.push(Notice::OffsetChanged {
                from: self.offset,
                to: new_offset,
            });
            self.offset = new_offset;
        }

        // ---- CORE-12(b): local calendar day rollover ----
        let local = t.utc_now.with_timezone(&t.offset).date_naive();
        if self.local_date != local {
            if what == Observation::Unchanged {
                what = Observation::LocalDayRollover;
            }
            self.local_date = local;
        }

        what
    }
}

/// Extract the `TimeSample` an `Input` carries.
///
/// A **free function** taking `&Input`, matching by REFERENCE: matching `input` by value
/// here and then `match input` again in `handle` would move it, and the second `match`
/// would not compile. Extracting it BEFORE the match that consumes `input` is what lets
/// the prologue observe the sample while the arms still destructure `input`.
fn sample_of(input: &Input) -> TimeSample {
    match input {
        Input::Startup(t)
        | Input::FadeTick { observed: t }
        | Input::Resumed { observed: t }
        | Input::LocationAccepted { observed: t, .. }
        | Input::OffsetChanged { observed: t }
        // 04-04's variant carries a sample like every other inward variant, so it
        // belongs in this OR-PATTERN rather than a new arm. A separate arm would
        // be a second, easier-to-forget place to add the next variant.
        | Input::OverrideChanged { observed: t, .. } => *t,
        Input::TransitionTimerFired { observed, .. } => *observed,
    }
}
// ---------------------------------------------------------------------------
// Integration tests — the seam tested where it is defined
// ---------------------------------------------------------------------------

#[cfg(test)]
mod integration_tests {
    use super::*;

    use std::collections::BTreeMap;

    use chrono::TimeDelta;

    use crate::core::testkit;
    use crate::core::{CurveKind, FadeConfig, ScheduleConfig, TintConfig};

    fn ten() -> Duration {
        Duration::seconds(10)
    }

    /// Every field spelled out. Struct-update syntax (`..`) needs a base expression,
    /// so `TintConfig { kelvin: 20000.0, .. }` is a PARSE error (`E0797`), never
    /// reaching type checking; and `..Default::default()` is unavailable because
    /// `FadeConfig` has no `Default` impl and `src/core/mod.rs` is frozen. If a future
    /// `CoreConfig` field is added, this helper is the one place to update.
    fn config(kelvin: f64, duration_secs: u32, curve: CurveKind) -> CoreConfig {
        CoreConfig {
            tint: TintConfig {
                kelvin,
                intensity: 1.0,
                multipliers: None,
                preserve_luminance: false,
                matrix: None,
            },
            fade: FadeConfig {
                duration_secs,
                warm_secs: None,
                cool_secs: None,
                curve,
            },
            schedule: ScheduleConfig::default(),
        }
    }

    /// 4500 K, not 6600 K. 6600 K is only NEAR neutral: 01-02 measured green landing at
    /// `0.9869`, not `1.0`, because Helland's `t >= 66` high branch applies there. A
    /// near-neutral target makes every "the fade reached its target" assertion weak,
    /// because the target is nearly the identity the fade starts from.
    fn test_config() -> CoreConfig {
        config(4500.0, 10, CurveKind::Smoothstep)
    }

    /// Returns the `Output`, because `Engine::new`'s pending clamp notices are drained
    /// by whichever `handle` call happens to be FIRST — which for these tests is this one.
    fn startup(engine: &mut Engine, base: DateTime<Utc>) -> Output {
        engine.handle(Input::Startup(testkit::sample(base, Duration::zero())))
    }

    /// Arm the fade the way the adapter would: a transition callback carrying the
    /// CURRENT generation.
    fn arm(engine: &mut Engine, base: DateTime<Utc>) -> Output {
        let generation = engine.snapshot().generation;
        engine.handle(Input::TransitionTimerFired {
            generation,
            observed: testkit::sample(base, Duration::zero()),
        })
    }

    /// London, the mid-latitude site `schedule_tests` uses (`51.5074, -0.1278`).
    fn london() -> Location {
        Location {
            lat: 51.5074,
            lon: -0.1278,
        }
    }

    /// 🔴 **09-02 — GIVE THE FIXTURE A PHASE THE TARGET TABLE CAN READ.**
    ///
    /// Before 09-02 the `TransitionTimerFired` arm faded toward `tint_target`
    /// UNCONDITIONALLY, so a location-less `Auto` engine could be "fired" with no
    /// schedule behind it and still produce a fade toward the tint. The arm is now
    /// phase-dependent, and an `Auto` schedule with no location has NOTHING to derive a
    /// phase from: `Schedule::advance`'s flip leaves it `Day` and the table correctly
    /// refuses the tint — which is the F2 fix working, not a fixture bug.
    ///
    /// Seeding London at `base` (2025-01-01T00:00:00Z, before the 08:06Z sunrise, so
    /// `Night`) gives the fixture a real phase and a real armed deadline, so `arm` still
    /// means "a transition starts the fade toward the tint". The tests that call this
    /// keep their own properties unchanged: curve, retarget continuity, clamp
    /// arithmetic, irregular-clock equality, the terminal matrix, and night arrival.
    fn seed_night(engine: &mut Engine, base: DateTime<Utc>) {
        engine.handle(Input::LocationAccepted {
            location: london(),
            observed: testkit::sample(base, Duration::zero()),
        });
    }

    // ------------------------------------------------------------ CORE-6/7/8 --

    #[test]
    fn fade_reaches_night_exactly_at_anchor_plus_duration() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        seed_night(&mut engine, base);
        arm(&mut engine, base);

        let mut last = None;
        for s in testkit::uniform_series(base, ten()) {
            if let Some(frame) = engine.handle(Input::FadeTick { observed: s }).frame {
                last = Some(frame);
            }
        }

        // `uniform_series` is 200 steps of 50 ms, i.e. it stops at 9 950 ms — ONE STEP
        // SHORT of the deadline. Drive the final step explicitly, which is what makes
        // this test's name true rather than approximately true: transcribing
        // RESEARCH §D.1 verbatim leaves `progress == 0.995`, not `1.0`.
        let at_deadline = testkit::sample(base, ten());
        if let Some(frame) = engine
            .handle(Input::FadeTick {
                observed: at_deadline,
            })
            .frame
        {
            last = Some(frame);
        }

        let snap = engine.snapshot();
        assert_eq!(snap.fade, FadeState::Night, "an arrived fade-in is Night");
        assert_eq!(snap.progress, 1.0, "t is exactly 1.0 at anchor + duration");
        assert_eq!(
            snap.current, snap.target,
            "endpoint exactness, through the Engine"
        );

        let last = last.expect("the fade emitted frames");
        assert_eq!(last.matrix, snap.target);
        assert_eq!(last.progress, 1.0);
        assert_eq!(last.domain, ColorDomain::LinearLight);
    }

    /// **P-8 RETIREMENT.** The claim being retired: *"per-tick `dt` is never
    /// integrated"*. So `t` must depend only on `(now − anchor, duration, curve)` —
    /// not on **how many** samples arrived and not **in what order**.
    ///
    /// `Mat3` is `[f64; 9]` with a derived `PartialEq`, so `assert_eq!` here is an
    /// exact bitwise comparison. A tolerance-based comparison would PASS this test
    /// while `dt` was being integrated and drifting by 1e-16 per tick, which is the
    /// entire thing being retired.
    #[test]
    fn p8_irregular_clock_matches_uniform_clock_exactly() {
        let base = testkit::base();

        // Run one fade from a supplied sample stream and collect the emitted matrices
        // keyed on the SOURCE INSTANT (`s.utc_now`), never on a field of `Frame` —
        // `Frame` stays minimal and the instant travels in the test's key.
        fn run(series: Vec<TimeSample>) -> (Engine, BTreeMap<i64, Mat3>, Snapshot) {
            let base = testkit::base();
            let mut e = Engine::new(test_config());
            startup(&mut e, base);
            seed_night(&mut e, base);
            arm(&mut e, base);

            let mut frames: BTreeMap<i64, Mat3> = BTreeMap::new();
            for s in series {
                if let Some(f) = e.handle(Input::FadeTick { observed: s }).frame {
                    frames.insert(s.utc_now.timestamp_millis(), f.matrix);
                }
            }
            // Where the series left us — for the jittered run that is 3 s PAST the
            // deadline, which is the clamp proof.
            let after_series = e.snapshot();

            // Drive BOTH runs to the same terminal instant, so "terminal state
            // matches" compares like with like. (RESEARCH §D.2 compares the terminal
            // snapshots directly, which cannot hold: the uniform series stops at
            // 9 950 ms at t = 0.995 while the jittered overshoot has already reached
            // t = 1.0. The overshoot is the point of the jittered stream, so the fix
            // is to bring the uniform run to the deadline, not to delete the
            // overshoot.)
            let _ = e.handle(Input::FadeTick {
                observed: testkit::sample(base, ten()),
            });
            (e, frames, after_series)
        }

        let (a, a_frames, _) = run(testkit::uniform_series(base, ten()));
        let (b, b_frames, b_after_series) = run(testkit::jittered_series(base, ten()));

        // (0) The overshoot really did arrive, and really did clamp.
        assert!(
            b_after_series.progress == 1.0,
            "a sample 3 s past the deadline must clamp to t = 1.0, got {}",
            b_after_series.progress
        );
        assert_eq!(b_after_series.current, b_after_series.target);

        // (1) Every instant the uniform run observed, the irregular run observed too.
        for instant in a_frames.keys() {
            assert!(
                b_frames.contains_key(instant),
                "irregular run never observed utc+{instant}ms"
            );
        }
        assert!(
            a_frames.len() >= 200,
            "sanity: the uniform run must really emit per-tick frames, got {}",
            a_frames.len()
        );

        // (2) ...and produced a BIT-IDENTICAL matrix there.
        for (instant, mat) in &a_frames {
            assert_eq!(
                mat, &b_frames[instant],
                "matrix diverged at utc+{instant}ms"
            );
        }

        // (3) Terminal state matches: fade, progress, current.
        let (sa, sb) = (a.snapshot(), b.snapshot());
        assert_eq!(sa.fade, sb.fade);
        assert_eq!(sa.progress, sb.progress);
        assert_eq!(sa.current, sb.current);
        assert_eq!(sa.current, sa.target);
        assert_eq!(sb.current, sb.target);
        assert_eq!(sa.progress, 1.0);
    }

    // ---------------------------------------------------------------- CORE-9 --

    /// Through the **Engine**, not `Fade` directly: a retarget mid-fade must not move
    /// the matrix by one ulp. `Mat3::lerp` is endpoint-exact by construction, so
    /// `assert_eq!` is the right instrument and a tolerance would hide the defect this
    /// requirement exists to prevent (a visible jump).
    #[test]
    fn retarget_mid_fade_resumes_from_current_t() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        seed_night(&mut engine, base);
        arm(&mut engine, base);

        // Tick to roughly t = 0.4.
        let mid = testkit::sample(base, TimeDelta::milliseconds(4000));
        let _ = engine.handle(Input::FadeTick { observed: mid });
        let before = engine.snapshot().current;
        assert_ne!(
            before,
            Mat3::IDENTITY,
            "sanity: the fade has actually moved"
        );

        // A FRESH (non-stale) transition at the SAME instant: a toggle.
        let out = engine.handle(Input::TransitionTimerFired {
            generation: engine.snapshot().generation,
            observed: mid,
        });
        assert!(
            out.frame.is_some(),
            "a current generation is honoured, not ignored"
        );
        assert!(
            !out.notices
                .iter()
                .any(|n| matches!(n, Notice::StaleTimerIgnored { .. })),
            "this must not read as stale: {:?}",
            out.notices
        );

        assert_eq!(
            engine.snapshot().current,
            before,
            "CORE-9: retargeting mid-fade must not jump"
        );

        // ...and the NEW leg runs its own full duration from the retarget instant:
        // 4 s in, plus 10 s, is 14 s.
        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::milliseconds(14_000)),
        });
        let snap = engine.snapshot();
        assert_eq!(snap.progress, 1.0);
        assert_eq!(snap.current, snap.target);
    }

    /// Two rapid toggles are a retarget, not a queue.
    ///
    /// ⚠️ **THE DRIVER IS `OverrideChanged` — THE USER'S TWO KEYBIND PRESSES — AND THAT IS THE
    /// POINT.** This test used to drive repeated `TransitionTimerFired` callbacks, because
    /// `OverrideChanged` did not exist when it was written. A repeated fire at the same phase no
    /// longer re-anchors at all: a transition whose phase-derived target IS the target the fade
    /// already holds is the phantom "warming" the same-target guard in `handle`'s
    /// `TransitionTimerFired` arm refuses, so that driver could no longer move the ramp and this
    /// witness would be green about nothing. The two overrides below (`OffForNow` then `None`) are
    /// real target CHANGES — tint → identity → tint — which is exactly what a rapid double-press
    /// does, and each retarget reads the CURRENT interpolated matrix as `from` (CORE-9).
    ///
    /// What IS observable, and is asserted here: the second toggle **re-anchored** rather than
    /// being queued behind the first. If the first toggle's leg were merely deferred, it would
    /// finish at 10 s (the first leg's deadline is `base + 10 s`; the off leg's would be
    /// `3 s + 10 s`); because it was replaced, the ramp at 10 s is only (10 − 3.5)/10 along the
    /// leg the second toggle anchored, and that leg finishes 10 s after the SECOND toggle.
    #[test]
    fn two_rapid_toggles_are_a_retarget_not_a_queue() {
        let base = testkit::base();

        // (a) One toggle only.
        let mut one = Engine::new(test_config());
        startup(&mut one, base);
        seed_night(&mut one, base);
        arm(&mut one, base);
        let _ = one.handle(Input::FadeTick {
            observed: testkit::sample(base, ten()),
        });
        assert_eq!(one.snapshot().progress, 1.0);

        // (b) Three toggles: off at t = 3 s, on at t = 3.5 s (on top of the leg the initial
        //     `seed_night` retarget started at t = 0).
        let mut three = Engine::new(test_config());
        startup(&mut three, base);
        seed_night(&mut three, base);
        arm(&mut three, base);
        let _ = three.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::milliseconds(3000)),
        });
        let _ = three.handle(Input::OverrideChanged {
            override_state: Override::OffForNow,
            observed: testkit::sample(base, TimeDelta::milliseconds(3000)),
        });
        let _ = three.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::milliseconds(3500)),
        });
        let _ = three.handle(Input::OverrideChanged {
            override_state: Override::None,
            observed: testkit::sample(base, TimeDelta::milliseconds(3500)),
        });

        // At 10 s: a queued first leg would be finished (t = 1.0). A replaced one is
        // only (10 - 3.5) / 10 along its re-anchored ramp.
        let _ = three.handle(Input::FadeTick {
            observed: testkit::sample(base, ten()),
        });
        let p = three.snapshot().progress;
        assert!(
            (p - 0.65).abs() < 1e-12,
            "the last toggle replaced the earlier ones and re-anchored, so at 10 s the ramp \
             is at 0.65 (from the 3.5 s anchor), not 1.0; got {p}"
        );

        // And the terminal matrix is the same endpoint a single toggle reaches.
        let _ = three.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::milliseconds(13_500)),
        });
        assert_eq!(three.snapshot().progress, 1.0);
        assert_eq!(three.snapshot().current, three.snapshot().target);
        assert_eq!(
            three.snapshot().current,
            one.snapshot().current,
            "however many toggles, the terminal matrix is the same endpoint"
        );
    }

    /// A fresh (non-stale) transition observed at an ARBITRARY instant, not the epoch.
    fn arm_at(engine: &mut Engine, base: DateTime<Utc>, elapsed: Duration) -> Output {
        let generation = engine.snapshot().generation;
        engine.handle(Input::TransitionTimerFired {
            generation,
            observed: testkit::sample(base, elapsed),
        })
    }

    // ---------------------------------------------- the same-target retarget guard --
    //
    // `Fade::retarget`/`begin` to the target the machine ALREADY holds is not a no-op: it
    // re-anchors, restarts `progress` at 0.0, clears the dedup baseline and reports a
    // Fading* state for the full duration. Both guarded arms have a witness here that
    // fails on that phantom, so the guard cannot be "simplified" away.

    /// 🔴 **A DAY-TIME `off` FROM A NEUTRAL SCREEN STARTS NOTHING — THE PHANTOM THIS GUARD
    /// KILLS.**
    ///
    /// On a fresh `Auto`-and-locationless engine the schedule rests on the identity, so `off`
    /// (`OffForNow` → identity) asks for the state the fade already holds. Before the guard the
    /// arm retargeted anyway: a real daemon ran a full-duration phantom "cooling" fade with no
    /// pixel movement, and a status/plugin consumer (now the ninth `fade` key) read `"fading-out"`
    /// for a transition that never happened.
    ///
    /// Three observables, each killed by a different wrong implementation: the derived state stays
    /// `Idle` (not `FadingOut`), the follow-up tick hands the adapter NOTHING (an anchor would make
    /// `poll` emit the same matrix), and no pixels moved.
    #[test]
    fn an_off_from_a_neutral_screen_is_not_a_fade() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);

        // PRECONDITION: the machine rests on the identity, so the override's target IS its target.
        let before = engine.snapshot();
        assert_eq!(before.fade, FadeState::Idle);
        assert_eq!(before.progress, 0.0);

        let out = engine.handle(Input::OverrideChanged {
            override_state: Override::OffForNow,
            observed: testkit::sample(base, Duration::seconds(5)),
        });
        assert!(
            out.frame.is_some(),
            "the override arm still re-asserts the reconcile state — only the retarget is guarded"
        );
        let after = engine.snapshot();
        assert_eq!(
            after.fade,
            FadeState::Idle,
            "🔴 a same-target override must NOT report a fade; `FadingOut` here is the phantom"
        );
        assert_eq!(after.progress, 0.0, "and there is no ramp to restart");

        let tick = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, Duration::seconds(6)),
        });
        assert!(
            tick.frame.is_none(),
            "no fade is in flight, so the tick must hand the adapter NOTHING; got {:?}",
            tick.frame
        );
        assert_eq!(
            engine.snapshot().current,
            Mat3::IDENTITY,
            "and no pixels moved"
        );
    }

    /// 🔴 **AND THE OTHER DIRECTION: A REPEATED `on` WHILE ALREADY WARMING MUST NOT RE-ANCHOR.**
    ///
    /// `seed_night` retargets toward the tint at `base`; `arm` fires the schedule's own Night
    /// boundary at `base` — the SAME target — and must leave that leg alone. The discriminating
    /// observable is `progress`: a re-anchor at 5 s would read 0.0, an untouched leg reads exactly
    /// 0.5, and the matrix must be the smoothstep midpoint rather than either endpoint.
    #[test]
    fn a_second_override_to_the_same_target_does_not_re_anchor() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        seed_night(&mut engine, base);
        arm(&mut engine, base);

        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, Duration::seconds(5)),
        });
        assert_eq!(engine.snapshot().progress, 0.5, "precondition: mid-leg");

        let out = engine.handle(Input::OverrideChanged {
            override_state: Override::None,
            observed: testkit::sample(base, Duration::seconds(5)),
        });
        assert!(
            out.frame.is_some(),
            "the override re-asserts the current frame"
        );
        let snap = engine.snapshot();
        assert_eq!(snap.fade, FadeState::FadingIn);
        assert!(
            (snap.progress - 0.5).abs() < 1e-12,
            "🔴 a same-target override must not restart the leg at 0.0; got {}",
            snap.progress
        );
        assert_eq!(
            snap.current,
            Mat3::lerp(&Mat3::IDENTITY, &snap.target, Curve::Smoothstep.apply(0.5)),
            "and the matrix is the original leg's midpoint, not a re-anchored endpoint"
        );
    }

    /// 🔴 **A SCHEDULED BOUNDARY THAT ARRIVES AT THE TARGET THE FADE ALREADY HOLDS DOES NOT
    /// RE-ANCHOR — THE PHANTOM "WARMING" THE TRANSITION GUARD KILLS.**
    ///
    /// A reproduced fire (the shape `transition_wiring`'s manual 18:00 fire produces) mid-leg must
    /// leave the in-flight leg anchored; once the screen has arrived at the tint, a repeat fire
    /// must leave it resting. The frame and the re-arm stay unconditional — only the fade start is
    /// guarded — so the assertions on `transition_timer`/`frame` above make that separation
    /// visible rather than assumed.
    #[test]
    fn a_scheduled_fire_at_the_same_target_does_not_re_anchor() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        seed_night(&mut engine, base);
        arm(&mut engine, base);

        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, Duration::seconds(5)),
        });
        assert_eq!(engine.snapshot().progress, 0.5, "precondition: mid-leg");

        // MID-LEG: a same-target fire arrives. It must not restart the leg.
        let out = arm_at(&mut engine, base, Duration::seconds(5));
        assert!(
            out.transition_timer.is_some(),
            "the fire still re-arms the schedule"
        );
        assert!(out.frame.is_some(), "and still re-asserts the frame");
        let snap = engine.snapshot();
        assert_eq!(snap.fade, FadeState::FadingIn);
        assert!(
            (snap.progress - 0.5).abs() < 1e-12,
            "🔴 the same-target fire must leave the leg anchored; a restart would read 0.0, got {}",
            snap.progress
        );

        // AT REST: once arrived, a same-target fire keeps it resting.
        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, ten()),
        });
        assert_eq!(engine.snapshot().fade, FadeState::Night);
        let out = arm_at(&mut engine, base, ten());
        assert!(out.frame.is_some());
        assert_eq!(
            engine.snapshot().fade,
            FadeState::Night,
            "still resting at the tint — a same-target fire must not start a phantom warming"
        );
        let tick = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, ten() + Duration::seconds(1)),
        });
        assert!(
            tick.frame.is_none(),
            "a resting fade emits nothing; a re-anchor would have installed an anchor and emitted \
             the same matrix, which is the redundant frame the guard exists to prevent"
        );
    }

    // ------------------------------------------------ the stale-generation guard --

    /// This test is what proves the stale arm falls THROUGH to the final `Output`
    /// instead of returning `Output::inert()` — an early return would build
    /// `notices: Vec::new()` and silently discard the notice just pushed, and this
    /// assertion would fail.
    #[test]
    fn stale_generation_is_silently_ignored() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        // 🔴 THE FIXTURE NEEDS A REAL FADE BEFORE THE STALE CALLBACK, or `progress == 0.5` below
        // has nothing to measure. `arm` fires a transition whose `Auto`-and-locationless phase
        // resolves to the identity — the target the machine already holds — so the same-target
        // guard correctly starts NO leg, and a barer fixture would read 0.0 for the honest reason
        // that no fade ever began. `seed_night` gives the schedule a real Night phase, and its
        // accepted location retargets the fade toward the tint, anchored at `base`.
        seed_night(&mut engine, base);
        arm(&mut engine, base);

        // The current counter is READ, not assumed: the accepted location recomputes the schedule
        // and re-arms it, so the live generation is no longer 0 — and a hard-coded expectation
        // here would be asserting a fixture detail rather than the stale guard. What matters is
        // that `999` is genuinely stale against it.
        let current = engine.snapshot().generation;
        assert_ne!(
            current,
            TimerGeneration(999),
            "PLANTED POSITIVE: the stale callback must really BE stale"
        );

        let out = engine.handle(Input::TransitionTimerFired {
            generation: TimerGeneration(999),
            observed: testkit::sample(base, TimeDelta::seconds(5)),
        });

        assert!(out.frame.is_none(), "a stale callback must not draw");
        assert!(
            out.transition_timer.is_none(),
            "a stale callback must not re-arm"
        );
        assert!(
            out.notices.contains(&Notice::StaleTimerIgnored {
                got: TimerGeneration(999),
                current,
            }),
            "the notice must SURVIVE into Output.notices; got {:?}",
            out.notices
        );
        // The fade was NOT re-anchored. Observation bookkeeping runs before dispatch
        // and is unconditional, so the stale callback's `observed` (5 s in) IS the
        // newest observation — `progress` is therefore the EXISTING ramp's value at
        // 5 s, i.e. 5/10. Had the stale arm begun a fresh 10 s leg at that instant,
        // progress would be 0.0 instead. `0.5` is the assertion that distinguishes
        // "recorded the observation, ignored the transition" from both "did nothing"
        // and "acted on it".
        assert_eq!(
            engine.snapshot().progress,
            0.5,
            "a stale callback must not re-anchor the fade at its own instant"
        );
    }

    /// CORE-7's in-core half, observed at the seam: a tick with no fade in flight
    /// produces no compositor update at all.
    ///
    /// `notices` is deliberately NOT asserted empty: `Engine::new`'s pending clamp
    /// notices are drained by whichever `handle` call happens to be first, and pinning
    /// that ordering here would be a brittle test of an implementation detail.
    #[test]
    fn a_tick_with_no_in_flight_fade_produces_no_frame() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);

        let out = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, Duration::zero()),
        });
        assert_eq!(out.frame, None, "no fade in flight -> no frame");
        assert!(out.transition_timer.is_none());

        // And it stays that way for every subsequent tick.
        for s in testkit::uniform_series(base, ten()) {
            assert_eq!(
                engine.handle(Input::FadeTick { observed: s }).frame,
                None,
                "a resting machine must never publish a frame"
            );
        }
    }

    // ------------------------------------------------------------ the two clamps --

    /// CORE-2's WARNING half. Without this test `Notice::KelvinClamped` is a
    /// declared-but-never-constructed variant and "clamped and a warning is logged"
    /// would be satisfied by the clamp alone.
    ///
    /// ⚠️ **The assertion is on `snapshot().target`, not on the Startup frame.** The
    /// plan asks for "the frame's matrix equals `TintSpec::kelvin(10000.0).matrix()`",
    /// but this same plan defines the `Startup` arm as an explicit **identity** apply —
    /// so the Startup frame IS `Mat3::IDENTITY` and the plan's own two requirements
    /// cannot both hold. `snapshot().target` is the instrument that can actually show
    /// the applied Kelvin reached the engine, so the assertion moves there rather than
    /// being weakened.
    #[test]
    fn out_of_band_kelvin_is_clamped_and_warns() {
        let base = testkit::base();
        let mut engine = Engine::new(config(20_000.0, 10, CurveKind::Smoothstep));
        let out = startup(&mut engine, base);

        assert!(
            out.notices.contains(&Notice::KelvinClamped {
                requested: 20_000.0,
                applied: 10_000.0,
            }),
            "CORE-2 requires the clamp to be ANNOUNCED, not silently accepted; got {:?}",
            out.notices
        );
        assert_eq!(
            engine.snapshot().target,
            TintSpec::kelvin(10_000.0).matrix(),
            "the APPLIED value reached the engine, not the requested one"
        );
        // The startup frame is still the seam's deliberate explicit identity apply.
        assert_eq!(
            out.frame.expect("startup asserts a known state").matrix,
            Mat3::IDENTITY
        );
    }

    /// CORE-7's floor, at the ENGINE level — not only at the config level.
    /// 01-06 only tests `src/config.rs`'s rejection, so with this test removed nothing
    /// anywhere would catch `Engine::new`'s clamp being deleted. The only below-floor
    /// duration that exists is 0 — a "fade" with no ramp at all.
    #[test]
    fn a_zero_second_fade_is_clamped_and_warns() {
        let base = testkit::base();
        let mut engine = Engine::new(config(4500.0, 0, CurveKind::Smoothstep));
        let out = startup(&mut engine, base);

        assert!(
            out.notices.contains(&Notice::FadeDurationClamped {
                key: "duration_secs",
                requested_s: 0,
                applied_s: 1
            }),
            "CORE-7's floor must be ANNOUNCED; got {:?}",
            out.notices
        );
        seed_night(&mut engine, base);
        arm(&mut engine, base);

        // At 0.5 s the ramp must be at 0.5, NOT at 1.0. A `1.0` here would mean the
        // REQUESTED duration (0) had been stored and the `clamped` reassignment in
        // `Engine::new` had silently regressed to mutating a throwaway copy.
        //
        // `uniform_series(base, 500ms)` stops at 450 ms (9 steps of 50 ms), so the
        // 0.5 s instant is driven explicitly rather than approached.
        for s in testkit::uniform_series(base, TimeDelta::milliseconds(500)) {
            let _ = engine.handle(Input::FadeTick { observed: s });
        }
        let at_half = testkit::sample(base, TimeDelta::milliseconds(500));
        let _ = engine.handle(Input::FadeTick { observed: at_half });
        let p_half = engine.snapshot().progress;
        assert_ne!(
            p_half, 1.0,
            "a 0 s fade reaching 1.0 means the requested duration was stored"
        );
        assert!(
            (p_half - 0.5).abs() < 1e-12,
            "0.5 s into a 1 s fade is t=0.5, got {p_half}"
        );

        // ...and it does complete, at 1 s.
        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::seconds(1)),
        });
        assert_eq!(engine.snapshot().progress, 1.0);
        assert_eq!(engine.snapshot().current, engine.snapshot().target);
    }

    /// 🔴 **THE TWO DIRECTIONAL DURATIONS GET THE SAME ENGINE-LEVEL FLOOR — AND THE
    /// CLAMPED VALUE IS THE ONE THE FADES RUN ON.**
    ///
    /// `src/config.rs` rejects a short `warm_secs`/`cool_secs`, so a below-floor
    /// directional duration is reachable only from a hand-built `CoreConfig` — exactly
    /// the case `Engine::new` must defend against, and the directional half of the
    /// `a_zero_second_fade_is_clamped_and_warns` property directly above. This
    /// test pins three things at once, because they share one fixture:
    ///
    /// 1. Each clamp is ANNOUNCED under its OWN key, so a log line names the key to fix.
    /// 2. The clamped value is STORED — the warming fade runs 1 s though `warm_secs`
    ///    said 0, and the cooling fade runs 1 s though `cool_secs` said 0. Mid-ramp
    ///    probes distinguish the two: 0.5 s into a clamped 1 s is t = 0.5, while EITHER
    ///    requested duration would already be terminal (t = 1.0).
    /// 3. The two directions remain distinguishable after clamping: the cooling leg is
    ///    driven by an override retarget from the real tint to the identity, so it also
    ///    crosses the `duration_for(warm = false)` branch the scheduled tests cover from
    ///    the other end.
    #[test]
    fn directional_fades_below_the_floor_are_clamped_stored_and_announced() {
        let base = testkit::base();
        let mut cfg = config(4500.0, 100, CurveKind::Smoothstep);
        cfg.fade.warm_secs = Some(0);
        cfg.fade.cool_secs = Some(0);
        let mut engine = Engine::new(cfg);
        let out = startup(&mut engine, base);

        for (key, requested) in [("warm_secs", 0u32), ("cool_secs", 0u32)] {
            assert!(
                out.notices.contains(&Notice::FadeDurationClamped {
                    key,
                    requested_s: requested,
                    applied_s: 1
                }),
                "the {key} clamp must be announced under its own key; got {:?}",
                out.notices
            );
        }
        // The base (100 s) is in-band, so a `duration_secs` notice here would be a bug.
        assert!(
            !out.notices.iter().any(|n| matches!(
                n,
                Notice::FadeDurationClamped {
                    key: "duration_secs",
                    ..
                }
            )),
            "only the two requested keys may be clamped; got {:?}",
            out.notices
        );

        // WARMING: a night phase aims the scheduled fade at the tint — the warm leg.
        seed_night(&mut engine, base);
        arm(&mut engine, base);
        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::milliseconds(500)),
        });
        let p_warm = engine.snapshot().progress;
        assert!(
            (p_warm - 0.5).abs() < 1e-12,
            "0.5 s into a clamped warm_secs = 1 s is t = 0.5, got {p_warm}; \
             a terminal 1.0 would mean the requested 0 s was stored"
        );

        // Arrive first, so the cooling leg starts from the real tint.
        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::seconds(1)),
        });
        assert_eq!(
            engine.snapshot().progress,
            1.0,
            "precondition: the warm leg reached its endpoint at the clamped 1 s"
        );
        assert_ne!(
            engine.snapshot().current,
            Mat3::IDENTITY,
            "sanity: the 4500 K tint is not the identity"
        );

        // COOLING: `OffForNow` retargets toward the identity — the cool leg.
        let _ = engine.handle(Input::OverrideChanged {
            override_state: Override::OffForNow,
            observed: testkit::sample(base, TimeDelta::seconds(1)),
        });
        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::milliseconds(1500)),
        });
        let snap = engine.snapshot();
        assert_eq!(
            snap.fade,
            FadeState::FadingOut,
            "the override put the fade on the cooling leg"
        );
        assert!(
            (snap.progress - 0.5).abs() < 1e-12,
            "0.5 s into a clamped cool_secs = 1 s is t = 0.5, got {}; \
             a terminal 1.0 would mean the requested 0 s was stored",
            snap.progress
        );

        // ...and the cooling fade completes, on the clamped pair rather than the
        // requested one: at 1 s of cooling the screen is neutral and terminal.
        let _ = engine.handle(Input::FadeTick {
            observed: testkit::sample(base, TimeDelta::seconds(2)),
        });
        let done = engine.snapshot();
        assert_eq!(done.current, Mat3::IDENTITY, "the cool leg reached neutral");
        assert_eq!(done.fade, FadeState::Idle, "and the fade is terminal");
    }

    // -------------------------------------------------------------- the seam --

    /// CORE-8 must be LIVE, not merely selectable.
    ///
    /// ⚠️ **Added beyond the plan's test list, and it is not optional.** `Fade` carries
    /// a `curve` field that `Fade::idle()` initialises to `Curve::Linear`, and no
    /// plan-specified call site ever wrote it again — so without `Fade::set_curve` and
    /// the one line in `Engine::new` that calls it, a `smoothstep` config would have been
    /// silently evaluated as `linear` while `Snapshot.curve` cheerfully reported
    /// `Smoothstep`. This test is what makes that failure mode impossible to
    /// reintroduce silently: it pins the MATRIX, not just the reported field.
    #[test]
    fn engine_honours_the_configured_curve() {
        /// Drive to t = 0.25 — where `linear` (0.25) and `smoothstep` (0.15625) differ
        /// sharply. `t = 0.5` would NOT do: both curves give 0.5 there.
        fn probe(curve: CurveKind) -> (Curve, Mat3) {
            let base = testkit::base();
            let mut e = Engine::new(config(4500.0, 10, curve));
            startup(&mut e, base);
            seed_night(&mut e, base);
            arm(&mut e, base);
            let _ = e.handle(Input::FadeTick {
                observed: testkit::sample(base, TimeDelta::milliseconds(2500)),
            });
            let snap = e.snapshot();
            (snap.curve, snap.current)
        }

        let (reported_smooth, smooth_matrix) = probe(CurveKind::Smoothstep);
        let (reported_linear, linear_matrix) = probe(CurveKind::Linear);

        assert_eq!(reported_smooth, Curve::Smoothstep);
        assert_eq!(reported_linear, Curve::Linear);
        assert_ne!(
            smooth_matrix, linear_matrix,
            "the configured curve must change the MATRIX, not just the reported field"
        );

        // Each is exactly the endpoint interpolated by ITS OWN curve.
        let target = TintSpec::kelvin(4500.0).matrix();
        assert_eq!(linear_matrix, Mat3::lerp(&Mat3::IDENTITY, &target, 0.25));
        assert_eq!(
            smooth_matrix,
            Mat3::lerp(&Mat3::IDENTITY, &target, Curve::Smoothstep.apply(0.25))
        );
    }

    /// Time is DATA. Nothing in the core reaches for a clock, so the two fields that
    /// carry time can disagree — which is precisely what CORE-13's skew detector is for.
    #[test]
    fn a_time_sample_may_carry_a_skewed_monotonic_reading() {
        let base = testkit::base();
        let mut engine = Engine::new(test_config());
        startup(&mut engine, base);
        // ⚠️ `seed_night` IS REQUIRED FOR THE PROBE'S PREMISE, and it is the same honest fixture
        // fix `stale_generation_is_silently_ignored` records: with no location, an `arm` fire
        // resolves to the identity target and the same-target guard correctly starts no fade, so
        // `progress` would read 0.0 for a reason that has nothing to do with the sample under
        // test. The accepted London location gives the schedule a real Night phase, and its
        // retarget anchors the warm leg at `base` — 2 s in, `t` is exactly 2/10.
        seed_night(&mut engine, base);
        arm(&mut engine, base);

        let mut skewed = testkit::sample(base, TimeDelta::seconds(2));
        skewed.monotonic_elapsed = Some(Duration::seconds(2));
        let out = engine.handle(Input::FadeTick { observed: skewed });
        // Plan 01-05 turns this observation into `Notice::WakeSkewDetected`; this plan
        // only pins that the value is carried faithfully rather than recomputed.
        assert_eq!(
            engine.snapshot().progress,
            0.2,
            "the ramp follows utc_now; monotonic_elapsed is carried, not substituted"
        );
        assert!(out.frame.is_some());
    }
}

// ---------------------------------------------------------------------------
// The schedule <-> engine SEAM — tested where the two meet
// ---------------------------------------------------------------------------
//
// Plan 01-03's `integration_tests` above pin the FADE behaviour of this boundary. These
// tests pin the SCHEDULE behaviour of the same boundary: that `observe()` really runs
// before the dispatch, that CORE-12's three triggers are reachable rather than dead, that
// a fired timer is replaced by one for the NEXT transition, and that a suspend/resume
// lands on a snapped frame rather than a stale or frozen fade.
//
// ⚠️ `startup_leaves_the_timer_intent_empty` (01-03) was DELETED by this plan. Its claim
// — "`transition_timer.is_none()` after `Startup`, so exactly one timer is vacuously
// satisfied with zero timers" — is superseded by `startup_arms_exactly_one_timer` below,
// which asserts the strictly STRONGER thing: exactly one timer, armed for the NEXT
// transition, with a generation matching `snapshot().generation`, a deadline strictly in
// the future, and the startup frame pinned. That is a net GAIN in coverage, not a loss.
// It was deliberately not "fixed" to `is_some()`: a test that duplicates a later plan's
// test under an older name is how two claims drift apart.

#[cfg(test)]
mod schedule_tests {
    use super::*;

    use chrono::{TimeZone, Timelike};

    use crate::core::localtime::DstResolutionPolicy;
    use crate::core::schedule::ScheduleKind;
    use crate::core::testkit;
    use crate::core::{CurveKind, FadeConfig, ScheduleConfig, TintConfig};

    /// 4500 K (see `integration_tests` for why 4500 and not 6600) and the 10 s
    /// CORE-7 floor, with the DEFAULT `ScheduleConfig` — i.e. `Auto`, no location. Every
    /// test here supplies its own location, because with none there is nothing to arm.
    fn cfg() -> CoreConfig {
        CoreConfig {
            tint: TintConfig {
                kelvin: 4500.0,
                intensity: 1.0,
                multipliers: None,
                preserve_luminance: false,
                matrix: None,
            },
            fade: FadeConfig {
                duration_secs: 10,
                warm_secs: None,
                cool_secs: None,
                curve: CurveKind::Smoothstep,
            },
            schedule: ScheduleConfig::default(),
        }
    }

    fn london() -> Location {
        Location {
            lat: 51.5074,
            lon: -0.1278,
        }
    }
    fn sydney() -> Location {
        Location {
            lat: -33.8688,
            lon: 151.2093,
        }
    }

    fn base() -> DateTime<Utc> {
        testkit::base()
    }
    fn utc_off() -> FixedOffset {
        FixedOffset::east_opt(0).expect("UTC offset is representable")
    }
    fn plus_one_hour() -> FixedOffset {
        FixedOffset::east_opt(3600).expect("+01:00 is representable")
    }
    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }
    fn utc(y: i32, m: u32, day: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, day, h, mi, 0)
            .single()
            .expect("a unique UTC instant")
    }

    /// A sample at `base + elapsed` with an EXPLICIT offset.
    ///
    /// `monotonic_elapsed` tracks the same synthetic clock as `utc_now`, so skew
    /// detection sees zero skew unless a test injects some — which is exactly what
    /// `wake_from_suspend_snaps_to_the_phase_the_schedule_says` does.
    fn at(base: DateTime<Utc>, elapsed: Duration, offset: FixedOffset) -> TimeSample {
        TimeSample {
            utc_now: base + elapsed,
            offset,
            monotonic_elapsed: Some(elapsed),
        }
    }

    /// Feed a location and return the deadline it armed.
    fn seed(e: &mut Engine, base: DateTime<Utc>, loc: Location) -> TransitionTimer {
        let out = e.handle(Input::LocationAccepted {
            location: loc,
            observed: at(base, Duration::zero(), utc_off()),
        });
        out.transition_timer
            .expect("a location with a live schedule must arm a deadline")
    }

    /// 120 s: USNO publishes minute resolution, so each golden time denotes a 60 s
    /// window and this is the honest comparison tolerance (see `src/core/solar.rs`).
    fn near(actual: DateTime<Utc>, golden: DateTime<Utc>) -> bool {
        (actual - golden).num_seconds().abs() <= 120
    }

    /// Whether an `Output` announced a recompute for `reason`.
    fn recomputed_for(out: &Output, reason: RecomputeReason) -> bool {
        out.notices
            .iter()
            .any(|n| matches!(n, Notice::ScheduleRecomputed { reason: r } if *r == reason))
    }

    // -------------------------------------------------------------- CORE-11 ----

    /// **Supersedes** 01-03's deleted `startup_leaves_the_timer_intent_empty`, and
    /// asserts a strictly stronger thing.
    ///
    /// The location is seeded FIRST: with no location `Schedule::resolve_next` returns at
    /// its very first line, so a bare `Startup` can only ever produce `None`. That case
    /// belongs to `location_accepted_recomputes_and_rearms` below, and the two tests must
    /// not both be written about it.
    #[test]
    fn startup_arms_exactly_one_timer() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        seed(&mut e, t0, london());

        let later = t0 + Duration::hours(1);
        let out = e.handle(Input::Startup(at(t0, Duration::hours(1), utc_off())));
        let t = out
            .transition_timer
            .expect("Startup arms the day's deadline");

        assert_eq!(
            t.generation,
            e.snapshot().generation,
            "the published timer and the snapshot's generation are the SAME counter"
        );
        assert!(
            t.at_utc > later,
            "and the deadline is strictly in the future"
        );
        assert!(
            near(t.at_utc, utc(2025, 1, 1, 8, 6)),
            "the first deadline of the Night half is today's sunrise, which USNO gives as \
             08:06 UTC for this site/date; got {}",
            t.at_utc
        );

        // The Startup frame is still the seam's deliberate explicit identity apply.
        let f = out.frame.expect("startup asserts a known state");
        assert_eq!(
            f.matrix,
            Mat3::IDENTITY,
            "the daemon ASSERTS neutral, it does not assume it"
        );
        assert_eq!(f.progress, 0.0);
        assert_eq!(f.domain, ColorDomain::LinearLight);

        // "Exactly one" needs no assertion beyond the TYPE: `transition_timer` is an
        // `Option<TransitionTimer>`, so there is no list here to hold two.
        assert!(
            recomputed_for(&out, RecomputeReason::Startup),
            "Startup names its own trigger"
        );
    }

    /// CORE-12(a): a location arriving is a recompute, and it is the FIRST thing that can
    /// arm anything.
    #[test]
    fn location_accepted_recomputes_and_rearms() {
        let t0 = base();
        let mut e = Engine::new(cfg());

        let out = e.handle(Input::Startup(at(t0, Duration::zero(), utc_off())));
        assert!(
            out.transition_timer.is_none(),
            "with no location there is nothing to arm - `resolve_next` returns at its first line"
        );

        let out = e.handle(Input::LocationAccepted {
            location: sydney(),
            observed: at(t0, Duration::seconds(1), utc_off()),
        });
        assert!(out.transition_timer.is_some(), "and then there is");
        assert_eq!(
            e.snapshot().location,
            Some(sydney()),
            "the accepted location is reported"
        );
        assert!(recomputed_for(&out, RecomputeReason::LocationAccepted));
    }

    /// 🔴 **THE LIVE BUG'S WITNESS: A DAY LOCATION ACCEPTED WHILE THE SCREEN IS WARM
    /// MUST RE-AIM THE FADE, AND THE SCREEN MUST SETTLE NEUTRAL.**
    ///
    /// The state is constructed exactly as the daemon reaches it: no location, so the
    /// schedule's stored phase is `Night`, so the startup snap warms the screen. The
    /// first fix then arrives where it is DAY, `recompute` flips the phase — and
    /// before this fix nothing re-aimed the fade, so the warm matrix stayed applied
    /// until the next scheduled boundary.
    ///
    /// Three observables, each of which a different wrong implementation fails:
    /// the acceptance frame is continuous (a snap would jump), the fade is heading
    /// toward identity afterwards (no re-aim leaves it resting warm), and the ramp
    /// SETTLES at identity (a re-aim that never converges fails here).
    #[test]
    fn a_day_location_accepted_while_warm_retargets_the_fade_toward_identity() {
        let t0 = base();
        let mut e = Engine::new(cfg());

        // The startup reconstruction, in one call: `Resumed` snaps to the phase the
        // schedule believes, and with no location that is the stored `Night`.
        let out = e.handle(Input::Resumed {
            observed: at(t0, Duration::zero(), utc_off()),
        });
        let warm = out.frame.expect("a resume emits a snapped frame").matrix;
        assert_ne!(
            warm,
            Mat3::IDENTITY,
            "PLANTED POSITIVE: the screen must be WARM for this test to be about anything"
        );
        assert_eq!(
            e.snapshot().fade,
            FadeState::Night,
            "PLANTED POSITIVE: resting at the warm endpoint"
        );

        // Sydney at 2025-01-01T00:00Z is 11:00 local: DAY. The recompute flips the
        // phase and the intended target becomes identity. The one-second gap keeps
        // the sample monotonic without a skew.
        let out = e.handle(Input::LocationAccepted {
            location: sydney(),
            observed: at(t0, Duration::seconds(1), utc_off()),
        });
        let frame = out.frame.expect("the acceptance re-asserts a frame");
        assert_eq!(
            frame.matrix, warm,
            "CORE-9: the retarget instant must not move the matrix — the new leg's \
             `from` is the current interpolated value"
        );
        assert_eq!(
            frame.progress, 0.0,
            "the new leg starts at t = 0; a reported 1.0 would mean no retarget happened"
        );
        assert_eq!(
            e.snapshot().fade,
            FadeState::FadingOut,
            "after the fix the fade must be heading toward identity"
        );
        assert_eq!(
            e.snapshot().phase,
            Phase::Day,
            "PLANTED POSITIVE: the location really did flip the computed phase"
        );

        // Halfway through the 10 s leg: strictly between warm and identity.
        let mid = t0 + Duration::seconds(1) + Duration::seconds(5);
        let out = e.handle(Input::FadeTick {
            observed: at(t0, Duration::seconds(6), utc_off()),
        });
        let mid_matrix = out.frame.expect("a fade in flight emits frames").matrix;
        assert_ne!(mid_matrix, warm, "the ramp has started moving");
        assert_ne!(mid_matrix, Mat3::IDENTITY, "and has not arrived yet");
        assert_eq!(
            mid_matrix,
            Mat3::lerp(&warm, &Mat3::IDENTITY, 0.5),
            "smoothstep(0.5) = 0.5, so the halfway matrix is the exact lerp: {mid}"
        );

        // One full duration after the acceptance: identity, and the machine at rest.
        let out = e.handle(Input::FadeTick {
            observed: at(t0, Duration::seconds(11), utc_off()),
        });
        assert_eq!(
            out.frame.expect("the arriving tick emits a frame").matrix,
            Mat3::IDENTITY,
            "the fade must SETTLE at identity, not stop part-way"
        );
        assert_eq!(
            e.snapshot().fade,
            FadeState::Idle,
            "and the machine is at rest at the neutral endpoint"
        );
    }

    /// 🔴 **THE OTHER DIRECTION OF THE SAME TABLE: A NIGHT LOCATION WHILE WARM CHANGES
    /// NOTHING — NO SPURIOUS RE-ANCHOR, NO REDUNDANT FRAMES.**
    ///
    /// This is the negative half that makes the re-aim a comparison rather than an
    /// unconditional call. `Fade::retarget` to the SAME target is not a no-op (it
    /// re-anchors, restarts `progress`, and clears the dedup baseline), so an
    /// unconditional retarget here would report `FadingIn`/`progress = 0.0` and emit
    /// a frame on the next tick for a matrix that never moves. Both are asserted as
    /// ABSENT.
    #[test]
    fn a_night_location_accepted_while_warm_does_not_disturb_the_resting_fade() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        let out = e.handle(Input::Resumed {
            observed: at(t0, Duration::zero(), utc_off()),
        });
        let warm = out.frame.expect("a resume emits a snapped frame").matrix;

        // London at 2025-01-01T00:00Z: NIGHT (the same 08:06Z sunrise
        // `startup_arms_exactly_one_timer` pins). The target is already warm.
        let out = e.handle(Input::LocationAccepted {
            location: london(),
            observed: at(t0, Duration::seconds(1), utc_off()),
        });
        let frame = out.frame.expect("the acceptance re-asserts a frame");
        assert_eq!(frame.matrix, warm, "the screen stays warm");
        assert_eq!(
            frame.progress, 1.0,
            "still RESTING at the warm endpoint: an unconditional retarget would \
             restart progress at 0.0 and report a fade that has nowhere to go"
        );
        assert_eq!(
            e.snapshot().fade,
            FadeState::Night,
            "and the machine stays at rest, not FadingIn"
        );
        assert_eq!(
            e.snapshot().phase,
            Phase::Night,
            "PLANTED POSITIVE: London at this instant resolves to Night, so the \
             unchanged-target branch is the one being exercised"
        );

        // And the follow-up tick emits NOTHING. A resting fade has no anchor, so
        // `poll` returns `None`; an unconditional retarget would have installed an
        // anchor and this tick would carry a frame repeating the same matrix.
        let tick = e.handle(Input::FadeTick {
            observed: at(t0, Duration::seconds(2), utc_off()),
        });
        assert!(
            tick.frame.is_none(),
            "a no-op location acceptance must not start a redundant fade; got {:?}",
            tick.frame
        );
    }

    /// 🔴 **A LOCATION THAT FLIPS NIGHT TO DAY MID-FADE RETARGETS FROM THE CURRENT
    /// MATRIX — CORE-9's no-jump property applied to the location path.**
    ///
    /// The setup walks the phase through both sides with real locations (Sydney is
    /// Day, London is Night at the same instant), so this is not a synthetic
    /// retarget: it is the daemon receiving an accepted fix while the screen is
    /// mid-way into a warm fade, and the fix says the schedule was wrong.
    #[test]
    fn a_location_that_flips_night_to_day_mid_fade_retargets_from_the_current_matrix() {
        let t0 = base();
        let mut e = Engine::new(cfg());

        // Sydney first: the schedule resolves to DAY and the fade idles at identity.
        e.handle(Input::LocationAccepted {
            location: sydney(),
            observed: at(t0, Duration::zero(), utc_off()),
        });
        assert_eq!(
            e.snapshot().fade,
            FadeState::Idle,
            "a day location with an identity target leaves the fade at rest"
        );

        // London one second later: NIGHT, so the fade begins toward the warm target.
        let warm_target = TintSpec::kelvin(4500.0).matrix();
        let out = e.handle(Input::LocationAccepted {
            location: london(),
            observed: at(t0, Duration::seconds(1), utc_off()),
        });
        let frame = out.frame.expect("the acceptance re-asserts a frame");
        assert_eq!(
            frame.matrix,
            Mat3::IDENTITY,
            "the retarget instant is the START of the warm leg, so the matrix is \
             still identity"
        );
        assert_eq!(frame.progress, 0.0, "and the leg starts at t = 0");
        assert_eq!(
            e.snapshot().fade,
            FadeState::FadingIn,
            "PLANTED POSITIVE: the fade is now heading toward the warm target"
        );

        // Tick to 3 s: two seconds into the 10 s leg, so the interpolated matrix is
        // strictly between the endpoints. This tick ALSO makes `last_utc` the instant
        // we are about to retarget at, so `snapshot().current` is the honest
        // "matrix just before the call".
        let mid_elapsed = Duration::seconds(3);
        let out = e.handle(Input::FadeTick {
            observed: at(t0, mid_elapsed, utc_off()),
        });
        let before = out.frame.expect("a fade in flight emits frames").matrix;
        assert_ne!(before, Mat3::IDENTITY, "the ramp left the endpoint");
        assert_ne!(before, warm_target, "and has not arrived");
        assert_eq!(e.snapshot().current, before);

        // Sydney again — it is still DAY — accepted at the SAME instant. The
        // recompute flips the phase back and the fade must turn around from
        // `before`, not from either endpoint.
        let out = e.handle(Input::LocationAccepted {
            location: sydney(),
            observed: at(t0, mid_elapsed, utc_off()),
        });
        let frame = out.frame.expect("the acceptance re-asserts a frame");
        assert_eq!(
            frame.matrix, before,
            "CORE-9: a mid-fade retarget must be continuous — the matrix at the \
             retarget instant is the interpolated one"
        );
        assert_eq!(frame.progress, 0.0, "and the new leg restarts at t = 0");
        assert_eq!(e.snapshot().fade, FadeState::FadingOut);
        assert_eq!(e.snapshot().phase, Phase::Day);

        // The turnaround leg terminates exactly at identity one duration later.
        let out = e.handle(Input::FadeTick {
            observed: at(t0, mid_elapsed + Duration::seconds(10), utc_off()),
        });
        assert_eq!(
            out.frame.expect("the arriving tick emits a frame").matrix,
            Mat3::IDENTITY,
            "the retarget leg runs from the mid-fade matrix to identity in one duration"
        );
        assert_eq!(e.snapshot().fade, FadeState::Idle);
    }

    /// CORE-12(c) — and this is the test that makes the offset trigger **non-dead code**.
    ///
    /// It can only pass if `observe()` saw the offset change, and `observe()` can only see
    /// it if `handle`'s prologue calls it BEFORE the match. If anyone re-adds
    /// `self.offset = observed.offset` above `observe()`, the comparison in `observe`
    /// becomes permanently false, `Observation::OffsetChanged` never fires,
    /// `Notice::OffsetChanged` never fires, and this test fails.
    ///
    /// Both CORE-12(c) paths are covered: the ANNOUNCED one (`Input::OffsetChanged`) and
    /// the DETECTED one (a `FadeTick` that happens to straddle the change).
    ///
    /// ⚠️ **DEVIATION from the plan's wording**, which says "while the generation is
    /// bumped". That clause contradicts judgement call 5 (a recompute that does not move
    /// the deadline must not bump the generation, so an in-flight callback stays valid)
    /// AND contradicts this plan's own `auto_holds_solar_times_as_utc_and_never_re_shifts_
    /// them`. The generation is therefore asserted to be **unchanged**, with the reason.
    #[test]
    fn offset_changed_rearms_without_changing_solar_instants() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        seed(&mut e, t0, london());

        let solar_before = e.snapshot().schedule.solar_today;
        let gen_before = e.snapshot().generation;
        assert!(
            solar_before.is_some(),
            "sanity: a location means a solar window"
        );

        // ---- (a) the ANNOUNCED path ----
        let out = e.handle(Input::OffsetChanged {
            observed: at(t0, Duration::minutes(1), plus_one_hour()),
        });
        assert!(
            out.notices.contains(&Notice::OffsetChanged {
                from: utc_off(),
                to: plus_one_hour()
            }),
            "the offset change is observable as a STRUCTURED notice, not a log line; got {:?}",
            out.notices
        );
        assert!(
            recomputed_for(&out, RecomputeReason::OffsetChanged),
            "and CORE-12(c) re-resolves on it"
        );
        assert!(
            e.snapshot().schedule.solar_today == solar_before,
            "CORE-11: a solar DateTime<Utc> is ABSOLUTE, so an offset change cannot move it"
        );
        assert!(
            out.transition_timer.is_some(),
            "a re-resolve still leaves a deadline armed"
        );
        assert_eq!(
            e.snapshot().generation,
            gen_before,
            "and because the deadline did not move, the generation is KEPT - bumping it here \
             would invalidate an in-flight callback for no reason (judgement call 5)"
        );

        // ---- (b) the DETECTED path: a tick that straddles the change ----
        // Back to +00:00, which does not cross local midnight, so the solar window being
        // compared is still today's.
        let out = e.handle(Input::FadeTick {
            observed: at(t0, Duration::minutes(2), utc_off()),
        });
        assert!(
            out.notices.contains(&Notice::OffsetChanged {
                from: plus_one_hour(),
                to: utc_off()
            }),
            "a DETECTED offset change on the tick path is observable too; got {:?}",
            out.notices
        );
        assert!(
            recomputed_for(&out, RecomputeReason::OffsetChanged),
            "and re-resolves through the same path"
        );
        assert_eq!(
            e.snapshot().offset,
            utc_off(),
            "`observe()` stored the new offset"
        );
        assert_eq!(
            e.snapshot().schedule.solar_today,
            solar_before,
            "still absolute across a second, opposite offset change"
        );
    }

    /// CORE-12's "a timer armed across a spring-forward boundary still fires".
    ///
    /// 2025-03-30 is the day London's clock jumps 01:00Z → 02:00 BST, so the offset here
    /// is not synthetic: it is the real discontinuity.
    ///
    /// The deadline is a `DateTime<Utc>`, so the civil-clock jump cannot invalidate it —
    /// that is the whole of "recomputed, never trusted".
    #[test]
    fn a_timer_armed_across_a_spring_forward_boundary_still_fires() {
        let t0 = utc(2025, 3, 30, 0, 30);
        let mut e = Engine::new(cfg());
        let armed = seed(&mut e, t0, london());
        let gen_at_arm = e.snapshot().generation;
        assert_eq!(
            e.snapshot().phase,
            Phase::Night,
            "00:30 local is before sunrise"
        );

        // The clock jumps an hour.
        let out = e.handle(Input::OffsetChanged {
            observed: at(t0, Duration::minutes(1), plus_one_hour()),
        });
        let t = out.transition_timer.expect("still armed");
        assert_eq!(
            t.at_utc, armed.at_utc,
            "an absolute instant cannot be moved by the civil clock jumping"
        );
        assert_eq!(
            t.generation, gen_at_arm,
            "so the in-flight callback is still honoured rather than misread as stale"
        );
        assert_eq!(
            e.snapshot().offset,
            plus_one_hour(),
            "and the new offset is in force"
        );

        // Fire it, one minute past the deadline.
        let past = armed.at_utc + Duration::minutes(1);
        let out = e.handle(Input::TransitionTimerFired {
            generation: e.snapshot().generation,
            observed: at(t0, past - t0, plus_one_hour()),
        });
        assert!(out.frame.is_some(), "a frame was emitted");
        assert_eq!(
            e.snapshot().phase,
            Phase::Day,
            "and the phase flipped at the transition - which is what `Snapshot.phase`'s \
             provenance (the schedule is the sole source of truth) makes meaningful"
        );
        assert!(
            out.transition_timer.is_some_and(|n| n.at_utc > past),
            "and the next transition was armed, strictly in the future"
        );
    }

    /// Late delivery must DEGRADE GRACEFULLY, not jump.
    ///
    /// The deadline is 08:06 UTC; the callback is delivered at 20:00, twelve hours late. If
    /// the nominal deadline were authoritative the schedule would flip to Day and arm
    /// tonight's 16:02 sunset. Evaluating at `observed` instead finds 20:00 is already past
    /// that sunset and arms TOMORROW's sunrise — and correctly reports Night.
    #[test]
    fn late_callback_uses_observed_utc_now_not_the_nominal_deadline() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        let armed = seed(&mut e, t0, london());
        assert!(near(armed.at_utc, utc(2025, 1, 1, 8, 6)));

        let out = e.handle(Input::TransitionTimerFired {
            generation: e.snapshot().generation,
            observed: at(t0, Duration::hours(20), utc_off()),
        });
        assert!(
            out.frame.is_some(),
            "a late callback still produces a frame"
        );

        let next = out.transition_timer.expect("a deadline is armed");
        assert!(
            near(next.at_utc, utc(2025, 1, 2, 8, 6)),
            "evaluated at `observed`, the next deadline is TOMORROW's sunrise (USNO 08:06 \
             UTC); got {}",
            next.at_utc
        );
        assert!(
            !near(next.at_utc, utc(2025, 1, 1, 16, 2)),
            "and emphatically NOT tonight's sunset, which is what the nominal deadline would \
             have produced"
        );
        assert_eq!(
            e.snapshot().phase,
            Phase::Night,
            "and the phase is the one true at `observed`: 20:00 is well after a 16:01 sunset"
        );
        assert_eq!(
            e.snapshot().schedule.phase,
            Phase::Night,
            "the stored phase agrees here"
        );
    }

    /// CORE-11: "a fired transition timer arms a timer for the **next** transition".
    ///
    /// ⚠️ **This is the only test that can catch it.** Without `schedule.advance` in the
    /// `TransitionTimerFired` arm, `Schedule.next` would still hold the instant that just
    /// fired, so `t2 == t1` — a deadline in the PAST — and 01-03 could not have written
    /// this test at all because 01-03 had no schedule.
    #[test]
    fn firing_the_transition_timer_arms_a_timer_for_the_next_transition() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        let t1 = seed(&mut e, t0, london()).at_utc;
        assert_eq!(
            e.snapshot().phase,
            Phase::Night,
            "sanity: before sunrise we are Night"
        );

        // Fire exactly on time.
        let out = e.handle(Input::TransitionTimerFired {
            generation: e.snapshot().generation,
            observed: at(t0, t1 - t0, utc_off()),
        });
        let t2 = out
            .transition_timer
            .expect("a timer for the NEXT transition");

        assert!(
            t2.at_utc > t1,
            "the next deadline is strictly LATER than the one that fired"
        );
        assert!(
            near(t2.at_utc, utc(2025, 1, 1, 16, 2)),
            "and it is tonight's SUNSET - the other side - which USNO gives as 16:02 UTC; \
             got {}",
            t2.at_utc
        );
        assert_eq!(
            e.snapshot().phase,
            Phase::Day,
            "so the phase flipped to Day"
        );
        assert_ne!(
            t2.generation,
            TimerGeneration(0).next(),
            "and the deadline moved, so the generation was bumped"
        );
    }

    /// CORE-13's headline: a suspend/resume lands on a SNAPPED frame.
    ///
    /// The scenario is exactly the one CONTEXT forbids getting wrong: the machine is
    /// mid-fade at `t ≈ 0.4`, monotonic time advanced by 1 s while the wall clock advanced
    /// by 6 h. Finishing the stale fade, freezing mid-fade, and "resuming the remaining
    /// duration" all produce a progress value in (0, 1); only the snap produces exactly
    /// `0.0` or `1.0`.
    #[test]
    fn wake_from_suspend_snaps_to_the_phase_the_schedule_says() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        seed(&mut e, t0, london());

        // Fire at `t0` — before the sunrise deadline — purely to START a fade. The
        // schedule re-derives the phase from today's window and correctly leaves it Night,
        // because the sun has not risen at 00:00; what we want here is the fade.
        e.handle(Input::TransitionTimerFired {
            generation: e.snapshot().generation,
            observed: at(t0, Duration::zero(), utc_off()),
        });

        // Drive the fade to t = 0.4.
        e.handle(Input::FadeTick {
            observed: at(t0, Duration::seconds(4), utc_off()),
        });
        let mid = e.snapshot();
        assert!(
            (mid.progress - 0.4).abs() < 1e-12,
            "sanity: the machine really is mid-fade; got {}",
            mid.progress
        );
        assert!(
            mid.current != mid.target,
            "sanity: and really is between the two endpoints"
        );

        // Suspend: monotonic +1 s, wall clock +6 h. Built explicitly rather than through
        // `at`, because `at` derives `utc_now` FROM the elapsed monotonic value — which is
        // exactly the agreement this test must break.
        let resume = t0 + Duration::hours(6);
        let mut resumed = at(t0, Duration::seconds(5), utc_off());
        resumed.utc_now = resume;
        let out = e.handle(Input::Resumed { observed: resumed });

        // (a) a frame was emitted
        assert!(out.frame.is_some(), "a resume must paint something");

        let snap = e.snapshot();
        // (b) the progress SNAPPED: structurally 0.0 or 1.0, never ≈ 0.4
        assert!(
            snap.progress == 0.0 || snap.progress == 1.0,
            "a snap clears the fade anchor, so progress is structurally 0.0 or 1.0; got {}",
            snap.progress
        );
        assert!(
            (snap.progress - 0.4).abs() > 1e-9,
            "and in particular it is NOT the 0.4 the fade had reached"
        );

        // (c) the CURRENT == target iff the schedule says Night.
        assert_eq!(
            snap.phase,
            Phase::Night,
            "06:00 at London in January is Night"
        );
        assert_eq!(
            snap.current, snap.target,
            "so the tint is fully ON, which is what Night means"
        );

        // (d) the discontinuity is reported, and so is the recompute it caused.
        // prev observation was (t0 + 4 s, 4 s); this one is (t0 + 6 h, 5 s).
        // Δwall = 6 h − 4 s, Δmono = 1 s, so the skew is 6 h − 5 s.
        assert!(
            out.notices.contains(&Notice::WakeSkewDetected {
                wall_minus_mono: Duration::seconds(21_595),
            }),
            "the skew itself is observable; got {:?}",
            out.notices
        );
        assert!(
            recomputed_for(&out, RecomputeReason::WakeSkew),
            "and so is the recompute it forced"
        );

        // ...and the timer intent was replaced with the next transition, never left stale.
        let t = out
            .transition_timer
            .expect("a resumed machine still has a next transition");
        assert!(t.at_utc > resume, "and it is in the future");
        assert_eq!(
            t.generation,
            e.snapshot().generation,
            "and its generation is current"
        );
    }

    /// The single timer is still a single timer after a resume: no duplication, no
    /// accumulation, no generation churn from a redundant second resume.
    #[test]
    fn resume_does_not_duplicate_the_one_timer() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        seed(&mut e, t0, london());

        // Two resumes, both BEFORE the sunrise deadline, so both resolve the same instant.
        let first = e
            .handle(Input::Resumed {
                observed: at(t0, Duration::hours(1), utc_off()),
            })
            .transition_timer
            .expect("armed");
        let second = e
            .handle(Input::Resumed {
                observed: at(t0, Duration::hours(2), utc_off()),
            })
            .transition_timer
            .expect("armed");

        assert_eq!(
            second, first,
            "resuming twice yields the SAME single deadline: an Option cannot hold two, and \
             nothing about the resume moved it"
        );
        assert_eq!(
            second.generation,
            e.snapshot().generation,
            "and its generation is the current one, so a callback would be honoured"
        );
        assert!(
            second.at_utc > t0 + Duration::hours(2),
            "and it is in the future"
        );
    }

    /// CORE-12(b) on the tick path: crossing local midnight announces its own trigger and
    /// re-arms.
    #[test]
    fn local_day_rollover_on_a_tick_recomputes() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        seed(&mut e, t0, london());

        let midnight = t0 + Duration::days(1) + Duration::minutes(1);
        let out = e.handle(Input::FadeTick {
            observed: at(t0, midnight - t0, utc_off()),
        });

        assert_eq!(
            e.snapshot().local_date,
            d(2025, 1, 2),
            "the local day really did change"
        );
        assert!(
            recomputed_for(&out, RecomputeReason::LocalDayRollover),
            "and the rollover names itself; got {:?}",
            out.notices
        );
        let t = out.transition_timer.expect("a timer is armed");
        assert!(
            t.at_utc > midnight,
            "and it is in the future, never the one that just passed"
        );
        assert_eq!(
            e.snapshot().schedule.armed_from_local_date,
            Some(d(2025, 1, 2)),
            "and it belongs to the NEW day"
        );
        assert_eq!(
            t.generation,
            e.snapshot().generation,
            "and its generation is current"
        );
    }

    /// A recompute that MOVES the deadline invalidates the previous timer, and a callback
    /// carrying the old generation is ignored — with its notice surviving into `Output`.
    ///
    /// The deadline is moved by changing the location to the other hemisphere, whose sun
    /// times are hours apart.
    #[test]
    fn stale_generation_after_a_recompute_is_ignored() {
        let t0 = base();
        let mut e = Engine::new(cfg());
        e.handle(Input::Startup(at(t0, Duration::zero(), utc_off())));
        seed(&mut e, t0, london());
        let stale_generation = e.snapshot().generation;

        e.handle(Input::LocationAccepted {
            location: sydney(),
            observed: at(t0, Duration::seconds(2), utc_off()),
        });
        let current = e.snapshot().generation;
        assert_ne!(
            current, stale_generation,
            "sanity: a location change MOVES the deadline, so the generation must be bumped"
        );
        let stored_phase_before = e.snapshot().schedule.phase;

        // Fire with the SUPERSEDED generation. The instant is deliberately only a second
        // later, so the phase comparison below is like-for-like.
        //
        // ⚠️ **Why the two phase claims here are worded the way they are.**
        // `Snapshot.phase` is COMPUTED (`schedule.phase_at(last_utc)`), so it legitimately
        // changes as civil time advances no matter what any arm does — asserting it
        // unchanged across a long time jump would be asserting that time had stopped. The
        // STORED phase (`Snapshot.schedule.phase`) is the one only `advance` and `recompute`
        // write, so that is what "no phase flip" can honestly mean.
        let out = e.handle(Input::TransitionTimerFired {
            generation: stale_generation,
            observed: at(t0, Duration::seconds(3), utc_off()),
        });

        assert!(
            out.notices.contains(&Notice::StaleTimerIgnored {
                got: stale_generation,
                current
            }),
            "the notice SURVIVES into Output.notices - an early return here would discard it; \
             got {:?}",
            out.notices
        );
        assert!(out.frame.is_none(), "a stale callback must not draw");
        assert!(out.transition_timer.is_none(), "and must not re-arm");
        assert_eq!(
            e.snapshot().schedule.phase,
            stored_phase_before,
            "and the STORED phase is untouched - only `advance` writes it, and `advance` ran \
             nowhere near here"
        );
        assert_eq!(
            e.snapshot().generation,
            current,
            "and the generation the guard compares against is still the live one"
        );
    }

    /// Plan 01-05 step 2b: `Engine::new` reads `config.schedule`.
    ///
    /// Without it, `[schedule] mode/on/off` is parsed by `src/config.rs`, validated, and
    /// then DISCARDED — `ScheduleKind::Manual` would have no caller in Phase 1 and the
    /// phase goal ("a validated Config plus a timestamp becomes a per-output Mat3") would
    /// have no config-to-schedule path at all.
    #[test]
    fn manual_schedule_is_reachable_from_configuration() {
        let mut c = cfg();
        c.schedule = ScheduleConfig {
            mode: ScheduleMode::Manual,
            on: NaiveTime::from_hms_opt(20, 0, 0).expect("valid"),
            off: NaiveTime::from_hms_opt(7, 0, 0).expect("valid"),
        };
        let t0 = base();
        let mut e = Engine::new(c);
        let out = e.handle(Input::Startup(at(t0, Duration::zero(), utc_off())));

        assert_eq!(
            e.snapshot().schedule.kind,
            ScheduleKind::Manual {
                on: NaiveTime::from_hms_opt(20, 0, 0).expect("valid"),
                off: NaiveTime::from_hms_opt(7, 0, 0).expect("valid"),
            },
            "the mode, on and off from config reached the schedule"
        );
        // Manual mode needs NO location: the wall-clock rules are the schedule.
        assert_eq!(
            out.transition_timer.map(|t| t.at_utc),
            Some(t0 + Duration::hours(7)),
            "and at 00:00 local the next boundary is `off` — 07:00, which ENDS the Night half the \
             wall-clock rules put us in — with no solar input at all (09-02: the old `on` = 20:00 \
             expectation encoded the inverted seed phase)"
        );

        // The DEFAULT config must NOT be manual, or this test proves nothing.
        let plain = Engine::new(cfg());
        assert_eq!(
            plain.snapshot().schedule.kind,
            ScheduleKind::Auto,
            "the default is Auto; the DST policy stays a Schedule default because there is \
             no [schedule].policy key in the Phase 1 schema (asserted separately below)"
        );
        assert_eq!(
            DstResolutionPolicy::default(),
            DstResolutionPolicy::FirstValidAfterGap,
            "and the DST default is the one CONTEXT names"
        );
    }

    /// `Timelike` is used by the golden-time helpers above; this pins that they really do
    /// read hour/minute rather than something else, so a typo in a golden cannot silently
    /// compare the wrong pair.
    #[test]
    fn the_golden_helper_reads_what_it_claims_to() {
        let g = utc(2025, 1, 1, 8, 6);
        assert_eq!((g.hour(), g.minute()), (8, 6));
    }
}
