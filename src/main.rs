// Meredian — night-light daemon for any WM/DE exposing a display color-matrix
// (CTM) control surface. A small backend layer adapts Meredian's neutral core
// to each compositor's interface.
//
// Planned module layout (rough sketch):
//   config.rs    — daemon config: tint strength, fade durations, schedule (geoclue vs manual)
//   schedule.rs  — sunrise/sunset computation (geoclue location or manual times)
//   backends/    — per-compositor adapters (color-matrix control surfaces)
//   fade.rs      — interpolate matrix coefficients over the fade duration
//   daemon.rs    — event loop: schedule ticks, state machine (off -> fading in -> on -> fading out)

fn main() {
    // TODO: parse CLI/config, detect/select a compositor backend, enter the scheduling loop.
    println!("meredian: not implemented yet");
}
