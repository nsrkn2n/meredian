//! LOCATION-4's sanity gates, the haversine behind the jump arm, and the `[location]` thresholds they
//! default to — **all of it with no bus, no thread and no clock**.
//!
//! # 🔴 WHY A SEPARATE FILE, AND WHY IT IS THE BUS-FREE HALF
//!
//! `tests/location_geoclue.rs` drives the real `#[proxy]` code against a real private `dbus-daemon`,
//! which is the only way to prove the WIRE half. It is also the slowest and least portable suite here:
//! every test needs `dbus-daemon` on `PATH` or it SKIPS, and a host without one would leave
//! LOCATION-4 with **no witness at all**.
//!
//! That is the hole this file closes. `Gate`, `GateVerdict` and `great_circle_m` are pure — no bus, no
//! connection, no thread, no clock — so every rule LOCATION-4 states is checkable on any machine, and
//! the only thing the live-bus suite adds is "the four numbers arrive over the wire and reach the gate".
//!
//! # 🔴 THE COORDINATES ARE RESEARCH'S, NOT INVENTED
//!
//! `05-RESEARCH.md`'s Q-E table measured every distance below with
//! [`EARTH_RADIUS_M`](meredian::location::EARTH_RADIUS_M) — 6 371 008.8 m — and recorded
//! London→Paris = 343.6 km, London→Oxford = 82.6 km and Tromsø→Reine = 303.7 km. The fixture uses
//! those exact coordinates and `great_circle_matches_the_measured_table` asserts the function against
//! the table, so a constant changed in one place and not the other is caught by a test rather than by
//! a reader noticing a fifth-significant-figure drift.
//!
//! # 🔴 EVERY TEST CARRIES A PLANTED POSITIVE
//!
//! A rejection test asserts only that something was rejected, which is equally satisfied by a gate
//! that rejects EVERYTHING — the "60 km fix rejected" test passes just as happily on a gate that
//! rejects 6 m fixes too. So each test here also asserts a case that MUST be accepted, or a distance
//! that MUST be inside the threshold, and each rejection assertion names the variant rather than
//! checking a boolean.

use meredian::location::{
    BackoffSchedule, DEFAULT_MAX_ACCURACY_M, DEFAULT_MAX_JUMP_M, EARTH_RADIUS_M, FIRST_FIX_TIMEOUT,
    Fix, Gate, GateVerdict, great_circle_m,
};
use std::time::Duration as StdDuration;

// ---------------------------------------------------------------------------
// RESEARCH Q-E's coordinates. `const`, so a mutation cannot silently re-seed the fixture.
// ---------------------------------------------------------------------------

/// London — the reference fix every relative case is measured from.
const LONDON: (f64, f64) = (51.5074, -0.1278);
/// Paris — 343.6 km from London, past the 100 km jump ceiling.
const PARIS: (f64, f64) = (48.8566, 2.3522);
/// Oxford — 82.6 km from London, INSIDE the ceiling. LOCATION-8's 5 km movement threshold needs a
/// real second fix at this distance, so 05-05 reuses the same pair.
const OXFORD: (f64, f64) = (51.7520, -1.2577);
/// Tromsø — 2 248 km from London, used only as "definitely past any ceiling".
const TROMSO: (f64, f64) = (69.65, 18.96);

/// The fixture's baseline tag, `T`. Chosen far from zero so an ordering test cannot pass because
/// every value underflowed to the same number.
const T: (u64, u64) = (1_700_000_000, 0);

/// A well-formed accuracy — LOCATION-7's own `3 km`, so the accept case's numbers are the
/// requirement's accept-path example verbatim.
const GOOD_ACCURACY_M: f64 = 3_000.0;
/// The reject case: 60 km, past the 50 km ceiling.
const BAD_ACCURACY_M: f64 = 60_000.0;

fn fix_at(lat: f64, lon: f64, accuracy_m: f64, timestamp: (u64, u64)) -> Fix {
    Fix {
        lat,
        lon,
        accuracy_m,
        timestamp,
    }
}

fn london(accuracy_m: f64, timestamp: (u64, u64)) -> Fix {
    fix_at(LONDON.0, LONDON.1, accuracy_m, timestamp)
}

fn paris(accuracy_m: f64, timestamp: (u64, u64)) -> Fix {
    fix_at(PARIS.0, PARIS.1, accuracy_m, timestamp)
}

