//! Presets and automatic pipelines. Both produce ordinary, fully editable pipelines.
use crate::analysis::{is_tape_like, Analysis};
use crate::media::MediaInfo;
use crate::models;
use crate::pipeline::{Output, Pipeline, Stage};
use crate::stages::ParamMap;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Clone, Debug, Serialize)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub help: &'static str,
}
const fn pr(id: &'static str, label: &'static str, group: &'static str, help: &'static str) -> Preset {
    Preset { id, label, group, help }
}
pub const PRESETS: &[Preset] = &[
    pr("auto", "Automatic (recommended)", "General", "Chooses stages and strengths from the analysis."),
    pr("general", "General Enhancement", "General", "Balanced cleanup and upscaling."),
    pr("natural", "Natural Enhancement", "General", "Light touch that keeps most original detail."),
    pr("detail", "Maximum Detail Recovery", "General", "The strongest model, with sharpening. Check faces."),
    pr("aggressive", "Aggressive AI Enhancement", "General", "Strongest AI look. Invents the most detail."),
    pr("lowres", "Low-Resolution Video", "General", "Upscales small video to 1080p."),
    pr("compressed", "Compressed Video Recovery", "General", "Removes blocks and ringing before upscaling."),
    pr("family", "Family Video Restoration", "Restoration", "Gentle on faces, with modest colour help."),
    pr("camcorder", "Old Camcorder Restoration", "Restoration", "Deinterlaces if needed, cleans noise, then upscales."),
    pr("dvd", "DVD Restoration", "Restoration", "Deinterlaces if needed, cleans up, and upscales to 1080p."),
    pr("film", "Film Restoration", "Restoration", "Light cleanup that keeps natural film grain."),
    pr("night", "Natural Night (Low Light)", "Low light", "Merges real frames. Rich recorded colour and deep blacks. No AI."),
    pr("lowlight", "Low-Light, Maximum Visibility", "Low light", "Merges real frames. Neutral colour and lifted shadows. No AI."),
    pr("vhs-light", "Light VHS Cleanup", "VHS", "Deinterlaces and lightly reduces noise."),
    pr("vhs", "VHS Restoration (Standard)", "VHS", "Deinterlaces, repairs colour, cleans noise and upscales."),
    pr("vhs-heavy", "Heavy VHS Restoration", "VHS", "Stronger cleanup for worn tapes."),
    pr("vhs-max", "Maximum VHS Recovery", "VHS", "The strongest cleanup and AI. Can look processed."),
    pr("vhs-analog", "Preserve Analog Character", "VHS", "Deinterlaces and repairs colour but keeps the tape look. No AI."),
    pr("anime", "Anime Enhancement", "Animation", "Clean lines with anime models."),
    pr("cartoon", "Cartoon Enhancement", "Animation", "Compression cleanup with a fast animation model."),
];

fn map(v: Value) -> ParamMap {
    v.as_object().cloned().unwrap_or_default()
}
fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Automatic values for one stage. `k` scales strength: 1 is normal.
pub fn auto_params(stage: &str, m: &MediaInfo, a: &Analysis, k: f64) -> ParamMap {
    let n = a.noise;
    map(match stage {
        "deinterlace" => json!({"order": if a.field_order == "none" { "auto" } else { &a.field_order }, "method": "bwdif", "rate": "field"}),
        "denoise" => json!({
            "luma": r2((n * 1.1 * k).clamp(0.5, 7.0)), "chroma": r2((a.chroma_noise.max(n * 0.7) * 2.2 * k).clamp(1.0, 12.0)),
            // Averaging over time smears fast motion, so back off as motion rises.
            "temporal": r2((n * 2.0 * k / (1.0 + a.motion * 0.15)).clamp(1.0, 10.0)),
            "detail": if n * k > 3.5 { r2((n * 0.6 * k).clamp(1.0, 5.0)) } else { 0.0 },
            "grain": r2((0.25 / k).clamp(0.0, 0.5)) }),
        "decompress" => json!({
            "deblock": r2(((a.blocking - 1.0) * 0.25 * k).clamp(0.1, 1.0)), "dering": r2(((a.blocking - 0.5) * 2.5 * k).clamp(1.0, 14.0)),
            "deband": r2((0.3 * k).min(0.8)) }),
        "analog" => json!({"shift_x": 0, "shift_y": 0, "bleed": r2((25.0 * k).clamp(5.0, 70.0)), "crop_bottom": 0}),
        "upscale" => json!({
            "recover_detail": r2((30.0 / k).clamp(0.0, 70.0)).round(),
            "focus_fix": if a.blur > 11.0 && m.height >= 700 { "normal" } else { "off" },
            "noise_level": if n > 2.5 { 1 } else { 0 } }),
        "sharpen" => json!({"strength": r2((0.25 * k * if a.blur > 7.0 { 1.4 } else { 1.0 }).clamp(0.0, 0.8)), "fine": 0, "edge": 0}),
        _ => json!({}),
    })
}

