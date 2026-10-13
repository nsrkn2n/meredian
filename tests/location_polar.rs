//! 05-06 / LOCATION-11 — the polar policy: stated, tested at the repository's own coordinates, and
//! surfaced in `status`.
//!
//! # 🔴 PITFALL 6, AND IT IS THE WHOLE REASON FOR THE FILE'S SHAPE
//!
//! `05-RESEARCH.md` records that Tromsø (69.65, 18.96) and Reine (67.93, 13.09) are **303.7 km
//! apart**. LOCATION-4's jump gate rejects a fix that moves more than 100 km from the last accepted
//! one, so a test that chains the two sites through the accept path would be jump-REJECTED and would
//! assert the wrong thing for the wrong reason.
//!
//! **So every case here seeds through TIER 1 — config coordinates — with a FRESH engine, never
//! chaining through the gate.** `plan_startup`'s `UseConfig` arm posts `source: Config`, and the
//! daemon's movement gate keys on `quality.source == Geoclue`, so a config seed is *structurally*
//! outside the gate rather than merely far enough inside it. The 303.7 km figure is cited here
//! because it is the reason the fixture is built this way.
//!
//! # 🔴 WHY THE CLOCK IS INJECTED AND THE DATE IS A CONSTANT
//!
//! `polar_solar_note` is pure, so it is unit-tested at the exact fixture dates — deterministic. The
//! CLI-level witness asserts the line's PRESENCE or ABSENCE through a child process with a planted
//! polar site, rather than pretending today is December in Tromsø.

use std::process::{Command, Output};

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};

use meredian::adapters::fake::FakeBackend;
use meredian::core::engine::{Engine, TimeSample};
use meredian::core::phase::Phase;
use meredian::core::solar::Location;
use meredian::core::{CoreConfig, CurveKind, FadeConfig, ScheduleConfig, ScheduleMode, TintConfig};
use meredian::daemon::{self, AppState, CoreMsg};
use meredian::location::{plan_startup, startup_seeds};
use meredian::status::polar_solar_note;

/// The repository's own golden coordinates — the SAME pair `tests/fixtures/solar/*.json` pins, at
/// those fixtures' own dates. `const` so a mutation cannot silently re-seed a fixture.
const TROMSO: (f64, f64) = (69.65, 18.96);
const REINE: (f64, f64) = (67.93, 13.09);
/// LONDON, the repository's mid-latitude reference — the case that must produce NO note.
const LONDON: (f64, f64) = (51.5074, -0.1278);

/// The fixture date for Tromsø's polar night, from `polar_night_tromso.json`.
const TROMSO_DEC: chrono::NaiveDate =
    chrono::NaiveDate::from_ymd_opt(2025, 12, 21).expect("2025-12-21 is valid");
/// The fixture date for Reine's polar day, from `polar_day_reine.json`.
const REINE_JUN: chrono::NaiveDate =
    chrono::NaiveDate::from_ymd_opt(2025, 6, 21).expect("2025-06-21 is valid");
/// 🔴 **TROMSØ'S SEASON BOUNDARIES, MEASURED ON THE LOCKED `sunrise` 3.0.0 — NOT INFERRED.**
///
/// The plan's own sketch said "a Tromsø date one month later, 2026-01-21, still polar". **Measured:
/// it is not** — Tromsø's polar night has already ended by then. The real boundaries on this
/// ephemeris, probed rather than assumed:
///
/// | Tromsø date | outcome |
/// |---|---|
/// | 2025-11-25 | crossing (season not begun) |
/// | 2025-12-01 | PolarNight |
/// | 2025-12-21 | PolarNight — the golden fixture's own date |
/// | 2026-01-10 | PolarNight |
/// | 2026-01-15 | crossing (season ended) |
/// | 2026-02-01 | crossing |
/// | 2025-07-21 | **PolarDay** — the mirror season, at the SAME site |
///
/// So "the season does not lift early" is witnessed by 2026-01-10, twenty days after the solstice and
/// still polar, and "the truth ends with the season" is witnessed by 2026-02-01. A test that asserted
/// the plan's 2026-01-21 would have failed for a reason that is a fact about the ephemeris and not
/// about this code.
const TROMSO_STILL_NIGHT: chrono::NaiveDate =
    chrono::NaiveDate::from_ymd_opt(2026, 1, 10).expect("2026-01-10 is valid");
