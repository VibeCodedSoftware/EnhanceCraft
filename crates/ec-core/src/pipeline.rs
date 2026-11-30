//! Pipeline description, output settings, geometry, and compatibility checks.
use crate::media::{MediaInfo, Rate};
use crate::models::{self, Task};
use crate::stages::{self, Engine, Mode, ParamMap, P};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stage {
    pub id: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub mode: Mode,
    /// Model id, for AI stages.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub params: ParamMap,
    /// Values suggested by the analysis (used by Auto and Relative modes).
    #[serde(default)]
    pub auto: ParamMap,
}
fn yes() -> bool {
    true
}
impl Stage {
    pub fn new(id: &str) -> Stage {
        Stage { id: id.into(), enabled: true, mode: Mode::Auto, model: None, params: ParamMap::new(), auto: ParamMap::new() }
    }
    pub fn values(&self) -> ParamMap {
        stages::resolve(&self.id, self.mode, &self.params, &self.auto)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Output {
    /// source | scale | height | custom
    pub size: String,
    pub scale: f64,
    pub height: u32,
    pub custom_width: u32,
    pub custom_height: u32,
    /// For custom sizes: fit | pad | crop | stretch
    pub fit: String,
    pub container: String,
    /// h264 | hevc | av1 | vp9 | prores | ffv1
    pub codec: String,
    pub hardware: bool,
    /// Lower is better quality (about 12 to 30).
    pub quality: u32,
    /// Megabits per second; 0 uses constant quality.
    pub bitrate_mbps: f64,
    pub ten_bit: bool,
    /// copy | aac | flac | none
    pub audio: String,
    pub tonemap: bool,
    pub start: Option<f64>,
    pub end: Option<f64>,
}
impl Default for Output {
    fn default() -> Self {
        Output {
            size: "source".into(),
            scale: 2.0,
            height: 1080,
            custom_width: 1920,
            custom_height: 1080,
            fit: "fit".into(),
            container: "mp4".into(),
            codec: "hevc".into(),
            hardware: true,
            quality: 16,
            bitrate_mbps: 0.0,
            ten_bit: true,
            audio: "copy".into(),
            tonemap: false,
            start: None,
            end: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Pipeline {
    pub stages: Vec<Stage>,
    #[serde(default)]
    pub output: Output,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warning,
}
#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub level: Level,
    pub stage: Option<usize>,
    pub message: String,
}

/// Final picture size, with square pixels and even dimensions.
pub fn output_size(m: &MediaInfo, o: &Output) -> Result<(u32, u32)> {
    let (dw, dh) = (m.display_width(), m.height as f64);
    let even = |v: f64| ((v / 2.0).round() * 2.0).max(2.0) as u32;
    let (w, h) = match o.size.as_str() {
        "source" => (even(dw), even(dh)),
        "scale" => {
            let s = if o.scale.is_finite() { o.scale.clamp(0.25, 8.0) } else { 1.0 };
            (even(dw * s), even(dh * s))
        }
        // "1080p" means the short side, so portrait video behaves as people expect.
        "height" => {
            let k = o.height as f64 / dw.min(dh);
            (even(dw * k), even(dh * k))
        }
        "custom" => {
            let (cw, ch) = (o.custom_width as f64, o.custom_height as f64);
            if o.fit == "fit" {
                let k = (cw / dw).min(ch / dh);
                (even(dw * k), even(dh * k))
            } else {
                (even(cw), even(ch))
            }
        }
        x => bail!("unknown size mode \"{x}\""),
    };
    if w < 32 || h < 32 || w > 16384 || h > 16384 {
        bail!("the output size {w}x{h} is outside the supported range (32 to 16384)");
    }
    Ok((w, h))
}

/// Scale (and pad or crop) to the final size.
pub fn size_filter(o: &Output, w: u32, h: u32) -> String {
    let fl = "flags=lanczos+accurate_rnd+full_chroma_int";
    match (o.size.as_str(), o.fit.as_str()) {
        // Source pixels may not be square, so compare display shapes.
        ("custom", "pad") => format!("scale=w='trunc(min({w},{h}*dar)/2)*2':h='trunc(min({h},{w}/dar)/2)*2':{fl},setsar=1,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"),
        ("custom", "crop") => format!("scale=w='ceil(max({w},{h}*dar)/2)*2':h='ceil(max({h},{w}/dar)/2)*2':{fl},setsar=1,crop={w}:{h}"),
        _ => format!("scale={w}:{h}:{fl},setsar=1"),
    }
}

/// How one stage changes the frame rate. The duration never changes.
fn rate_after(s: &Stage, rate: Rate) -> Result<Rate> {
    let v = s.values();
    let Some(spec) = stages::spec(&s.id) else { return Ok(rate) };
    let p = P { map: &v, spec };
    Ok(match s.id.as_str() {
        "deinterlace" if p.s("method") == "telecine" => Rate::new(rate.num * 4, rate.den * 5),
        "deinterlace" if p.s("rate") == "field" => rate.times(2),
        "interpolate" => rate.times(multiplier(p.s("target"), rate)?),
        _ => rate,
    })
}

/// Whole-number frame multiplier for an interpolation target.
pub fn multiplier(target: &str, rate: Rate) -> Result<u64> {
    if let Some(k) = target.strip_suffix('x') {
        return Ok(k.parse()?);
    }
    let want: f64 = target.parse()?;
    let k = (want / rate.fps()).round();
    // 59.94 satisfies "60": NTSC rates differ from whole numbers by 0.1%.
    if k < 2.0 || (rate.fps() * k - want).abs() / want > 0.002 {
        bail!("{want} fps is not a whole multiple of the incoming {:.3} fps. Choose 2x, 3x or 4x instead.", rate.fps());
    }
    Ok(k as u64)
}

/// Rate entering each stage, followed by the final output rate.
pub fn rates(m: &MediaInfo, p: &Pipeline) -> Result<Vec<Rate>> {
    let mut r = vec![m.rate];
    for s in &p.stages {
        let last = *r.last().unwrap();
        r.push(if s.enabled { rate_after(s, last)? } else { last });
    }
    Ok(r)
}

pub fn validate(m: &MediaInfo, p: &Pipeline) -> Vec<Issue> {
    let mut v = vec![];
    let mut add = |level, stage, message: String| v.push(Issue { level, stage, message });
    let mut seen_ai = false;
    let mut low = 0;
    let mut upscales = 0;
    let mut rate = m.rate;
    for (i, s) in p.stages.iter().enumerate().filter(|(_, s)| s.enabled) {
        let Some(spec) = stages::spec(&s.id) else {
            add(Level::Error, Some(i), format!("\"{}\" is not a known stage.", s.id));
            continue;
        };
        let vals = s.values();
        let needs_neighbours = spec.temporal || (s.id == "color" && P { map: &vals, spec: spec.clone() }.b("auto"));
        if needs_neighbours && seen_ai {
            add(Level::Error, Some(i), format!("{} compares neighbouring frames, so it must come before the AI stages. Move it up.", spec.label));
        }
        match spec.engine {
            Engine::LowLight => {
                low += 1;
                if low > 1 {
                    add(Level::Error, Some(i), "Low-Light Recovery can only be used once.".into());
                }
                if p.stages[..i].iter().any(|b| b.enabled && b.id != "deinterlace") {
                    add(Level::Error, Some(i), "Low-Light Recovery needs untouched frames. Put it first; only Deinterlace may come before it.".into());
                }
                if m.width < 160 || m.height < 120 {
                    add(Level::Error, Some(i), "Low-Light Recovery needs video of at least 160x120.".into());
                }
            }
            Engine::Upscale | Engine::Interpolate => {
                seen_ai = true;
                let task = if spec.engine == Engine::Upscale { Task::Upscale } else { Task::Interpolate };
                match s.model.as_deref().map(models::model) {
                    None => add(Level::Error, Some(i), format!("Choose a model for {}.", spec.label)),
                    Some(Err(e)) => add(Level::Error, Some(i), format!("{e}.")),
                    Some(Ok(md)) if md.task != task => add(Level::Error, Some(i), format!("{} cannot be used for {}.", md.label, spec.label)),
                    Some(Ok(md)) => {
                        if !md.installed() {
                            add(Level::Error, Some(i), format!("{} is not installed. Install it from the Model Library.", md.label));
                        }
                        if task == Task::Interpolate {
                            if let Ok(k) = multiplier(P { map: &vals, spec: spec.clone() }.s("target"), rate) {
                                if !md.scales.is_empty() && !md.scales.contains(&(k as u32)) {
                                    add(Level::Error, Some(i), format!("{} supports 2x only. Choose 2x, or use RIFE v4.6.", md.label));
                                }
                            }
                        }
                    }
                }
                if task == Task::Upscale {
                    upscales += 1;
                    if upscales == 2 {
                        add(Level::Warning, Some(i), "A second AI pass strengthens invented detail and artefacts. Preview it first.".into());
                    }
                }
            }
            Engine::Filter => {}
        }
        if s.id == "deinterlace" && m.field_order == "progressive" {
            add(Level::Warning, Some(i), "This file is marked progressive. Deinterlacing would soften it unless interlacing is baked in.".into());
        }
        match rate_after(s, rate) {
            Ok(r) => rate = r,
            Err(e) => add(Level::Error, Some(i), format!("{e}")),
        }
    }
    let o = &p.output;
    if let Err(e) = output_size(m, o) {
        add(Level::Error, None, format!("{e}."));
    }
    if let Err(e) = container_ok(&o.container, &o.codec) {
        add(Level::Error, None, format!("{e}."));
    }
    if m.hdr && !o.tonemap {
        add(Level::Error, None, "This video is HDR. HDR output isn't available yet, so turn on \"Convert HDR to SDR\".".into());
    }
    if m.variable_rate {
        add(Level::Warning, None, format!("Variable frame rate: output will be a constant {:.3} fps. Frames may be repeated or skipped to keep the audio in sync.", m.rate.fps()));
    }
    let (a, b) = (o.start.unwrap_or(0.0), o.end.unwrap_or(m.duration));
    if !(a.is_finite() && b.is_finite() && a >= 0.0 && b > a && a < m.duration) {
        add(Level::Error, None, "The In point must come before the Out point, inside the video.".into());
    }
    if !["copy", "aac", "flac", "none"].contains(&o.audio.as_str()) {
        add(Level::Error, None, "Unknown audio setting.".into());
    }
    if o.audio == "copy" {
        if let Some(a) = m.audio.iter().find(|a| !copy_ok(&o.container, &a.codec)) {
            add(Level::Warning, None, format!("{} cannot hold {} audio, so it will be converted. Choose MKV or MOV to keep it untouched.", o.container.to_uppercase(), a.codec));
        }
    }
    v
}

pub fn container_ok(container: &str, codec: &str) -> Result<()> {
    let ok: &[&str] = match container {
        "mp4" => &["h264", "hevc", "av1"],
        "mov" => &["h264", "hevc", "prores"],
        "mkv" => &["h264", "hevc", "av1", "vp9", "prores", "ffv1"],
        "webm" => &["av1", "vp9"],
        _ => bail!("unknown container \"{container}\""),
    };
    if !ok.contains(&codec) {
        bail!("{} files cannot hold {codec} video", container.to_uppercase());
    }
    Ok(())
}
/// Whether an audio codec can be copied into a container without conversion.
pub fn copy_ok(container: &str, codec: &str) -> bool {
    match container {
        "mkv" => true,
        "mov" => codec.starts_with("pcm_") || ["aac", "alac", "mp3", "ac3", "eac3"].contains(&codec),
        "mp4" => ["aac", "mp3", "ac3", "eac3", "alac", "flac", "opus"].contains(&codec),
        "webm" => ["opus", "vorbis"].contains(&codec),
        _ => false,
    }
}
/// Audio arguments for a container; converts only when a copy is impossible.
pub fn audio_args(o: &Output, m: &MediaInfo) -> Vec<String> {
    let copyable = m.audio.iter().all(|a| copy_ok(&o.container, &a.codec));
    let v: &[&str] = match (o.audio.as_str(), o.container.as_str()) {
        ("none", _) => &["-an"],
        ("copy", _) if copyable => &["-c:a", "copy"],
        (_, "webm") => &["-c:a", "libopus", "-b:a", "192k"],
        ("flac", "mkv" | "mp4") => &["-c:a", "flac"],
        ("flac" | "copy", "mov") => &["-c:a", "alac"],
        _ => &["-c:a", "aac", "-b:a", "256k"],
    };
    v.iter().map(|s| s.to_string()).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn media() -> MediaInfo {
        MediaInfo {
            path: "x".into(), name: "x".into(), size_bytes: 1, container: "avi".into(), duration: 10.0, codec: "mjpeg".into(),
            width: 720, height: 480, sar: 8.0 / 9.0, rotation: 0, rate: Rate::new(30000, 1001), variable_rate: false, frames: 300,
            bitrate: 1, pix_fmt: "yuv420p".into(), bit_depth: 8, color_matrix: String::new(), color_transfer: String::new(),
            color_range: String::new(), hdr: false, field_order: "tt".into(), audio: vec![], video_offset: 0.0,
        }
    }

    #[test]
    fn dvd_to_1080p_is_4_by_3() {
        let o = Output { size: "height".into(), height: 1080, ..Default::default() };
        assert_eq!(output_size(&media(), &o).unwrap(), (1440, 1080));
    }

    #[test]
    fn sixty_fps_means_59_94_for_ntsc_and_odd_targets_are_refused() {
        assert_eq!(multiplier("60", Rate::new(30000, 1001)).unwrap(), 2);
        assert!(multiplier("60", Rate::new(25, 1)).is_err());
    }

    #[test]
    fn rate_changes_accumulate_exactly() {
        let mut d = Stage::new("deinterlace");
        d.auto.insert("rate".into(), json!("field"));
        let p = Pipeline { stages: vec![d, Stage::new("interpolate")], output: Output::default() };
        assert_eq!(*rates(&media(), &p).unwrap().last().unwrap(), Rate::new(120000, 1001));
    }

    #[test]
    fn temporal_stage_after_ai_is_an_error() {
        let p = Pipeline { stages: vec![Stage::new("upscale"), Stage::new("denoise")], output: Output::default() };
        assert!(validate(&media(), &p).iter().any(|i| i.level == Level::Error && i.stage == Some(1)));
    }

    #[test]
    fn pcm_is_never_copied_into_mp4() {
        let mut m = media();
        m.audio.push(crate::media::AudioStream { codec: "pcm_s16le".into(), sample_rate: 16000, channels: 1 });
        assert_eq!(audio_args(&Output::default(), &m)[1], "aac");
        assert_eq!(audio_args(&Output { container: "mkv".into(), ..Default::default() }, &m)[1], "copy");
    }
}