fn oxford(accuracy_m: f64, timestamp: (u64, u64)) -> Fix {
    fix_at(OXFORD.0, OXFORD.1, accuracy_m, timestamp)
}

/// A gate carrying the REQUIREMENT's defaults, so these tests read as LOCATION-4 does.
fn default_gate() -> Gate {
    Gate::new(DEFAULT_MAX_ACCURACY_M, DEFAULT_MAX_JUMP_M)
}

// ---------------------------------------------------------------------------
// 1. accuracy
// ---------------------------------------------------------------------------

/// LOCATION-4: "reject accuracy above `max_accuracy_m` (default 50 km)".
#[test]
fn accuracy_above_max_is_rejected() {
    let mut gate = default_gate();

    assert_eq!(
        gate.check(&london(BAD_ACCURACY_M, T)),
        GateVerdict::RejectAccuracy {
            accuracy_m: BAD_ACCURACY_M,
            max_m: DEFAULT_MAX_ACCURACY_M,
        },
        "🔴 LOCATION-4: a 60 km fix is past the 50 km ceiling and must be rejected, and the \
         verdict must carry BOTH numbers so `status` can explain the refusal later"
    );

    // 🔴 THE PLANTED POSITIVE: the SAME position at a good accuracy is accepted. Without this the
    // test above is satisfied by a gate that rejects every fix, including London's.
    assert_eq!(
        gate.check(&london(GOOD_ACCURACY_M, (T.0 + 1, T.1))),
        GateVerdict::Accept,
        "🔴 PLANTED POSITIVE: the same coordinates at 3 km are inside the ceiling and MUST be \
         accepted — otherwise the rejection above proves only that the gate rejects things"
    );

    // And the ceiling is INCLUSIVE at the boundary, which is the reading that makes "above" mean
    // strictly above.
    let mut edge = default_gate();
    assert_eq!(
        edge.check(&london(DEFAULT_MAX_ACCURACY_M, T)),
        GateVerdict::Accept,
        "🔴 `above max_accuracy_m` is STRICTLY above: a fix exactly AT the ceiling is not 'above' \
         it, so it is accepted. A `>=` here would reject a 50.000 km fix the requirement allows"
    );
}

// ---------------------------------------------------------------------------
// 2. (0, 0)
// ---------------------------------------------------------------------------

/// LOCATION-4: "reject `(0, 0)`". The Null Island sentinel, whatever its accuracy says.
#[test]
fn null_island_is_rejected_even_with_good_accuracy() {
    let mut gate = default_gate();

    assert_eq!(
        gate.check(&fix_at(0.0, 0.0, GOOD_ACCURACY_M, T)),
        GateVerdict::RejectNullIsland,
        "🔴 LOCATION-4: `(0, 0)` is the sentinel and is rejected even at 3 km accuracy — a \
         confident-looking fix in the middle of the Gulf of Guinea is a provider reporting 'I have \
         nothing', not a fix"
    );

    // 🔴 THE PLANTED POSITIVE, AND IT IS THE ONE THAT PROVES THE RULE IS AN EXACT ZERO. A tenth of
    // a degree is ~11 km from the sentinel, well inside any jump ceiling, and must be ACCEPTED — so
    // the rule is "both exactly zero", not "both near zero". An epsilon comparison would fail here,
    // and would silently throw away a real fix off the coast of Africa.
    assert_eq!(
        gate.check(&fix_at(0.0, 0.0001, GOOD_ACCURACY_M, (T.0 + 1, T.1))),
        GateVerdict::Accept,
        "🔴 PLANTED POSITIVE: `(0.0, 0.0001)` is ~11 km from the sentinel and MUST be accepted. \
         This is what distinguishes the exact-zero rule from a fuzz rule, and an epsilon \
         implementation fails exactly here"
    );
}

// ---------------------------------------------------------------------------
// 3. jump, and the first-fix exemption
// ---------------------------------------------------------------------------