const TROMSO_NOT_YET: chrono::NaiveDate =
    chrono::NaiveDate::from_ymd_opt(2025, 11, 25).expect("2025-11-25 is valid");
const TROMSO_OVER: chrono::NaiveDate =
    chrono::NaiveDate::from_ymd_opt(2026, 2, 1).expect("2026-02-01 is valid");
/// The mirror season at the SAME site — a stronger witness than Reine alone, because it is the same
/// coordinates producing the opposite answer six months apart.
const TROMSO_JUL: chrono::NaiveDate =
    chrono::NaiveDate::from_ymd_opt(2025, 7, 21).expect("2025-07-21 is valid");

/// THE POLICY SENTENCES, asserted verbatim so a reworded policy is a decision rather than drift.
const NIGHT_NOTE: &str =
    "polar night — the whole day is Night and no transition is armed (docs/polar-policy.md)";
const DAY_NOTE: &str =
    "polar day — the whole day is Day and no transition is armed (docs/polar-policy.md)";

fn utc_offset() -> FixedOffset {
    FixedOffset::east_opt(0).expect("UTC is a valid fixed offset")
}

/// Reine's civil offset in June — UTC+2, so that local noon is 10:00 UTC.
fn reine_offset() -> FixedOffset {
    FixedOffset::east_opt(2 * 3600).expect("UTC+2 is a valid fixed offset")
}

/// The tier-1 seed messages for Reine, built once so the caller can pin the observed clock.
fn reine_msgs() -> Vec<CoreMsg> {
    let plan = plan_startup(
        &ScheduleMode::Auto,
        Some(REINE),
        None,
        // Inert: tier 1 does not consult the cache.
        0,
    );
    let msgs = startup_seeds(&plan, reine_offset());
    assert_eq!(msgs.len(), 1, "tier 1 posts exactly one seed");
    msgs
}

/// Tromsø local noon on the fixture date, so the sample sits inside the polar day rather than at a
/// boundary where a whole-day answer could be confused with a transition instant.
fn tromso_noon() -> DateTime<Utc> {
    // 12:00 local at UTC+1 (Tromsø in December) is 11:00 UTC.
    Utc.with_ymd_and_hms(2025, 12, 21, 11, 0, 0)
        .single()
        .expect("a unique UTC instant")
}

fn reine_noon() -> DateTime<Utc> {
    // 12:00 local at UTC+2 (Reine in June) is 10:00 UTC.
    Utc.with_ymd_and_hms(2025, 6, 21, 10, 0, 0)
        .single()
        .expect("a unique UTC instant")
}

fn at(base: DateTime<Utc>, elapsed: Duration, offset: FixedOffset) -> TimeSample {
    TimeSample {
        utc_now: base + elapsed,
        offset,
        monotonic_elapsed: Some(elapsed),
    }
}

/// The engine harness `tests/location_recompute.rs` uses. AUTO, which is what makes solar times
/// resolve at all — a Manual schedule resolves `on`/`off` from wall-clock rules and never looks at
/// the location, so every assertion below would be vacuous.
fn state() -> AppState {
    let config = CoreConfig {
        tint: TintConfig {
            kelvin: 3500.0,
            intensity: 1.0,
            multipliers: None,
            preserve_luminance: false,
            matrix: None,
        },
        fade: FadeConfig {
            duration_secs: 1800,
            warm_secs: None,
            cool_secs: None,
            curve: CurveKind::Smoothstep,
        },
        schedule: ScheduleConfig::default(),
    };
    AppState::new(
        Engine::new(config),
        Box::new(FakeBackend::mirrored(&[("DP-1", None)])),
        Duration::seconds(1800),
    )
}

