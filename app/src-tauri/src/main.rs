//! EnhanceCraft desktop shell: a thin command layer over `ec-core`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod queue;
mod store;

use ec_core::analysis::{self, Analysis};
use ec_core::engine::{self, Ctl, Event, Job};
use ec_core::media::{self, MediaInfo};
use ec_core::pipeline::{self, Output, Pipeline};
use ec_core::{hardware, models, recommend, stages, tools};
use queue::Queue;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

type R<T> = Result<T, String>;
fn e2s(e: impl Into<anyhow::Error>) -> String {
    format!("{:#}", e.into())
}
/// Run blocking work off the UI thread.
async fn bg<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(e2s)?.map_err(e2s)
}

#[derive(Default)]
struct AppState {
    preview: Mutex<Option<Ctl>>,
    analysis: Mutex<Arc<AtomicBool>>,
    install: Mutex<Option<Arc<AtomicBool>>>,
}

fn library() -> Value {
    json!({
        "models": models::MODELS.iter().map(|m| {
            let mut v = serde_json::to_value(m).unwrap();
            v["installed"] = json!(m.installed());
            v
        }).collect::<Vec<_>>(),
        "packages": models::PACKAGES.iter().map(|p| {
            let mut v = serde_json::to_value(p).unwrap();
            v["installed"] = json!(tools::find_exe(p.id, p.exe).is_ok());
            v
        }).collect::<Vec<_>>(),
        "dir": tools::engines_dir(),
    })
}

#[tauri::command]
async fn bootstrap(q: State<'_, Queue>) -> R<Value> {
    let items = q.list();
    bg(move || {
        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "stages": stages::all(),
            "presets": recommend::PRESETS,
            "library": library(),
            "settings": store::settings(),
            "queue": items,
            "userPresets": store::load::<Vec<Value>>("presets.json"),
        }))
    })
    .await
}
#[tauri::command]
async fn get_hardware() -> R<hardware::Hardware> {
    bg(|| Ok(hardware::detect())).await
}
#[tauri::command]
async fn get_usage() -> R<Value> {
    bg(|| {
        let mut v = serde_json::to_value(hardware::usage())?;
        let dir = store::cache_dir();
        v["disk_free"] = json!(hardware::free_space(&dir));
        Ok(v)
    })
    .await
}

fn allow(app: &AppHandle, p: &Path) -> anyhow::Result<()> {
    app.asset_protocol_scope().allow_file(p)?;
    Ok(())
}

#[tauri::command]
async fn import_media(path: String) -> R<MediaInfo> {
    bg(move || media::probe(&path)).await
}
#[tauri::command]
async fn analyze(app: AppHandle, st: State<'_, AppState>, media: MediaInfo) -> R<Analysis> {
    // A new analysis replaces any that is still running.
    let flag = Arc::new(AtomicBool::new(false));
    std::mem::replace(&mut *st.analysis.lock().unwrap(), flag.clone()).store(true, Relaxed);
    bg(move || {
        analysis::analyze(&media, &flag, |p| {
            let _ = app.emit("analysis", json!({"path": media.path, "progress": p}));
        })
    })
    .await
}
#[tauri::command]
async fn build_preset(preset: String, quality: String, media: MediaInfo, analysis: Analysis) -> R<Pipeline> {
    bg(move || {
        let mut p = recommend::build(&preset, &media, &analysis);
        recommend::apply_quality(&mut p, &quality);
        let s = store::settings();
        p.output.hardware = s.hardware_encoding;
        let c = if s.container.is_empty() { p.output.container.clone() } else { s.container };
        if pipeline::container_ok(&c, &s.codec).is_ok() {
            (p.output.container, p.output.codec) = (c, s.codec);
        }
        Ok(p)
    })
    .await
}
/// Automatic values for a stage the user adds by hand.
#[tauri::command]
fn stage_auto(id: String, media: MediaInfo, analysis: Analysis) -> stages::ParamMap {
    recommend::auto_params(&id, &media, &analysis, 1.0)
}
/// Final values per stage, plus problems and the output size and rate.
#[tauri::command]
async fn check(media: MediaInfo, pipeline: Pipeline) -> R<Value> {
    bg(move || {
        Ok(json!({
            "issues": pipeline::validate(&media, &pipeline),
            "size": pipeline::output_size(&media, &pipeline.output).ok(),
            "fps": pipeline::rates(&media, &pipeline).ok().and_then(|r| r.last().map(|r| r.fps())),
            "values": pipeline.stages.iter().map(|s| s.values()).collect::<Vec<_>>(),
        }))
    })
    .await
}