/// LOCATION-4: "reject a jump beyond `max_jump_m` (default 100 km) **unless it is the first fix**".
#[test]
fn a_jump_beyond_max_is_rejected_but_the_first_fix_is_exempt() {
    // 🔴 THE FIRST-FIX EXEMPTION IS ITS OWN PLANTED POSITIVE, asserted on a FRESH gate: with no
    // reference there is nothing to have jumped FROM, so Paris must be accepted outright. A gate that
    // compared against `(0, 0)` as an implicit origin would reject this — 5 570 km away — and the
    // requirement's exemption would be unimplemented while every other assertion still passed.
    let mut fresh = default_gate();
    assert_eq!(
        fresh.check(&paris(GOOD_ACCURACY_M, T)),
        GateVerdict::Accept,
        "🔴 PLANTED POSITIVE: the FIRST fix is jump-exempt, so a fresh gate accepts Paris outright. \
         An implementation that seeded `last` with `(0, 0)` would reject it (5 570 km) and satisfy \
         every other test in this file"
    );

    // The same Paris, from a gate that has already accepted London.
    let mut gate = default_gate();
    assert_eq!(gate.check(&london(GOOD_ACCURACY_M, T)), GateVerdict::Accept);
    match gate.check(&paris(GOOD_ACCURACY_M, (T.0 + 1, T.1))) {
        GateVerdict::RejectJump { distance_m, max_m } => {
            assert!(
                (distance_m - 343_556.5).abs() < 1.0,
                "🔴 the verdict must carry the MEASURED distance in metres, and RESEARCH's table \
                 measured London→Paris at 343 556.5 m with `EARTH_RADIUS_M = {:.1}`. Got {distance_m}",
                EARTH_RADIUS_M
            );
            assert_eq!(
                max_m, DEFAULT_MAX_JUMP_M,
                "the verdict must carry the ceiling it broke"
            );
        }
        other => panic!(
            "🔴 343.6 km is past the 100 km ceiling and must be a jump rejection; got {other:?}"
        ),
    }

    // 🔴 THE OTHER PLANTED POSITIVE: 82.6 km is INSIDE the ceiling and is the SAME geometry 05-05's
    // LOCATION-8 movement threshold reuses. A jump gate that rejected it would be rejecting ordinary
    // travel, and would report a fix as a teleport on every train journey.
    let mut train = default_gate();
    assert_eq!(
        train.check(&london(GOOD_ACCURACY_M, T)),
        GateVerdict::Accept
    );
    assert_eq!(
        train.check(&oxford(GOOD_ACCURACY_M, (T.0 + 1, T.1))),
        GateVerdict::Accept,
        "🔴 PLANTED POSITIVE: London→Oxford is 82.6 km — between 5 km and 100 km — and MUST be \
         accepted. This is the same pair 05-05's movement threshold reuses"
    );
}

// ---------------------------------------------------------------------------
// 4. ordering
// ---------------------------------------------------------------------------

/// LOCATION-4: "out-of-order updates are ignored" — and so is a REPEAT of the last tag.
#[test]
fn out_of_order_and_duplicate_timestamps_are_ignored() {
    let mut gate = default_gate();
    assert_eq!(gate.check(&london(GOOD_ACCURACY_M, T)), GateVerdict::Accept);

    assert_eq!(
        gate.check(&oxford(GOOD_ACCURACY_M, (T.0 - 1, T.1))),
        GateVerdict::RejectOutOfOrder {
            got: (T.0 - 1, T.1),
            last: T,
        },
        "🔴 LOCATION-4: a tag OLDER than the last accepted fix is out of order and is ignored, and \
         the verdict must carry BOTH tags so the staleness is explainable"
    );

    // 🔴 THE DUPLICATE ARM, and it is not a reading of the requirement — it is what "ignored" costs.
    // Re-accepting an identical `tt` would be re-accepting the SAME observation, which would move the
    // jump reference without any new measurement behind it.
    assert_eq!(
        gate.check(&oxford(GOOD_ACCURACY_M, T)),
        GateVerdict::RejectOutOfOrder { got: T, last: T },
        "🔴 a tag EQUAL to the last accepted one is ignored too: re-accepting it would be \
         re-accepting the same fix and would move the jump reference with no new observation"
    );

    // 🔴 THE PLANTED POSITIVE: a genuinely NEWER tag is accepted. Without it, the two rejections above
    // are equally satisfied by a gate that rejects everything after the first fix.
    assert_eq!(
        gate.check(&oxford(GOOD_ACCURACY_M, (T.0 + 1, T.1))),
        GateVerdict::Accept,
        "🔴 PLANTED POSITIVE: `T+1` is newer than the last accepted `T`, is 82.6 km away (inside \
         the ceiling), and MUST be accepted — so the two rejections above are the ORDERING rule firing \
         and not the gate simply refusing to move"
    );
}