pub fn build(preset: &str, m: &MediaInfo, a: &Analysis) -> Pipeline {
    let dark = a.dark_share >= 0.3;
    let anime = a.animation > 0.6;
    let id = match preset {
        "auto" if dark => "night",
        "auto" if anime => "anime",
        "auto" if is_tape_like(m, a) => "vhs",
        "auto" if a.blocking > 1.6 => "compressed",
        "auto" => "general",
        x => x,
    };
    let short = m.display_width().min(m.height as f64);
    let mut out = Output::default();
    // PCM and other archive audio can be copied untouched only into MKV.
    if m.audio.iter().any(|x| !crate::pipeline::copy_ok("mp4", &x.codec)) {
        out.container = "mkv".into();
    }
    out.tonemap = m.hdr;
    let mut st: Vec<Stage> = vec![];
    let mut push = |sid: &str, k: f64, extra: Value| {
        let mut s = Stage::new(sid);
        s.auto = auto_params(sid, m, a, k);
        s.auto.extend(map(extra));
        st.push(s);
    };
    let vhs = id.starts_with("vhs");
    if a.interlaced > 0.3 || (vhs && m.field_order != "progressive" && a.interlaced > 0.1) {
        push("deinterlace", 1.0, json!({}));
    }
    if id == "night" || id == "lowlight" {
        // AI models turn leftover noise into false texture, so none is added here.
        let balanced = id == "lowlight";
        push("lowlight", 1.0, if balanced {
            json!({"look": "balanced", "luma_cleanup": 1.8, "chroma_cleanup": 2.0, "white_balance": 0.9, "saturation": 0.45})
        } else {
            json!({"look": "natural"})
        });
        return Pipeline { stages: st, output: out };
    }
    // (strength, denoise, decompress, AI model, sharpen, upscale to at least this height)
    let blocky = a.blocking > 1.6;
    let noisy = a.noise > 1.0;
    let live = if noisy { "waifu2x-photo" } else { "realesrgan-x4plus" };
    let (k, dn, dc, model, sh, target) = match id {
        "natural" => (0.6, noisy, blocky, Some("waifu2x-photo"), false, 1080),
        "detail" => (1.2, noisy, blocky, Some("realesrgan-x4plus"), true, 2160),
        "aggressive" => (1.8, true, true, Some("realesrgan-x4plus"), true, 2160),
        "lowres" => (1.0, noisy, blocky, Some("realesrgan-x4plus"), false, 1080),
        "compressed" => (1.2, noisy, true, Some("realesrgan-x4plus"), false, 1080),
        "family" => (0.7, true, blocky, Some("waifu2x-photo"), false, 1080),
        "camcorder" => (1.0, true, blocky, Some("waifu2x-photo"), true, 1080),
        "dvd" => (0.8, noisy, true, Some(live), true, 1080),
        "film" => (0.4, noisy, false, Some("waifu2x-photo"), false, 1080),
        "vhs-light" => (0.6, true, false, None, false, 0),
        "vhs" => (1.2, true, false, Some("waifu2x-photo"), true, 1080),
        "vhs-heavy" => (1.8, true, true, Some("realesrgan-x4plus"), true, 1080),
        "vhs-max" => (2.4, true, true, Some("realesrgan-x4plus"), true, 2160),
        "vhs-analog" => (0.3, true, false, None, false, 0),
        "anime" => (0.9, false, blocky, Some("realcugan-se"), false, 1080),
        "cartoon" => (1.0, false, true, Some("animevideo-v3"), false, 1080),
        _ => (1.0, noisy, blocky, Some(live), false, 1080),
    };
    if dn {
        push("denoise", k, json!({}));
    }
    if vhs {
        push("analog", k, json!({}));
    }
    if dc {
        push("decompress", k, json!({}));
    }
    if let Some(md) = model {
        push("upscale", k, json!({}));
        if let Some(s) = st.last_mut() {
            s.model = Some(installed_or_similar(md));
        }
    }
    if sh {
        let mut s = Stage::new("sharpen");
        s.auto = auto_params("sharpen", m, a, k);
        st.push(s);
    }
    if id == "family" {
        let mut s = Stage::new("color");
        s.auto = map(json!({"saturation": 1.08, "contrast": 1.04}));
        st.push(s);
    }
    if target > 0 && short < target as f64 * 0.95 {
        out.size = "height".into();
        // More than 4x is beyond every installed model and mostly invents detail.
        out.height = if short * 4.0 < target as f64 { 1080.min((short * 4.0) as u32) } else { target };
    }
    Pipeline { stages: st, output: out }
}