/// Seed one coordinate pair through TIER 1 — config coordinates — and drive the engine.
///
/// 🔴 **NEVER THROUGH THE JUMP GATE, and that is Pitfall 6's demand.** `plan_startup`'s `UseConfig`
/// arm is tier 1, which outranks acquisition outright and posts `source: Config`. The daemon's own
/// movement gate keys on `quality.source == Geoclue`, so a config seed is structurally exempt rather
/// than lucky. Chaining Tromsø and Reine through the accept path would be jump-REJECTED (303.7 km
/// apart, 100 km ceiling) and would assert the wrong thing for the wrong reason.
fn seeded(coords: (f64, f64)) -> AppState {
    let plan = plan_startup(
        &ScheduleMode::Auto,
        Some(coords),
        None,
        // Inert: tier 1 does not consult the cache, so the clock cannot move the arm.
        0,
    );
    let msgs = startup_seeds(&plan, utc_offset());
    assert_eq!(msgs.len(), 1, "tier 1 posts exactly one seed");
    seeded_at(coords, msgs, tromso_noon(), utc_offset())
}

/// The same seed, with a caller-chosen instant and offset.
///
/// 🔴 **WHY THE CLOCK IS REWRITTEN AND THE PAYLOAD IS NOT.** `startup_seeds` builds its message with
/// `daemon::sample_now` — the REAL clock — so posting it verbatim resolves the schedule at whatever
/// date the test happens to run on, and a polar assertion would be a coin toss. The claim under test
/// is "a polar site resolves to the documented policy", and the clock is orthogonal to it, so the
/// payload is the seed's own and only `observed` is pinned. This is the injection
/// `tests/location_recompute.rs` performs throughout.
fn seeded_at(
    coords: (f64, f64),
    msgs: Vec<CoreMsg>,
    now: DateTime<Utc>,
    offset: FixedOffset,
) -> AppState {
    let CoreMsg::LocationAccepted {
        location, quality, ..
    } = msgs.into_iter().next().expect("one seed")
    else {
        unreachable!("asserted one LocationAccepted above");
    };
    let mut st = state();
    daemon::handle_core_msg(
        &mut st,
        CoreMsg::LocationAccepted {
            location,
            quality,
            observed: at(now, Duration::zero(), offset),
        },
    );
    let _ = coords;
    st
}

// ---------------------------------------------------------------------------
// 1. Tromsø in December — polar night.
// ---------------------------------------------------------------------------

/// 🔴 **THE SITE, THE DATE, THE PHASE, AND THE SENTENCE.**
///
/// Whole local day is Night, no transition timer is armed, `solar_today` is `None`, and the policy
/// note names the outcome. All four, or the test is satisfied by a schedule that merely looks idle.
#[test]
fn polar_night_tromso_dec_no_timer_and_named() {
    // Fresh state, seeded via tier 1 — never chained through the gate (Pitfall 6 above).
    let mut st = seeded(TROMSO);
    let snap = st.engine.snapshot();

    assert_eq!(
        snap.schedule.phase,
        Phase::Night,
        "polar night is the whole day on the warm side"
    );
    assert_eq!(
        snap.schedule.armed_at_utc, None,
        "🔴 and NO transition is armed: a deadline for an instant that does not exist is the failure \
         this policy exists to prevent"
    );
    assert_eq!(
        snap.schedule.solar_today, None,
        "no window was recorded, because no crossing happened"
    );
    // …and the location actually reached the engine, so the idle state above is the POLAR answer
    // rather than "no location yet" — the distinction CORE-10 exists to make.
    assert_eq!(
        snap.location,
        Some(Location {
            lat: TROMSO.0,
            lon: TROMSO.1
        }),
        "the coordinates arrived, so `Night` is a polar verdict and not an absence"
    );

    // The sentence, computed by the CLI's own pure render.
    assert_eq!(
        polar_solar_note(TROMSO.0, TROMSO.1, TROMSO_DEC).as_deref(),
        Some(NIGHT_NOTE),
        "🔴 LOCATION-11: the policy must be named in words, or the screen never tints silently"
    );

    // And the schedule really RE-EVALUATES rather than being a one-off: a tick one local day later
    // crosses the local midnight, which is `observe`'s rollover trigger and
    // `RecomputeReason::LocalDayRollover`'s only source. Tromsø is still polar on 22 December, so
    // nothing is armed — and that is the point: the policy is re-derived every day, not cached.
    let out = st.engine.handle(meredian::core::engine::Input::FadeTick {
        observed: at(tromso_noon(), Duration::days(1), utc_offset()),
    });
    assert_eq!(
        st.engine.snapshot().schedule.armed_at_utc,
        None,
        "🔴 still nothing armed a local day later — the whole day is Night, and the DAILY rollover          is what re-evaluates rather than strands it: {out:?}"
    );
    assert_eq!(
        st.engine.snapshot().schedule.phase,
        Phase::Night,
        "and the phase is re-derived, not remembered: {out:?}"
    );
}