// ---------------------------------------------------------------------------
// 5. the mutation this whole file exists for
// ---------------------------------------------------------------------------

/// 🔴 **A REJECTED FIX MUST NOT MOVE THE GATE'S REFERENCE.** This is the single test that kills the
/// `self.last = Some(*fix)` mutation placed BEFORE the checks instead of after them.
///
/// The sequence is load-bearing: London is accepted, then a fix that is rejected for ACCURACY (Paris at
/// 60 km) arrives, then a perfectly good Oxford arrives. If the rejected Paris had moved `last`, the
/// Oxford would be judged against Paris — 411.5 km — and rejected as a jump that never happened, and
/// the daemon would sit at London forever while a user drove to Oxford.
#[test]
fn a_rejected_fix_does_not_move_the_gate_reference() {
    let mut gate = default_gate();

    assert_eq!(gate.check(&london(GOOD_ACCURACY_M, T)), GateVerdict::Accept);

    // Rejected — for accuracy, which is arm 1, so it never reaches the jump arm at all.
    assert_eq!(
        gate.check(&paris(BAD_ACCURACY_M, (T.0 + 1, T.1))),
        GateVerdict::RejectAccuracy {
            accuracy_m: BAD_ACCURACY_M,
            max_m: DEFAULT_MAX_ACCURACY_M,
        },
        "the 60 km Paris fix is rejected on accuracy"
    );

    // 🔴 THE ASSERTION. Oxford is 82.6 km from LONDON (inside the ceiling) and 411.5 km from PARIS
    // (outside it). Accepting it therefore proves the reference is still London: the two outcomes are
    // not distinguished by a tolerance, they are on opposite sides of the threshold.
    assert_eq!(
        gate.check(&oxford(GOOD_ACCURACY_M, (T.0 + 2, T.1))),
        GateVerdict::Accept,
        "🔴 the ACCEPTED reference must still be LONDON. Oxford is 82.6 km from London (inside the \
         100 km ceiling) and 411.5 km from Paris (outside it), so a `last` that the rejected Paris \
         had advanced would reject this — which is the 'update `last` before checking' mutation, and \
         it is a daemon frozen on the fix it started with"
    );
}

// ---------------------------------------------------------------------------
// 6. the haversine itself
// ---------------------------------------------------------------------------

/// 🔴 **THE FUNCTION IS PINNED TO THE TABLE, NOT JUST USED BY IT.** Every other test in this file
/// asserts a VERDICT; this one asserts the MEASUREMENT, because a gate can be perfectly self-consistent
/// and still disagree with the research the plan cites.
#[test]
fn great_circle_matches_the_measured_table() {
    let london_paris_m = great_circle_m(LONDON.0, LONDON.1, PARIS.0, PARIS.1);
    let london_oxford_m = great_circle_m(LONDON.0, LONDON.1, OXFORD.0, OXFORD.1);

    assert!(
        (london_paris_m - 343_556.5).abs() < 100.0,
        "🔴 RESEARCH's Q-E table measured London→Paris at 343.6 km with `EARTH_RADIUS_M = {:.1}`, \
         i.e. 343 556.5 m to within its own rounding. The haversine returned {london_paris_m} m — a \
         different radius constant or a law-of-cosines form would land elsewhere here",
        EARTH_RADIUS_M
    );
    assert!(
        (london_oxford_m - 82_595.0).abs() < 100.0,
        "🔴 RESEARCH measured London→Oxford at 82.6 km = 82 595.0 m. Got {london_oxford_m} m"
    );

    // 🔴 PLANTED POSITIVE (a): a point is zero from itself, EXACTLY — not merely small. A haversine
    // written with a `max(0.0, …)` that also clamped the result, or an `atan2` form that returned
    // 6.1e-17 here, would still satisfy an "almost zero" assertion; this one does not.
    assert_eq!(
        great_circle_m(LONDON.0, LONDON.1, LONDON.0, LONDON.1),
        0.0,
        "🔴 PLANTED POSITIVE: a point's distance to ITSELF is exactly 0.0"
    );

    // 🔴 PLANTED POSITIVE (b): the two directions agree. Haversine is symmetric by construction, but
    // an implementation that swapped an argument would not be, and the gate would then judge a
    // round-trip differently in each direction.
    assert_eq!(
        great_circle_m(PARIS.0, PARIS.1, LONDON.0, LONDON.1),
        london_paris_m,
        "🔴 PLANTED POSITIVE: the distance is symmetric — London→Paris and Paris→London agree exactly"
    );

    // And a genuinely far pair, which the table records as 303.7 km for Tromsø→Reine and which is
    // here London→Tromsø: past any ceiling this crate has.
    assert!(
        great_circle_m(LONDON.0, LONDON.1, TROMSO.0, TROMSO.1) > DEFAULT_MAX_JUMP_M,
        "🔴 PLANTED POSITIVE: London→Tromsø is over 2 000 km and is past the 100 km ceiling"
    );
}

