//! Meredian — pure colour / fade / schedule core, plus the config reader that
//! lives OUTSIDE the core boundary.
//!
//! Layering (enforced by `meredian-ci core-boundary`, CORE-15):
//!   core::    pure. Turns a validated `CoreConfig` + a `TimeSample` into a `Mat3`.
//!             No files, sockets, timers, or process reads. Ever.
//!   config::  the only module that reads the filesystem, and only at startup.

pub mod config;
pub mod core;