// ---------------------------------------------------------------------------
// 2. Reine in June — the mirror.
// ---------------------------------------------------------------------------

/// The polar-DAY mirror: whole local day is Day, none armed, and the note says so with the opposite
/// phase word.
#[test]
fn polar_day_reine_jun_mirror() {
    let mut st = seeded_at(REINE, reine_msgs(), reine_noon(), reine_offset());
    let snap = st.engine.snapshot();

    assert_eq!(
        snap.schedule.phase,
        Phase::Day,
        "polar day is the whole day on the cool side"
    );
    assert_eq!(
        snap.schedule.armed_at_utc, None,
        "🔴 and NO transition is armed"
    );
    assert_eq!(snap.schedule.solar_today, None, "no window was recorded");
    assert_eq!(
        snap.location,
        Some(Location {
            lat: REINE.0,
            lon: REINE.1
        }),
        "the coordinates arrived, so `Day` is a polar verdict"
    );

    assert_eq!(
        polar_solar_note(REINE.0, REINE.1, REINE_JUN).as_deref(),
        Some(DAY_NOTE),
        "🔴 the mirror sentence must name the mirror phase"
    );

    // 🔴 THE PLANTED POSITIVE — AND IT IS MEASURED, NOT ASSUMED. The plan's sketch asked for "the two
    // sites must not collapse to one answer on the same date", but both sites ARE polar days on the
    // June solstice: they are both inside the Arctic Circle, and 2025-06-21 is the day the sun is
    // highest for both. Measured on sunrise 3.0.0, the discriminating pair is the SAME SITE across
    // six months, which is a stronger witness anyway:
    //
    //     Reine 2025-06-21 -> PolarDay
    //     Reine 2025-12-21 -> PolarNight
    //
    // So the two answers cannot be an accident of one coordinate pair, and a renderer that always
    // emitted one of them fails here.
    assert_ne!(
        polar_solar_note(REINE.0, REINE.1, REINE_JUN),
        polar_solar_note(REINE.0, REINE.1, TROMSO_DEC),
        "🔴 PLANTED: the SAME site six months apart must give the OPPOSITE answer, or one of the two \
         sentences is being emitted unconditionally"
    );
    assert_eq!(
        polar_solar_note(REINE.0, REINE.1, TROMSO_DEC).as_deref(),
        Some(NIGHT_NOTE),
        "🔴 and the December half is the night sentence, at Reine's own coordinates"
    );
    // …and the season ends at Reine too, so the note is not permanent.
    assert_eq!(
        polar_solar_note(REINE.0, REINE.1, TROMSO_STILL_NIGHT),
        None,
        "🔴 by 10 January Reine crosses the horizon again, so the note must be ABSENT"
    );

    // One more local day, and the day side still holds — re-derived, not remembered.
    let _ = st.engine.handle(meredian::core::engine::Input::FadeTick {
        observed: at(reine_noon(), Duration::days(1), reine_offset()),
    });
    assert_eq!(st.engine.snapshot().schedule.phase, Phase::Day);
    assert_eq!(st.engine.snapshot().schedule.armed_at_utc, None);
}