// ---------------------------------------------------------------------------
// 7. non-finite
// ---------------------------------------------------------------------------

/// 🔴 **A NON-FINITE FIX IS NEVER ACCEPTED — the `NaN > x is false` trap.** Every comparison against
/// `NaN` is false, so a gate written as `accuracy_m > max` alone ACCEPTS a NaN accuracy and a NaN
/// coordinate, and a schedule then computes from a position nobody located.
#[test]
fn non_finite_fixes_never_accept() {
    for (name, bad) in [
        (
            "NaN latitude",
            fix_at(f64::NAN, LONDON.1, GOOD_ACCURACY_M, T),
        ),
        ("NaN accuracy", london(f64::NAN, T)),
        (
            "+Inf longitude",
            fix_at(LONDON.0, f64::INFINITY, GOOD_ACCURACY_M, T),
        ),
        (
            "-Inf latitude",
            fix_at(f64::NEG_INFINITY, LONDON.1, GOOD_ACCURACY_M, T),
        ),
        ("NaN accuracy on a first fix", london(f64::NAN, T)),
    ] {
        let mut gate = default_gate();
        match gate.check(&bad) {
            GateVerdict::RejectAccuracy { accuracy_m, .. } => {
                // 🔴 WHAT THE VERDICT MUST REPORT DEPENDS ON WHICH FIELD WAS NON-FINITE, and both
                // shapes are the plan's design. When ACCURACY is the offending field, the verdict
                // carries it, so it is non-finite or over the ceiling. When a COORDINATE is the
                // offending field, the guard is folded into the same arm — non-finite coordinates
                // are rejected as "an unusable accuracy measurement", because a position that is
                // not a number has no accuracy that can be trusted either — and the verdict then
                // honestly reports the (finite) accuracy the fix claimed. Asserting the over-ceiling
                // shape unconditionally would fail the coordinate cases while the gate behaved
                // exactly as specified.
                if !bad.accuracy_m.is_finite() {
                    assert!(
                        !accuracy_m.is_finite(),
                        "a non-finite ACCURACY must be reported back as such: {accuracy_m}"
                    );
                } else if !bad.lat.is_finite() || !bad.lon.is_finite() {
                    assert_eq!(
                        accuracy_m, bad.accuracy_m,
                        "a non-finite COORDINATE is rejected in the accuracy arm, and the verdict \
                         still reports the accuracy the fix claimed: {accuracy_m}"
                    );
                } else {
                    panic!("this case's offending field is neither accuracy nor a coordinate");
                }
            }
            other => panic!(
                "🔴 {name} must never be ACCEPTED — every comparison against NaN is \
                            false, so an unguarded `>` accepts it. Got {other:?}"
            ),
        }
    }

    // 🔴 THE PLANTED POSITIVE, and it is on a FRESH gate each time: the rejections above would all be
    // satisfied by a gate that rejected everything.
    let mut gate = default_gate();
    assert_eq!(
        gate.check(&london(GOOD_ACCURACY_M, T)),
        GateVerdict::Accept,
        "🔴 PLANTED POSITIVE: the same gate accepts a finite fix — so the rejections above are the \
         non-finite guard firing and not the gate simply refusing"
    );
}