fn key(v: &impl Serialize) -> anyhow::Result<String> {
    let mut h = DefaultHasher::new();
    serde_json::to_string(v)?.hash(&mut h);
    Ok(format!("{:016x}", h.finish()))
}
fn stamp(p: &str) -> anyhow::Result<(u64, u128)> {
    let m = std::fs::metadata(p)?;
    Ok((m.len(), m.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_millis()))
}
fn run_ffmpeg(args: &[&str], out: &Path) -> anyhow::Result<()> {
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Written under a temporary name, so a partial file is never mistaken for a cached one.
    let part = out.with_file_name(format!("part-{}", out.file_name().unwrap_or_default().to_string_lossy()));
    let o = tools::command(&tools::ffmpeg()?).args(["-nostdin", "-v", "error", "-y"]).args(args).arg(&part).output()?;
    if !o.status.success() || !part.is_file() {
        let _ = std::fs::remove_file(&part);
        anyhow::bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
    }
    std::fs::rename(&part, out)?;
    Ok(())
}

/// One exact frame as a PNG, at display shape.
#[tauri::command]
async fn frame(path: String, time: f64) -> R<tauri::ipc::Response> {
    bg(move || {
        let o = tools::command(&tools::ffmpeg()?)
            .args(["-nostdin", "-v", "error", "-ss", &format!("{:.6}", time.max(0.0)), "-i", &path, "-frames:v", "1"])
            .args(["-vf", "scale=w='trunc(iw*sar/2)*2':h=ih,setsar=1", "-c:v", "png", "-compression_level", "1", "-f", "image2pipe", "-"])
            .output()?;
        if o.stdout.is_empty() {
            anyhow::bail!("there is no frame at {time:.2} s: {}", String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(tauri::ipc::Response::new(o.stdout))
    })
    .await
}
/// Save a full-quality PNG of one frame where the user chose.
#[tauri::command]
async fn snapshot(path: String, time: f64, dest: String) -> R<()> {
    bg(move || {
        let dest = PathBuf::from(dest);
        anyhow::ensure!(dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")), "snapshots must be saved as .png");
        run_ffmpeg(&["-ss", &format!("{:.6}", time.max(0.0)), "-i", &path, "-frames:v", "1", "-update", "1", "-vf", "scale=w='trunc(iw*sar/2)*2':h=ih,setsar=1", "-f", "image2", "-c:v", "png"], &dest)
    })
    .await
}
/// A playable H.264 copy for formats the viewer can't play itself. Never used for exports.
#[tauri::command]
async fn proxy(app: AppHandle, media: MediaInfo) -> R<String> {
    bg(move || {
        let out = store::cache_dir().join("proxies").join(format!("{}.mp4", key(&("v3", &media.path, stamp(&media.path)?))?));
        if !out.is_file() {
            run_ffmpeg(&["-i", &media.path, "-map", "0:v:0", "-map", "0:a:0?", "-vf",
                // Standard tags keep players consistent. Accurate rounding matters: the fast
                // default loses over one step of brightness, which is a lot in dark footage.
                &format!("fps={},scale=w='trunc(min(1280,iw*sar)/2)*2':h='trunc(min(1280,iw*sar)*ih/(iw*sar)/2)*2':in_color_matrix={}:out_color_matrix=bt709:out_range=tv:flags=bicubic+accurate_rnd+full_chroma_int,setsar=1,format=yuv420p,setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709", media.rate.arg(), media.input_matrix()),
                "-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-g", "15", "-c:a", "aac", "-movflags", "+faststart", "-f", "mp4"], &out)?;
        }
        allow(&app, &out)?;
        Ok(out.to_string_lossy().into())
    })
    .await
}

/// Render a short range with the real engine, plus a matching clip of the original.
#[tauri::command]
async fn preview(app: AppHandle, q: State<'_, Queue>, st: State<'_, AppState>, media: MediaInfo, pipeline: Pipeline, start: f64, end: f64, half: bool) -> R<Value> {
    q.begin_preview()?;
    let ctl = Ctl::default();
    *st.preview.lock().unwrap() = Some(ctl.clone());
    let res = bg(move || make_preview(&app, &media, &pipeline, (start, end), half, &ctl)).await;
    *st.preview.lock().unwrap() = None;
    q.end_preview();
    res
}
fn make_preview(app: &AppHandle, media: &MediaInfo, pipeline: &Pipeline, (start, end): (f64, f64), half: bool, ctl: &Ctl) -> anyhow::Result<Value> {
    let start = start.clamp(0.0, media.duration);
    let end = end.min(media.duration).min(start + 10.0);
    anyhow::ensure!(end > start, "choose a range inside the video");
    let mut p = pipeline.clone();
    let (fw, fh) = pipeline::output_size(media, &p.output)?;
    let (w, h) = if half { ((fw / 4).max(80) * 2, (fh / 4).max(80) * 2) } else { (fw, fh) };
    let full = (w, h) == (fw, fh);
    p.output = Output {
        size: "custom".into(),
        // Fits and crops stay accurate at full size; a half-size preview only changes scale.
        fit: if full && p.output.size == "custom" { p.output.fit.clone() } else { "stretch".into() },
        custom_width: w,
        custom_height: h,
        container: "mp4".into(),
        codec: "h264".into(),
        hardware: false,
        quality: 12,
        bitrate_mbps: 0.0,
        ten_bit: false,
        audio: "none".into(),
        tonemap: p.output.tonemap,
        start: Some(start),
        end: Some(end),
        ..p.output
    };
    let id = key(&(&media.path, stamp(&media.path)?, &p))?;
    let dir = store::cache_dir().join("previews");
    let (orig, enh) = (dir.join(format!("{id}-original2.mp4")), dir.join(format!("{id}-enhanced.mp4")));
    let cached = enh.is_file();
    if !cached {
        let s = store::settings();
        let work = dir.join(format!("{id}.work"));
        let job = Job { media, pipeline: &p, dest: &enh, work: &work, gpu: s.gpu, tile: s.tile, chunk: s.chunk };
        let r = engine::run(&job, ctl, &|e| {
            let _ = app.emit("preview", match e {
                Event::Progress { phase, model, done, total } => json!({"phase": phase, "model": model, "done": done, "total": total}),
                Event::Log(l) => json!({"log": l}),
            });
        });
        if r.is_err() {
            let _ = std::fs::remove_dir_all(&work);
        }
        r?;
    }
    let rate = pipeline::rates(media, &p)?.last().map(|r| r.arg()).unwrap_or_default();
    if !orig.is_file() {
        let matrix = media.input_matrix();
        run_ffmpeg(&["-ss", &format!("{start:.6}"), "-t", &format!("{:.6}", end - start), "-i", &media.path, "-an", "-vf",
            &format!("fps={},fps={rate},scale={w}:{h}:in_color_matrix={matrix}:out_color_matrix=bt709:out_range=tv:flags=lanczos+accurate_rnd+full_chroma_int,setsar=1,format=yuv420p,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv", media.rate.arg()),
            "-c:v", "libx264", "-preset", "medium", "-crf", "12", "-movflags", "+faststart", "-f", "mp4"], &orig)?;
    }
    allow(app, &orig)?;
    allow(app, &enh)?;
    Ok(json!({"original": orig, "enhanced": enh, "start": start, "end": end, "width": w, "height": h, "full": full, "cached": cached}))
}
#[tauri::command]
fn cancel_preview(st: State<'_, AppState>) {
    if let Some(c) = st.preview.lock().unwrap().as_ref() {
        c.cancel.store(true, Relaxed);
    }
}

#[derive(serde::Deserialize)]
struct NewJob {
    media: MediaInfo,
    pipeline: Pipeline,
    preset: String,
    /// Overrides the default folder and naming pattern.
    dest: Option<String>,
}
#[tauri::command]
fn enqueue(app: AppHandle, q: State<'_, Queue>, jobs: Vec<NewJob>) -> R<usize> {
    let s = store::settings();
    let mut out = vec![];
    for j in jobs {
        if let Some(i) = pipeline::validate(&j.media, &j.pipeline).into_iter().find(|i| i.level == pipeline::Level::Error) {
            return Err(format!("{}: {}", j.media.name, i.message));
        }
        let src = Path::new(&j.media.path);
        let dest = match j.dest {
            Some(d) => PathBuf::from(d).with_extension(&j.pipeline.output.container),
            None => {
                let dir = if s.output_dir.trim().is_empty() { src.parent().unwrap_or(Path::new(".")).to_path_buf() } else { PathBuf::from(&s.output_dir) };
                let stem = src.file_stem().unwrap_or_default().to_string_lossy();
                let name: String = s.naming.replace("{name}", &stem).replace("{preset}", &j.preset);
                // Remove characters Windows forbids, including path separators.
                let name: String = name.chars().filter(|c| !c.is_control() && !"<>:\"/\\|?*".contains(*c)).collect();
                let name = name.trim().trim_end_matches('.');
                dir.join(format!("{}.{}", if name.is_empty() { "enhanced" } else { name }, j.pipeline.output.container))
            }
        };
        out.push((j.media, j.pipeline, dest));
    }
    let n = out.len();
    q.add(&app, out);
    Ok(n)
}
#[tauri::command]
fn queue_action(app: AppHandle, q: State<'_, Queue>, id: u64, action: String) -> R<()> {
    q.action(&app, id, &action)
}

#[tauri::command]
async fn install_package(app: AppHandle, st: State<'_, AppState>, id: String) -> R<Value> {
    let flag = Arc::new(AtomicBool::new(false));
    {
        let mut g = st.install.lock().unwrap();
        if g.is_some() {
            return Err("Another download is already in progress.".into());
        }
        *g = Some(flag.clone());
    }
    let r = bg(move || {
        models::install(&id, &flag, |p| {
            let _ = app.emit("install", json!({"id": id, "progress": p}));
        })?;
        Ok(library())
    })
    .await;
    *st.install.lock().unwrap() = None;
    r
}
#[tauri::command]
fn cancel_install(st: State<'_, AppState>) {
    if let Some(f) = st.install.lock().unwrap().as_ref() {
        f.store(true, Relaxed);
    }
}
#[tauri::command]
async fn remove_package(id: String) -> R<Value> {
    bg(move || {
        models::remove(&id)?;
        Ok(library())
    })
    .await
}
/// Time a real model on a generated clip. Returns frames per second at 320x240.
#[tauri::command]
async fn test_model(q: State<'_, Queue>, id: String) -> R<f64> {
    q.begin_preview()?;
    let r = bg(move || {
        let m = models::model(&id)?;
        let dir = store::cache_dir().join("benchmark");
        let _ = std::fs::remove_dir_all(&dir);
        let (input, output) = (dir.join("in"), dir.join("out"));
        std::fs::create_dir_all(&input)?;
        std::fs::create_dir_all(&output)?;
        let o = tools::command(&tools::ffmpeg()?)
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=24:d=1"]).arg(input.join("%08d.png")).output()?;
        anyhow::ensure!(o.status.success(), "the test clip could not be created");
        let scale = m.pick_scale(2.0);
        let up = m.task == models::Task::Upscale;
        let j = models::AiJob { input: &input, output: &output, scale, frames_out: 48, noise_level: 0, tile: 0, gpu: store::settings().gpu };
        let t = std::time::Instant::now();
        let o = models::build_command(m, &j)?.output()?;
        let secs = t.elapsed().as_secs_f64();
        let want = if up { 24 } else { 48 };
        let got = std::fs::read_dir(&output)?.count();
        let _ = std::fs::remove_dir_all(&dir);
        anyhow::ensure!(o.status.success() && got == want, "the model produced {got} of {want} frames");
        Ok(want as f64 / secs)
    })
    .await;
    q.end_preview();
    r
}

#[tauri::command]
fn save_settings(settings: store::Settings) -> R<store::Settings> {
    store::save("settings.json", &settings).map_err(e2s)?;
    Ok(store::settings())
}
#[tauri::command]
fn save_user_presets(presets: Vec<Value>) -> R<()> {
    store::save("presets.json", &presets).map_err(e2s)
}
fn doc_path(p: &str) -> R<PathBuf> {
    let p = PathBuf::from(p);
    match p.extension().and_then(|e| e.to_str()) {
        Some("ecproj" | "ecpreset") => Ok(p),
        _ => Err("Only .ecproj and .ecpreset files are supported.".into()),
    }
}
#[tauri::command]
fn save_doc(path: String, doc: Value) -> R<()> {
    store::write_atomic(&doc_path(&path)?, &serde_json::to_vec_pretty(&doc).map_err(e2s)?).map_err(e2s)
}
#[tauri::command]
fn load_doc(path: String) -> R<Value> {
    let b = std::fs::read(doc_path(&path)?).map_err(e2s)?;
    serde_json::from_slice(&b).map_err(|e| format!("This file is damaged or isn't an EnhanceCraft file: {e}"))
}
/// Previews and proxies only. Saved job progress is kept.
#[tauri::command]
async fn cache_info(clear: bool) -> R<u64> {
    bg(move || {
        fn size(d: &Path) -> u64 {
            std::fs::read_dir(d).map(|r| r.flatten().map(|e| if e.path().is_dir() { size(&e.path()) } else { e.metadata().map(|m| m.len()).unwrap_or(0) }).sum()).unwrap_or(0)
        }
        let dirs = ["previews", "proxies"].map(|n| store::cache_dir().join(n));
        if clear {
            for d in dirs.iter().filter(|d| d.exists()) {
                std::fs::remove_dir_all(d)?;
            }
        }
        Ok(dirs.iter().map(|d| size(d)).sum())
    })
    .await
}
#[tauri::command]
fn reveal(path: String) -> R<()> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err("That file has been moved or deleted.".into());
    }
    let mut c = std::process::Command::new("explorer.exe");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer parses its own command line; Windows paths cannot contain quotes.
        c.raw_arg(format!("/select,\"{}\"", p.display()));
    }
    c.spawn().map_err(e2s)?;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .setup(|app| {
            app.manage(Queue::start(app.handle().clone()));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap, get_hardware, get_usage, import_media, analyze, build_preset, stage_auto, check, frame, snapshot, proxy,
            preview, cancel_preview, enqueue, queue_action, install_package, cancel_install, remove_package, test_model,
            save_settings, save_user_presets, save_doc, load_doc, cache_info, reveal
        ])
        .run(tauri::generate_context!())
        .expect("EnhanceCraft could not start");
}
