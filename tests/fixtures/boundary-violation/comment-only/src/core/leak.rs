// FIXTURE: a negative control FOR the negative cases. Never compiled.
//
// RESEARCH §E.4: "strip `//` and `/*` comments first - otherwise a comment explaining
// *'core must never touch wayland'* fails the build. Comments are the whole point of this
// project's boundary documentation."
//
// EVERY banned word on this page appears ONLY inside a comment. The gate MUST PASS this
// tree. If it does not, comment-stripping is broken and every real core file that
// documents its own boundary - which is all of them - fails the build.
//
// The words planted here: `wayland`, `zbus`, `tokio`, `calloop`, `std::time::Instant`,
// `std::time::SystemTime`, `Instant::now`, `SystemTime::now`, `Utc::now`, `Local::now`,
// `Local::today`, `chrono::Local`, `hyprland_ctm`, `ctm_control`, `std::fs`, `std::net`,
// `Command::new` - and `libc`, which is deliberately NOT banned.

/* A MULTI-LINE block comment, because §E.4 requires `/*` to be stripped too and a
   naive line-at-a-time cutter scans the interior of this as code. It mentions
   zbus and calloop and std::net on purpose: if block-comment interiors leak
   through, this tree fails and the bug is caught here rather than on a real
   core file six months from now. */

use chrono::{DateTime, FixedOffset, Utc};
use sunrise::{Coordinates, SolarDay, SolarEvent};

/// What the outer layer samples and hands in. Core never calls `Utc::now()` and never
/// touches `std::time::Instant` itself - the monotonic reading arrives as data, which is
/// why an irregular clock cannot make the ramp drift.
pub fn sample(utc_now: DateTime<Utc>, offset: FixedOffset, monotonic_elapsed: Option<u128>) -> (DateTime<Utc>, FixedOffset, Option<u128>) {
    // A test may legitimately need to sleep or read a fixture: that is what
    // `std::thread::sleep`, `std::fs` and `Command::new` are for, inside a
    // `#[cfg(test)]` body. None of them are reachable from this function.
    let _ = (utc_now, offset, monotonic_elapsed);
    (utc_now, offset, None)
}

/// Solar times are a pure function of coordinates and a date. No `Local::today()`, no
/// `chrono::Local`, no timezone cache read.
pub fn sunrise_utc(date: chrono::NaiveDate, lat: f64, lon: f64) -> Option<DateTime<Utc>> {
    let day = SolarDay::new(Coordinates::new(lat, lon), date);
    day.event_time(SolarEvent::Sunrise)
}