// ---------------------------------------------------------------------------
// 8. the defaults, and the config keys that resolve to them
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-4'S DEFAULTS ARE THE REQUIREMENT'S NUMBERS, AND `[location]` CAN OVERRIDE THEM.**
///
/// `.planning/REQUIREMENTS.md` says "default 50 km" and "default 100 km" verbatim; a gate whose
/// default were 5 km would reject every indoor fix and the requirement would be unmet while every
/// behavioural test in this file still passed, because they all build the gate from the constants.
/// So the constants themselves are asserted against the requirement's numbers.
#[test]
fn defaults_are_the_requirements_numbers() {
    assert_eq!(
        DEFAULT_MAX_ACCURACY_M, 50_000.0,
        "🔴 LOCATION-4: `max_accuracy_m` defaults to 50 km"
    );
    assert_eq!(
        DEFAULT_MAX_JUMP_M, 100_000.0,
        "🔴 LOCATION-4: `max_jump_m` defaults to 100 km"
    );
    assert_eq!(
        EARTH_RADIUS_M, 6_371_008.8,
        "🔴 the haversine constant RESEARCH's Q-E table was measured with; rounding it to 6 371 000 \
         would make the table wrong in the fifth significant figure"
    );

    // A positive `max_accuracy_m` really is honoured, so the constant is not the only way in.
    let mut tight = Gate::new(1_500.0, DEFAULT_MAX_JUMP_M);
    assert_eq!(
        tight.check(&london(GOOD_ACCURACY_M, T)),
        GateVerdict::RejectAccuracy {
            accuracy_m: GOOD_ACCURACY_M,
            max_m: 1_500.0,
        },
        "a 3 km fix is past a 1.5 km ceiling, so `Gate::new`'s argument is honoured and not ignored"
    );

    // ── The config keys ──
    //
    // `[location]` is PARSE-ONLY in this plan, so what is provable today is that the keys survive a
    // real `config::load` of a real file and that an illegal value is refused with its key named.
    // That the loaded values REACH the gate is 05-04's wiring — the hand-off from `run_code` is
    // recorded in `05-02-SUMMARY.md`.
    let good = tempfile::tempdir().expect("temp dir");
    let good_path = good.path().join("config.toml");
    std::fs::write(
        &good_path,
        "[location]\nmax_accuracy_m = 1500.0\nmax_jump_m = 25000.0\n",
    )
    .expect("write config");
    meredian::config::load(&good_path).expect(
        "🔴 a `[location]` table with two legal thresholds must load: LOCATION-4's defaults are only \
         \"defaults\" if a user can override them",
    );

    // ⚠️ A CONFIG WITH NO `[location]` TABLE MUST STILL PARSE, byte-identically to today's — every
    // existing config file in the wild omits it.
    let bare = tempfile::tempdir().expect("temp dir");
    let bare_path = bare.path().join("config.toml");
    std::fs::write(
        &bare_path,
        "[schedule]\nmode = \"manual\"\non = \"20:00\"\noff = \"07:00\"\n",
    )
    .expect("write config");
    meredian::config::load(&bare_path).expect(
        "🔴 a config with NO `[location]` table must still load — an absent section is legal",
    );

    for (key, bad_value) in [("max_accuracy_m", "-1.0"), ("max_jump_m", "-1.0")] {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, format!("[location]\n{key} = {bad_value}\n")).expect("write config");
        let err = meredian::config::load(&path).expect_err("a negative threshold must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains(key),
            "🔴 the message must NAME the offending key: `toml` does not prefix a dotted path (see \
             `tests/config_failfast.rs`), so the deserialiser has to say which key it was. Got: {msg}"
        );
        assert!(
            msg.contains("metres") && msg.contains(">= 0"),
            "🔴 and it must name the RULE, not just the key: {msg}"
        );
    }

    // A non-finite value is refused on the same rule — `toml` spells it `nan`/`inf`, and a threshold
    // that accepts either would let the gate accept every fix (`NaN > x` is false).
    let nan_dir = tempfile::tempdir().expect("temp dir");
    let nan_path = nan_dir.path().join("config.toml");
    std::fs::write(&nan_path, "[location]\nmax_accuracy_m = nan\n").expect("write config");
    let err = meredian::config::load(&nan_path).expect_err("NaN must be rejected");
    assert!(
        err.to_string().contains("max_accuracy_m"),
        "a NaN threshold must be rejected and named: {err}"
    );
}

// ---------------------------------------------------------------------------
// 9. LOCATION-5 — the backoff schedule, as pure data
// ---------------------------------------------------------------------------

