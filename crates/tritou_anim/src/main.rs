mod mcp;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tritou_anim_core::{Document, Inspection, RenderOptions, parse_script};

#[derive(Parser)]
#[command(
    name = "tritou-anim",
    version,
    about = "Animate GLB models for AI agents: pivots, hierarchy and keyframed clips."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Inspect {
        input: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Apply {
        input: PathBuf,
        #[arg(long, short)]
        script: PathBuf,
        #[arg(long, short)]
        output: PathBuf,
    },
    Script {
        input: PathBuf,
    },
    Render {
        input: PathBuf,
        #[arg(long, short)]
        output: PathBuf,
        #[arg(long)]
        clip: Option<String>,
        #[arg(long, default_value_t = 6)]
        frames: usize,
        #[arg(long, value_delimiter = ',')]
        times: Vec<f64>,
        /// Camera angle around +Y in degrees. For a model facing +Z: -90 front, 90 back,
        /// 0 from +X (a character's left side), 180 from -X; -60 is a three-quarter front view
        #[arg(long, default_value_t = -60.0, allow_negative_numbers = true)]
        azimuth: f64,
        /// Camera height angle in degrees: 0 level, 90 top view
        #[arg(long, default_value_t = 25.0, allow_negative_numbers = true)]
        elevation: f64,
        #[arg(long, default_value_t = 1.0)]
        zoom: f64,
        #[arg(long, default_value_t = 3)]
        columns: u32,
    },
    Check {
        input: PathBuf,
        #[arg(long)]
        clip: String,
        #[arg(long, default_value_t = 48)]
        samples: usize,
        #[arg(long)]
        json: bool,
    },
    Mcp,
}

fn load(path: &PathBuf) -> Result<Document, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Document::from_glb(&bytes).map_err(|e| e.to_string())
}

/// Writes `bytes` to `path`, creating missing parent directories, and returns the absolute path
/// that was written.
pub(crate) fn write_output(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let absolute =
        std::path::absolute(path).map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
    if let Some(dir) = absolute.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create directory {}: {e}", dir.display()))?;
    }
    std::fs::write(&absolute, bytes)
        .map_err(|e| format!("cannot write {}: {e}", absolute.display()))?;
    Ok(std::fs::canonicalize(&absolute).unwrap_or(absolute))
}

fn fmt3(v: [f64; 3]) -> String {
    format!("({:.3}, {:.3}, {:.3})", v[0], v[1], v[2])
}

fn print_inspection(report: &Inspection) {
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    println!("{}", report.conventions);
    println!();
    println!(
        "{:<28} {:<20} {:>8} {:<30} {:<30}",
        "part", "parent", "tris", "pivot", "size"
    );
    for p in &report.parts {
        println!(
            "{:<28} {:<20} {:>8} {:<30} {:<30}",
            p.name,
            p.parent.as_deref().unwrap_or("-"),
            p.triangles,
            fmt3(p.pivot),
            p.bounds
                .as_ref()
                .map(|b| fmt3(b.size))
                .unwrap_or_else(|| "-".into())
        );
    }
    if let Some(b) = &report.model_bounds {
        println!();
        println!("model bounds: min {} max {}", fmt3(b.min), fmt3(b.max));
    }
    println!();
    if report.clips.is_empty() {
        println!("no clips");
    }
    for c in &report.clips {
        println!(
            "clip \"{}\": {:.3}s{}",
            c.name,
            c.duration,
            if c.looping { ", loop" } else { "" }
        );
        for t in &c.tracks {
            println!(
                "  {} {} ({}, {} keys)",
                t.part, t.channel, t.interpolation, t.keys
            );
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Inspect { input, json } => {
            let report = load(&input)?.inspect();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            } else {
                print_inspection(&report);
            }
        }
        Command::Apply {
            input,
            script,
            output,
        } => {
            let mut doc = load(&input)?;
            for warning in doc.load_warnings() {
                eprintln!("warning: {warning}");
            }
            let text = std::fs::read_to_string(&script)
                .map_err(|e| format!("cannot read {}: {e}", script.display()))?;
            let ops = parse_script(&text).map_err(|e| e.to_string())?;
            let count = ops.len();
            for warning in doc.apply_all(ops).map_err(|e| e.to_string())? {
                eprintln!("warning: {warning}");
            }
            let bytes = doc.to_glb();
            let written = write_output(&output, &bytes)?;
            eprintln!(
                "applied {count} operations, wrote {} ({} bytes)",
                written.display(),
                bytes.len()
            );
        }
        Command::Script { input } => {
            let doc = load(&input)?;
            for warning in doc.load_warnings() {
                eprintln!("warning: {warning}");
            }
            let script = serde_json::json!({ "ops": doc.ops() });
            println!(
                "{}",
                serde_json::to_string_pretty(&script).map_err(|e| e.to_string())?
            );
        }
        Command::Render {
            input,
            output,
            clip,
            frames,
            times,
            azimuth,
            elevation,
            zoom,
            columns,
        } => {
            let doc = load(&input)?;
            let times = if times.is_empty() {
                doc.sample_times(clip.as_deref(), frames)
                    .map_err(|e| e.to_string())?
            } else {
                times
            };
            let opts = RenderOptions {
                azimuth,
                elevation,
                zoom,
                columns,
                ..RenderOptions::default()
            };
            let image = doc
                .render(clip.as_deref(), &times, &opts)
                .map_err(|e| e.to_string())?;
            let written = write_output(&output, &image.to_png())?;
            eprintln!(
                "wrote {} ({}x{}, times {:?})",
                written.display(),
                image.width,
                image.height,
                times
            );
        }
        Command::Check {
            input,
            clip,
            samples,
            json,
        } => {
            let report = load(&input)?
                .check_clip(&clip, samples)
                .map_err(|e| e.to_string())?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "clip \"{}\": {:.2}s, {} samples, tolerance {:.4} m",
                    report.clip, report.duration, report.samples, report.tolerance
                );
                if report.collisions.is_empty() && report.below_ground.is_empty() {
                    println!("no new intersection, nothing below the ground");
                }
                for c in &report.collisions {
                    println!(
                        "intersection {} / {}: {:.4} m at {:.2}s (from {:.2}s)",
                        c.parts[0], c.parts[1], c.depth, c.worst_time, c.first_time
                    );
                }
                for b in &report.below_ground {
                    println!(
                        "below ground {}: {:.4} m at {:.2}s (from {:.2}s)",
                        b.part, b.depth, b.worst_time, b.first_time
                    );
                }
            }
        }
        Command::Mcp => mcp::serve().map_err(|e| e.to_string())?,
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