/// Trade speed against thoroughness. Balanced leaves the preset as it is. Best spends more
/// time on real detail, and never switches to a model that invents more.
pub fn apply_quality(p: &mut Pipeline, quality: &str) {
    for s in &mut p.stages {
        match (quality, s.id.as_str()) {
            ("fast", "lowlight") => drop(s.auto.insert("radius".into(), json!(8))),
            ("best", "lowlight") => drop(s.auto.insert("radius".into(), json!(28))),
            ("fast", "denoise") => drop(s.auto.insert("detail".into(), json!(0))),
            ("best", "denoise") => {
                let now = s.auto.get("detail").and_then(|v| v.as_f64()).unwrap_or(0.0);
                s.auto.insert("detail".into(), json!(now.max(1.5)));
            }
            ("fast", "upscale") => {
                let anime = s.model.as_deref().and_then(|m| models::model(m).ok()).is_some_and(|m| m.content.starts_with("Anime"));
                s.model = Some(installed_or_similar(if anime { "animevideo-v3" } else { "waifu2x-photo" }));
            }
            _ => {}
        }
    }
}

/// Prefer the chosen model, else an installed one for the same content. If nothing
/// is installed, keep the choice so validation can say what to install.
fn installed_or_similar(id: &str) -> String {
    let Ok(want) = models::model(id) else { return id.into() };
    if want.installed() {
        return id.into();
    }
    models::MODELS
        .iter()
        .find(|m| m.task == want.task && m.content == want.content && m.installed())
        .map_or(id, |m| m.id)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{tests::media, validate, Level};

    fn base() -> Analysis {
        Analysis { blocking: 1.0, blur: 5.0, noise: 0.6, brightness: 100.0, field_order: "none".into(), ..Default::default() }
    }

    #[test]
    fn dark_footage_gets_recovery_and_never_ai() {
        let a = Analysis { dark_share: 0.8, ..base() };
        let p = build("auto", &media(), &a);
        assert!(p.stages.iter().any(|s| s.id == "lowlight") && p.stages.iter().all(|s| s.id != "upscale"));
    }

    #[test]
    fn quality_changes_effort_but_never_the_stages() {
        let a = Analysis { dark_share: 0.8, ..base() };
        let radius = |q: &str| {
            let mut p = build("auto", &media(), &a);
            apply_quality(&mut p, q);
            assert_eq!(p.stages.len(), 1);
            p.stages[0].values()["radius"].as_f64().unwrap()
        };
        assert_eq!((radius("fast"), radius("balanced"), radius("best")), (8.0, 20.0, 28.0));
        let mut p = build("anime", &media(), &base());
        apply_quality(&mut p, "fast");
        let m = p.stages.iter().find_map(|s| s.model.clone()).unwrap();
        assert!(models::model(&m).unwrap().content.starts_with("Anime"), "{m}");
    }

    #[test]
    fn progressive_footage_is_never_deinterlaced() {
        for p in PRESETS {
            assert!(build(p.id, &media(), &base()).stages.iter().all(|s| s.id != "deinterlace"), "{}", p.id);
        }
    }

    #[test]
    fn every_preset_has_a_valid_stage_order() {
        let worst = Analysis { interlaced: 0.9, field_order: "bff".into(), noise: 6.0, chroma_noise: 4.0, blocking: 4.0, blur: 12.0, ..base() };
        for p in PRESETS {
            for a in [&base(), &worst] {
                for i in validate(&media(), &build(p.id, &media(), a)) {
                    assert!(i.level != Level::Error || i.message.contains("not installed"), "{}: {}", p.id, i.message);
                }
            }
        }
    }
}
