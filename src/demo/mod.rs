//! Native CS2 `.dem` parser, ported from the CS2d project (github.com/zenojunior/cs2d).
//!
//! Reads a CS2 demo in one streaming pass and emits the Replay JSON used by the
//! built-in 2D Demo Viewer (players, rounds, frames, kills, grenades, bomb).

mod assemble;
mod collector;
mod props;
mod schema;
mod weapons;

use assemble::build_replay;
use collector::Collector;
use source2_demo::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

const DEMO_TICK_RATE: f64 = 64.0;
const GENERATED_BY: &str = "calovo-demo-viewer";

/// Parses the bytes of a `.dem` (CS2 / Source 2) and returns the Replay JSON.
/// `frame_rate` is the number of gameplay samples per second (8 is a good default).
/// `on_progress(stage, current_tick, total_ticks)`: stage 0 = parsing, 1 = building, 2 = JSON.
pub fn parse_replay<F: FnMut(u32, u32, u32) + 'static>(
    bytes: &[u8],
    frame_rate: u32,
    on_progress: F,
) -> Result<String, String> {
    let frame_rate = frame_rate.max(1);
    let tick_step = ((DEMO_TICK_RATE / frame_rate as f64).round() as u32).max(1);

    let mut parser = Parser::from_slice(bytes).map_err(|e| format!("{e}"))?;
    let total_ticks = parser.replay_info().playback_ticks() as u32;
    let collector: Rc<RefCell<Collector>> = parser.register_observer::<Collector>();
    {
        let mut c = collector.borrow_mut();
        c.tick_step = tick_step;
        c.total_ticks = total_ticks;
        c.progress = Some(Box::new(on_progress));
    }
    parser.run_to_end().map_err(|e| format!("{e}"))?;

    let mut progress = collector.borrow_mut().progress.take();
    let mut report = |stage: u32| {
        if let Some(cb) = progress.as_mut() {
            cb(stage, 0, 0);
        }
    };
    report(1);
    let c = collector.borrow();
    let replay = build_replay(&c);
    report(2);
    serde_json::to_string(&replay).map_err(|e| format!("{e}"))
}
