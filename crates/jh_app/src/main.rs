//! # jinjo-hyakki — headless fixed-step sim runner
//!
//! Boots the deterministic simulation ([`jh_sim::Sim`]), wires the
//! `RenderSnapshot` channel that the GPUI renderer will later consume (spec
//! §2.6), drives a fixed number of 60 Hz frames, and prints an end-of-run
//! report. This binary is the acceptance harness for the headless pipeline —
//! sim → channel → consumer — with no window and no GPU, so a run is fully
//! seed-reproducible.
//!
//! ```text
//! cargo run -p jh_app --release -- --seed 20261222 --frames 1800
//! ```
//!
//! The renderer is *not* linked here: it binds the same
//! `crossbeam_channel::Receiver<RenderSnapshot>` that [`run_headless`] feeds,
//! so swapping this stub for a GPUI frontend is a consumer-side change only.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;

use crossbeam_channel::bounded;
use jh_core::loader::load_content;
use jh_core::model::GameContent;
use jh_core::rng::RunSeed;
use jh_sim::{PlayerInput, RenderSnapshot, Sim};

/// CLI knobs for the headless runner.
#[derive(Parser)]
#[command(
    name = "jinjo-hyakki",
    about = "燼城百鬼 — headless fixed-step sim runner"
)]
struct Args {
    /// Deterministic run seed (same seed ⇒ same run, frame for frame).
    #[arg(long, default_value_t = 20261222)]
    seed: u64,

    /// Number of fixed-step (60 Hz) frames to simulate.
    #[arg(long, default_value_t = 1_800)]
    frames: u32,

    /// Directory holding the shipped `*.ron` content. Defaults to the
    /// repository's `assets/data`, resolved at compile time.
    #[arg(long)]
    data_dir: Option<PathBuf>,
}

/// Outcome of one headless run, copied out of the sim so it outlives the borrow.
#[derive(Debug)]
struct RunReport {
    frames_run: u32,
    consumed: u64,
    last: Option<RenderSnapshot>,
    elapsed: Duration,
    run_over: bool,
    player_dead: bool,
    victory: bool,
    living_enemies: usize,
}

/// Compile-time default so the binary runs from any cwd during development; a
/// packaged build passes `--data-dir` instead.
fn default_data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data")
}

/// Drive `frames` ticks, draining every published snapshot. Deterministic: the
/// only input is a fixed light-attack pulse, so `seed` fully determines the run.
fn run_headless(content: GameContent, seed: RunSeed, frames: u32) -> RunReport {
    let mut sim = Sim::new(content, seed);

    // Renderer plug-in point: the GPUI frontend binds this same channel later.
    let (tx, rx) = bounded::<RenderSnapshot>(64);
    sim.set_snapshot_sender(tx);

    let start = Instant::now();
    let mut consumed = 0u64;
    let mut last = None;
    let mut frames_run = 0u32;

    for frame in 0..frames {
        // Deterministic placeholder autopilot: pulse a light attack every 24
        // frames so the run exercises combat, drops and the economy rather than
        // standing idle.
        let input = if frame % 24 == 0 {
            PlayerInput {
                light: true,
                ..PlayerInput::none()
            }
        } else {
            PlayerInput::none()
        };
        sim.tick(&input);
        frames_run += 1;

        // Consumer side: drain everything the sim published this frame.
        while let Ok(snap) = rx.try_recv() {
            consumed += 1;
            last = Some(snap);
        }

        if sim.run_over {
            break;
        }
    }

    RunReport {
        frames_run,
        consumed,
        last,
        elapsed: start.elapsed(),
        run_over: sim.run_over,
        player_dead: sim.player_dead,
        victory: sim.victory,
        living_enemies: sim.living_enemies(),
    }
}

fn print_report(r: &RunReport) {
    let hz = r.frames_run as f64 / r.elapsed.as_secs_f64().max(1e-9);
    println!("== 燼城百鬼 — headless run report ==");
    println!("frames simulated  : {}", r.frames_run);
    println!("snapshots consumed: {}", r.consumed);
    println!(
        "wall time           : {:.3} s  ({hz:.0} sim-frames/s)",
        r.elapsed.as_secs_f64()
    );
    println!(
        "run state           : over={} player_dead={} victory={}",
        r.run_over, r.player_dead, r.victory
    );
    println!("living enemies    : {}", r.living_enemies);
    if let Some(snap) = &r.last {
        let hud = &snap.hud;
        println!(
            "final hud           : hp {}/{}  special {:.0}%  combo {}x  act {} wave {}",
            hud.hp,
            hud.max_hp,
            hud.special_gauge * 100.0,
            hud.combo_hits,
            hud.act + 1,
            hud.wave + 1
        );
        println!(
            "banked              : koban {}  soulfire {}",
            hud.koban, hud.soulfire
        );
        println!(
            "last snapshot       : frame {}  combatants {}  drops {}  projectiles {}  slowmo {}",
            snap.frame,
            snap.combatants.len(),
            snap.drops.len(),
            snap.projectiles.len(),
            snap.slowmo
        );
    }
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let args = Args::parse();
    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);
    let content = load_content(&data_dir)
        .with_context(|| format!("loading content from {}", data_dir.display()))?;

    tracing::info!(
        seed = args.seed,
        frames = args.frames,
        ?data_dir,
        "sim booted"
    );
    let report = run_headless(content, RunSeed(args.seed), args.frames);
    print_report(&report);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Proves the app wiring end-to-end: the sim publishes one `RenderSnapshot`
    /// per frame and the consumer side drains them off the channel.
    #[test]
    fn headless_pipeline_emits_snapshots() {
        let content = load_content(&default_data_dir()).expect("shipped content loads");
        let report = run_headless(content, RunSeed(123), 30);

        assert!(report.frames_run >= 1, "at least one frame simulated");
        assert_eq!(
            report.consumed, report.frames_run as u64,
            "exactly one snapshot per frame flows through the channel"
        );
        let snap = report.last.expect("the runner consumed a RenderSnapshot");
        assert!(snap.frame >= 1, "snapshot carries a monotonic frame number");
        assert!(
            !snap.combatants.is_empty(),
            "the player is always present in a snapshot"
        );
    }
}