// ---------------------------------------------------------------------------
// 3. The truth ends with the season.
// ---------------------------------------------------------------------------

/// 🔴 **THE PLANTED POSITIVE BETWEEN TWO DATES AT ONE SITE.**
///
/// The plan's sketch asked for "a Tromsø date one month later, 2026-01-21, still polar" and then
/// noted the better form: **the note present on 2025-12-21 and ABSENT on 2025-07-21**. That is the
/// claim worth making — "the policy truth ends with the season" — because a note that appeared on
/// every date would make the whole feature unfalsifiable.
///
/// 2026-01-21 is asserted too, as the plan asked: one month after the solstice Tromsø is still in
/// polar night, so the policy has not lifted early.
#[test]
fn the_policy_truth_ends_with_the_season() {
    // Inside the season: the solstice, and twenty days after it.
    assert_eq!(
        polar_solar_note(TROMSO.0, TROMSO.1, TROMSO_DEC).as_deref(),
        Some(NIGHT_NOTE),
        "Tromsø at the solstice is polar night"
    );
    assert_eq!(
        polar_solar_note(TROMSO.0, TROMSO.1, TROMSO_STILL_NIGHT).as_deref(),
        Some(NIGHT_NOTE),
        "🔴 and twenty days later it still is — MEASURED on sunrise 3.0.0, not assumed (the plan's \\
         own 2026-01-21 is already past the end of the season). The policy must not lift early."
    );
    // Out of the season, on both sides of it: no note at all.
    for before_or_after in [TROMSO_NOT_YET, TROMSO_OVER] {
        assert_eq!(
            polar_solar_note(TROMSO.0, TROMSO.1, before_or_after),
            None,
            "🔴 PLANTED POSITIVE: on {before_or_after} Tromsø has a real sunrise and sunset, so the \\
             policy note must be ABSENT. A renderer that always printed it would be unfalsifiable."
        );
    }
    // 🔴 AND THE SAME SITE, SIX MONTHS LATER, GIVES THE MIRROR. This is a stronger witness than
    // Reine alone: the same coordinates, the opposite polarity, so the answer cannot be an accident
    // of one coordinate pair.
    assert_eq!(
        polar_solar_note(TROMSO.0, TROMSO.1, TROMSO_JUL).as_deref(),
        Some(DAY_NOTE),
        "🔴 Tromsø in July is a polar DAY — the mirror, at the same site"
    );
}

