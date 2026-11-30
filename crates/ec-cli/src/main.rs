//! Headless EnhanceCraft runner. Uses exactly the same engine as the desktop app.
use anyhow::{bail, Context, Result};
use ec_core::engine::{self, Ctl, Event, Job};
use ec_core::pipeline::{self, Pipeline};
use ec_core::{analysis, hardware, media, models, recommend};
use std::path::Path;
use std::sync::atomic::AtomicBool;

const USAGE: &str = "usage:
  ec probe <video>
  ec analyze <video>
  ec hardware
  ec models
  ec presets
  ec plan <video> <preset>                print the pipeline a preset would build
  ec run <video> <preset|pipeline.json> <output> [start end]";

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| a.get(i).map(|s| s.as_str()).context(USAGE);
    let none = AtomicBool::new(false);
    let show = |v: serde_json::Value| println!("{v:#}");
    match arg(0)? {
        "probe" => show(serde_json::to_value(media::probe(arg(1)?)?)?),
        "analyze" => show(serde_json::to_value(analysis::analyze(&media::probe(arg(1)?)?, &none, |_| {})?)?),
        "hardware" => show(serde_json::to_value((hardware::detect(), hardware::usage()))?),
        "presets" => recommend::PRESETS.iter().for_each(|p| println!("{:12} {}", p.id, p.label)),
        "models" => models::MODELS.iter().for_each(|m| println!("{:20} {}", m.id, if m.installed() { "installed" } else { "not installed" })),
        "plan" => {
            let m = media::probe(arg(1)?)?;
            let p = recommend::build(arg(2)?, &m, &analysis::analyze(&m, &none, |_| {})?);
            show(serde_json::to_value((&p, pipeline::validate(&m, &p)))?);
        }
        "run" => {
            let m = media::probe(arg(1)?)?;
            let what = arg(2)?;
            let mut p: Pipeline = if what.ends_with(".json") {
                serde_json::from_slice(&std::fs::read(what)?)?
            } else {
                recommend::build(what, &m, &analysis::analyze(&m, &none, |_| {})?)
            };
            let dest = Path::new(arg(3)?);
            if let (Some(s), Some(e)) = (a.get(4), a.get(5)) {
                p.output.start = Some(s.parse()?);
                p.output.end = Some(e.parse()?);
            }
            if let Some(e) = dest.extension() {
                p.output.container = e.to_string_lossy().to_lowercase();
            }
            let work = dest.with_extension("ecwork");
            let last = std::sync::Mutex::new((String::new(), std::time::Instant::now()));
            let out = engine::run(
                &Job { media: &m, pipeline: &p, dest, work: &work, gpu: None, tile: 0, chunk: 48 },
                &Ctl::default(),
                &|e| match e {
                    Event::Log(l) => println!("  {l}"),
                    Event::Progress { phase, model, done, total } => {
                        let mut l = last.lock().unwrap();
                        if l.0 != phase || l.1.elapsed().as_secs() >= 10 {
                            println!("{phase} {model} {done:.0}/{total:.0}");
                            *l = (phase, std::time::Instant::now());
                        }
                    }
                },
            )?;
            show(serde_json::to_value(out)?);
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
