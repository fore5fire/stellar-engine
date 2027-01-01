//! Headless `stellar-server` CLI (skeleton, no transport).
//!
//! Runs the authoritative [`stellar_server::Server`] for a fixed
//! number of fixed substeps, feeds it a deterministic scripted
//! thrust probe (there are no clients yet), then prints the final
//! energy and body count and exits. No wall clock is consulted:
//! the same `--seed` and `--ticks` always print the same result.
//!
//! ```text
//! stellar-server [--ticks N] [--seed S] [--dt DT]
//! ```
//!
//! `--ticks` defaults to 100, `--seed` to 42, `--dt` to the
//! server's default substep (1.0 s).

use std::process::ExitCode;

use stellar_physics::Vec3d;
use stellar_server::{Server, ServerConfig, ShipInput};

const DEFAULT_TICKS: u64 = 100;
const DEFAULT_SEED: u64 = 42;

fn usage() -> &'static str {
    "usage: stellar-server [--ticks N] [--seed S] [--dt DT] [--help]"
}

struct Args {
    ticks: u64,
    seed: u64,
    dt: f64,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        ticks: DEFAULT_TICKS,
        seed: DEFAULT_SEED,
        dt: ServerConfig::default().dt,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(flag) = iter.next() {
        let mut value = |flag: &str| -> Result<String, String> {
            iter.next()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag.as_str() {
            "--help" | "-h" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            "--ticks" => {
                let raw = value(&flag)?;
                args.ticks = raw
                    .parse()
                    .map_err(|_| format!("invalid --ticks value: {raw}"))?;
            }
            "--seed" => {
                let raw = value(&flag)?;
                args.seed = raw
                    .parse()
                    .map_err(|_| format!("invalid --seed value: {raw}"))?;
            }
            "--dt" => {
                let raw = value(&flag)?;
                args.dt = raw
                    .parse()
                    .map_err(|_| format!("invalid --dt value: {raw}"))?;
                if !args.dt.is_finite() || args.dt <= 0.0 {
                    return Err(format!("--dt must be finite and positive, got {raw}"));
                }
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}\n{}", usage());
            return ExitCode::from(2);
        }
    };

    let config = ServerConfig {
        dt: args.dt,
        ..Default::default()
    };
    let mut server = Server::with_config(args.seed, config);
    let Some(ship_id) = server.ship_id() else {
        eprintln!("error: pocket world has no ship");
        return ExitCode::from(1);
    };

    // Deterministic scripted thrust probe (not a client): +Z thrust
    // on every fourth tick, otherwise idle. Replaying the server's
    // input log from `--seed` reproduces this run bitwise.
    server.run(args.ticks, |tick| {
        if tick % 4 == 0 {
            vec![ShipInput {
                body_id: ship_id,
                thrust: Vec3d::new(0.0, 0.0, 100.0),
            }]
        } else {
            Vec::new()
        }
    });

    println!("seed={}", args.seed);
    println!("ticks={}", args.ticks);
    println!("dt={}", args.dt);
    println!("step_count={}", server.world().step_count);
    println!("sim_time_s={}", server.world().sim_time_s);
    println!("body_count={}", server.body_count());
    println!("total_energy_j={:.6e}", server.total_energy());
    ExitCode::SUCCESS
}