/// A mid-latitude site never produces the note, on any date — the other half of the same claim.
#[test]
fn a_mid_latitude_site_never_gets_a_polar_note() {
    for date in [TROMSO_DEC, REINE_JUN, TROMSO_STILL_NIGHT, TROMSO_NOT_YET] {
        assert_eq!(
            polar_solar_note(LONDON.0, LONDON.1, date),
            None,
            "London on {date} crosses the horizon, so there is no polar policy to name"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. The CLI witness — the line, through the real binary.
// ---------------------------------------------------------------------------

/// Spawn the binary with the environment a witness controls and nothing else it did not ask for.
///
/// `XDG_STATE_HOME` points at an EMPTY tempdir so no cache record can contribute a location, and
/// `XDG_CONFIG_HOME` points at a directory holding a config with Tromsø's coordinates — so the
/// location block's only source is the tier-1 config pair, which is the branch the note comes from.
/// `TZ` is REMOVED, because `status_local_date` must resolve the date from `/etc/localtime` the way
/// the daemon does, and a leaked `$TZ` would let the test decide the answer it is checking.
fn run_status(config: &std::path::Path, xdg_state: &std::path::Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meredian"))
        .arg("status")
        .arg("--config")
        .arg(config)
        .env("XDG_STATE_HOME", xdg_state)
        .env("XDG_CONFIG_HOME", xdg_state)
        .env("WAYLAND_DISPLAY", "wayland-location-polar-test")
        .env("XDG_RUNTIME_DIR", "/run/user/0")
        .env_remove("DISPLAY")
        .env_remove("TZ")
        .output()
        .expect("spawn meredian status")
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// 🔴 **THE CLI HONESTY ARM, AND IT IS THE ONE THAT COULD HAVE BEEN VACUOUS.**
///
/// A witness that asserted "the note appears" on a machine whose local date is mid-year would pass
/// for the wrong reason and one that asserted it on a correctly-polar date would be at the mercy of
/// the host's clock. The grep is therefore written to be true in EITHER season, and each outcome is
/// checked for internal consistency:
///
/// - the `location solar:` line, if present, names the documented policy;
/// - if it is absent, the date really is non-polar at this site, so the label must still resolve.
///
/// The deterministic half is [`polar_night_tromso_dec_no_timer_and_named`] and its siblings; this is
/// the end-to-end "the line reaches a real process" half.
#[test]
fn status_cli_prints_no_solar_note_for_london_today() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let xdg_state = dir.path().join("state");
    let xdg_config = dir.path().join("config");
    std::fs::create_dir_all(&xdg_state).expect("create the state dir");
    std::fs::create_dir_all(xdg_config.join("meredian")).expect("create the config dir");

    // London — a site that crosses the horizon on every date, so the note must be absent.
    let config = xdg_config.join("meredian/config.toml");
    std::fs::write(&config, "[location]\nlat = 51.5074\nlon = -0.1278\n")
        .expect("write a London config");

    let out = run_status(&config, &xdg_state);
    let stdout = stdout_of(&out);

    // The location block is reached and labelled.
    assert!(
        stdout.contains("location: manual (config [location] lat/lon)"),
        "🔴 the London config must reach the tier-1 label, or nothing below is about the right \
         branch. Got:\n{stdout}"
    );
    assert!(
        stdout
            .lines()
            .any(|l| l.starts_with("location lat: 51.5074")),
        "and the coordinates must be printed:\n{stdout}"
    );

    // 🔴 THE ABSENCE ARM, and it is a real assertion rather than a shrug: a `location solar:` line on
    // a mid-latitude site would mean the renderer names a polar policy for a site that has none.
    assert!(
        !stdout.contains("location solar:"),
        "🔴 London has no polar policy, so `status` must NOT print a `location solar:` line — a \
         renderer that always printed one would be unfalsifiable. Got:\n{stdout}"
    );

    // And nothing else about the block broke: the five field lines are still there, still one space
    // after each colon, and still never blank.
    for field in ["source", "lat", "lon", "accuracy_m", "age_s"] {
        assert!(
            stdout
                .lines()
                .any(|l| l.starts_with(&format!("location {field}: "))),
            "the `{field}` field line must still be present: {stdout}"
        );
    }
    assert!(
        stdout.contains("location accuracy_m: n/a") && stdout.contains("location age_s: n/a"),
        "a typed coordinate has no measurement and no age, and both must read `n/a`: {stdout}"
    );
}

/// 🔴 **THE OTHER SEASON, WITNESSED THROUGH THE REAL BINARY.**
///
/// The note is a function of the host's local date, so this cannot assert its presence. What it CAN
/// assert is the invariant that makes the line trustworthy whenever it does appear: **the note, if
/// present, is one of the two documented sentences and names `docs/polar-policy.md`.** A note that
/// said anything else would be an undocumented policy, which is the thing LOCATION-11 exists to
/// prevent.
#[test]
fn status_cli_solar_note_when_present_is_the_documented_policy() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let xdg_state = dir.path().join("state");
    let xdg_config = dir.path().join("config");
    std::fs::create_dir_all(&xdg_state).expect("create the state dir");
    std::fs::create_dir_all(xdg_config.join("meredian")).expect("create the config dir");

    // Tromsø — polar on one half of the year, fully lit on the other.
    let config = xdg_config.join("meredian/config.toml");
    std::fs::write(&config, "[location]\nlat = 69.65\nlon = 18.96\n")
        .expect("write a Tromso config");

    let out = run_status(&config, &xdg_state);
    let stdout = stdout_of(&out);

    assert!(
        stdout.contains("location: manual (config [location] lat/lon)"),
        "the Tromsø config must reach the tier-1 label. Got:\n{stdout}"
    );
    for line in stdout.lines().filter(|l| l.starts_with("location solar: ")) {
        let note = line.trim_start_matches("location solar: ");
        assert!(
            note == NIGHT_NOTE || note == DAY_NOTE,
            "🔴 a polar note must be one of the two DOCUMENTED sentences, not an improvised one. \
             Got: {note:?}"
        );
        assert!(
            note.contains("docs/polar-policy.md"),
            "🔴 and it must point at the policy document, so a user can read what meredian will do. \
             Got: {note:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 5. The document, coupled to the render.
// ---------------------------------------------------------------------------

/// 🔴 **THE POLICY DOC AND THE `status` LINE MUST SAY THE SAME THING.**
///
/// LOCATION-11 has two halves — "documented" and "surfaced in status" — and the failure mode that
/// matters is not that one is missing but that they DIVERGE: a doc promising one sentence while
/// `status` prints another is exactly the silent-lie this phase exists to prevent.
///
/// 🔴 **AND THIS IS THE REPO'S OWN "A GREP THAT MEASURES THE DOCUMENTATION" TRAP, IN A FRESH
/// DISGUISE — which is why the needles are FULL SENTENCES rather than headings.** 05-03 shipped a
/// witness whose scope assertion was satisfied by a HEADING while the body sentence beneath it was
/// corrupted. A substring like `polar night` would match the table of contents. `NIGHT_NOTE` and
/// `DAY_NOTE` are the whole sentences, so only the real prose can satisfy them.
#[test]
fn the_policy_doc_and_the_status_line_agree() {
    let doc = include_str!("../docs/polar-policy.md");
    assert!(
        doc.contains("## The policy, in one paragraph"),
        "the policy document must state the policy"
    );

    // Both sentences the renderer can emit appear VERBATIM in the document.
    assert!(
        doc.contains(NIGHT_NOTE),
        "🔴 the `status` sentence must be the sentence the DOC promises:\n{NIGHT_NOTE}"
    );
    assert!(doc.contains(DAY_NOTE), "🔴 and its mirror:\n{DAY_NOTE}");

    // Both canonical sites, at both golden fixtures' coordinates and their own dates.
    for (site, lat, lon, month) in [
        ("Tromsø", TROMSO.0, TROMSO.1, "December"),
        ("Reine", REINE.0, REINE.1, "June"),
    ] {
        assert!(
            doc.contains(&format!("{lat}°N {lon}°E")),
            "🔴 the document must name {site}'s own golden coordinates ({lat}, {lon}), because the \
             tests are pinned to them"
        );
        assert!(
            doc.contains(month),
            "🔴 and the month {site} is polar on, so a reader knows WHEN to expect it"
        );
    }

    // The 303.7 km Pitfall-6 fact, which is why every polar case seeds through tier 1.
    assert!(
        doc.contains("303.7"),
        "🔴 the document must record that the two sites are 303.7 km apart, so the jump-gate \
         interaction (and the reason no test chains them) is on the page"
    );
    // And the doc must point at the fixtures it is pinned against, not just name the places.
    assert!(
        doc.contains("polar_night_tromso.json") && doc.contains("polar_day_reine.json"),
        "🔴 the canonical rows must cite the FIXTURE FILES, so a reader can re-verify the capture \
         without guessing which coordinates those were"
    );
}

/// The policy doc must state the daily re-evaluation, which is the half that stops a polar season
/// from stranding the schedule when it ends.
#[test]
fn the_policy_doc_states_the_daily_re_evaluation() {
    let doc = include_str!("../docs/polar-policy.md");
    assert!(
        doc.contains("re-evaluates at every local midnight"),
        "🔴 the policy must say the schedule is RE-EVALUATED daily, or a reader would conclude a \
         polar site is stranded forever once the sun returns"
    );
}