/// 🔴 **LOCATION-5's SCHEDULE, PINNED TO THE REQUIREMENT'S OWN NUMBERS.** "5 s → 30 min,
/// exponentially" is a requirement sentence, not a tuning choice, so the schedule is asserted as
/// data — and asserted against a schedule whose FIRST delay is not `initial` (cap < initial), which
/// is the mutation that silently changes the requirement while every exponential-looking assertion
/// still passes.
#[test]
fn backoff_schedule_is_exponential_capped_and_inclusive() {
    // The requirement's numbers, literally.
    assert_eq!(
        BackoffSchedule::DEFAULT,
        BackoffSchedule {
            initial: StdDuration::from_secs(5),
            cap: StdDuration::from_secs(30 * 60),
            factor: 2,
        },
        "🔴 LOCATION-5: 5 s initial, 30 min cap, doubling — the requirement's own words"
    );

    // The curve: 5, 10, 20, …, 1280, then capped at 1800 forever.
    let expected_secs = [
        5u64, 10, 20, 40, 80, 160, 320, 640, 1280, 1800, 1800, 1800, 1800,
    ];
    for (attempt, expected) in expected_secs.iter().enumerate() {
        assert_eq!(
            BackoffSchedule::DEFAULT.next_delay(attempt as u32),
            StdDuration::from_secs(*expected),
            "🔴 attempt {attempt} must sleep {expected}s — exponential until the cap, then flat"
        );
    }

    // 🔴 THE PLANTED POSITIVE, and it is the mutation that matters: a schedule whose cap is
    // SMALLER than its initial must return exactly `cap` for EVERY attempt — never `initial`,
    // which would exceed the ceiling the caller asked for. An implementation that clamped only
    // the multiplied results would return 5 s here and quietly over-wait forever.
    let small = BackoffSchedule {
        initial: StdDuration::from_secs(5),
        cap: StdDuration::from_secs(2),
        factor: 2,
    };
    let mut previous = StdDuration::ZERO;
    for attempt in 0..=6u32 {
        let delay = small.next_delay(attempt);
        assert_eq!(
            delay, small.cap,
            "🔴 cap < initial must yield exactly cap at attempt {attempt}"
        );
        // Equality here IS the two-sided bound the plan states: "≥ cap and ≤ cap" collapses to
        // exactly cap, and that is what a saturating schedule promises — never below the ceiling,
        // never above it.
        assert_eq!(
            delay, small.cap,
            "🔴 the delay must be both at and under the cap — i.e. exactly it — at attempt {attempt}"
        );
        // Monotone: a later attempt never waits LESS than an earlier one.
        assert!(
            delay >= previous,
            "🔴 the schedule must be monotone — attempt {attempt} waited less than its predecessor"
        );
        previous = delay;
    }

    // And attempt 0 is `initial` exactly, for a schedule whose cap is not binding.
    assert_eq!(
        BackoffSchedule::DEFAULT.next_delay(0),
        BackoffSchedule::DEFAULT.initial,
        "🔴 attempt 0 is the INITIAL delay — the first failure waits 5 s, not 10"
    );

    // An absurd attempt number saturates rather than panicking or exceeding the cap.
    assert_eq!(
        BackoffSchedule::DEFAULT.next_delay(u32::MAX),
        BackoffSchedule::DEFAULT.cap,
        "🔴 the multiplication saturates, so an absurd attempt number lands on the cap"
    );
}

/// 🔴 **THE FIRST-FIX WINDOW IS A DESIGN PARAMETER, AND THIS IS THE LEGITIMATE WALL-CLOCK
/// ASSERTION** — the opposite of Phase 4's M98, which widened a threshold until a run went green.
/// Here the number is a design choice (`FIRST_FIX_TIMEOUT`), so constraining it is constraining the
/// parameter: raising it past the point where a never-answering provider is indistinguishable from a
/// broken one fails here, which is exactly what should happen.
#[test]
fn the_first_fix_window_is_a_bounded_design_parameter() {
    assert!(
        FIRST_FIX_TIMEOUT > StdDuration::ZERO,
        "a zero window would tear down every connection before any provider could answer"
    );
    assert!(
        FIRST_FIX_TIMEOUT <= StdDuration::from_secs(300),
        "🔴 the window bounds how long a started-but-silent provider holds the thread before the \
         watchdog re-acquires. It is {FIRST_FIX_TIMEOUT:?} and must stay at or under 300 s — a \
         larger value makes 'started, no fix yet' indistinguishable from 'broken client' for \
         minutes at a time."
    );
}
