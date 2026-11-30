//! Processing-stage registry: what each stage is, which controls it has, and the
//! real FFmpeg filters those controls produce. The UI is generated from this.
use crate::media::MediaInfo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub type ParamMap = Map<String, Value>;

#[derive(Clone, Debug, Serialize)]
pub struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    #[serde(flatten)]
    pub kind: Kind,
    pub default: Value,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Kind {
    Slider { min: f64, max: f64, step: f64 },
    Toggle,
    Choice { options: Vec<(&'static str, &'static str)> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Filter,
    LowLight,
    Upscale,
    Interpolate,
}

#[derive(Clone, Debug, Serialize)]
pub struct StageSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub help: &'static str,
    pub engine: Engine,
    /// Needs neighbouring frames, so it must run before per-frame AI stages.
    pub temporal: bool,
    pub params: Vec<Param>,
}

fn sl(key: &'static str, label: &'static str, min: f64, max: f64, step: f64, d: f64, help: &'static str) -> Param {
    Param { key, label, help, kind: Kind::Slider { min, max, step }, default: json!(d) }
}
fn tg(key: &'static str, label: &'static str, d: bool, help: &'static str) -> Param {
    Param { key, label, help, kind: Kind::Toggle, default: json!(d) }
}
fn ch(key: &'static str, label: &'static str, options: &[(&'static str, &'static str)], d: &'static str, help: &'static str) -> Param {
    Param { key, label, help, kind: Kind::Choice { options: options.to_vec() }, default: json!(d) }
}

pub fn all() -> Vec<StageSpec> {
    use Engine::*;
    let st = |id, label, category, engine, temporal, help, params| StageSpec { id, label, category, engine, temporal, help, params };
    vec![
        st("deinterlace", "Deinterlace", "restoration", Filter, true,
            "Rebuilds full frames from interlaced fields. Only use it on footage that really is interlaced.", vec![
            ch("method", "Method", &[("bwdif", "Motion adaptive (best)"), ("yadif", "Classic"), ("w3fdif", "Broadcast"), ("telecine", "Remove film pulldown (3:2)")], "bwdif",
                "Film pulldown removal recovers the original 23.976 fps film frames."),
            ch("rate", "Motion", &[("field", "Keep all motion (doubles frame rate)"), ("frame", "Keep frame rate")], "field",
                "Each field is a separate moment in time. Keeping both preserves smooth motion."),
            ch("order", "Field order", &[("auto", "From the file"), ("tff", "Top field first"), ("bff", "Bottom field first")], "auto",
                "If motion judders back and forth after deinterlacing, try the other order."),
        ]),
        st("lowlight", "Low-Light Recovery", "noise", LowLight, true,
            "Aligns and merges many frames to recover real detail hidden by noise, then brightens. It does not invent detail.", vec![
            ch("look", "Look", &[("natural", "Natural Night (recorded colour, deep blacks)"), ("balanced", "Balanced (neutral, lifted shadows)")], "natural",
                "Affects dark sections. Well-lit sections keep their shadow detail."),
            sl("radius", "Frames each side", 2.0, 30.0, 1.0, 20.0, "More frames give a cleaner result but take longer and use more memory."),
            sl("motion_rejection", "Motion rejection", 0.3, 3.0, 0.1, 1.0, "Raise if moving things leave ghosts. Lower for less noise in still scenes."),
            sl("pattern_removal", "Sensor stripe removal", 0.0, 1.0, 0.05, 1.0, "Subtracts the camera's fixed stripe pattern, measured from the clip."),
            sl("luma_cleanup", "Grain cleanup", 0.0, 4.0, 0.1, 1.0, "Removes grain left after merging."),
            sl("chroma_cleanup", "Colour blotch cleanup", 0.0, 4.0, 0.1, 0.3, "Smooths colour patches. High values wash colour out of small objects."),
            sl("target_brightness", "Target brightness", 0.1, 0.6, 0.01, 0.30, "How bright a typical part of the picture should be."),
            sl("exposure_strength", "Brightening strength", 0.0, 1.0, 0.05, 1.0, "0 keeps the recorded brightness."),
            sl("max_gain", "Maximum gain", 1.0, 24.0, 0.5, 14.0, "Limits how far very dark footage is amplified."),
            sl("white_balance", "Colour cast correction", 0.0, 1.0, 0.05, 0.0, "Neutralises an overall tint."),
            sl("saturation", "Saturation", 0.0, 1.5, 0.05, 1.0, "Colour recorded in near-darkness is unreliable; lower it if tints distract."),
            tg("protect_overlay", "Protect date/time text", true, "Keeps burned-in text sharp and correct."),
        ]),
        st("stabilize", "Stabilise", "restoration", Filter, true, "Reduces small camera shake. Edges are filled from the frame, with no zoom.", vec![
            sl("range", "Search range", 8.0, 64.0, 8.0, 32.0, "How far the picture may move between frames, in pixels."),
        ]),
        st("denoise", "Noise Reduction", "noise", Filter, true,
            "Removes noise across time and space. Go easy: too much makes faces look like plastic.", vec![
            sl("luma", "Brightness noise", 0.0, 10.0, 0.1, 2.0, "Spatial smoothing of grain."),
            sl("chroma", "Colour noise", 0.0, 15.0, 0.1, 4.0, "Colour speckle. Can be stronger than brightness noise without losing detail."),
            sl("temporal", "Across frames", 0.0, 15.0, 0.1, 4.0, "Averages still areas over time. Too high leaves trails behind motion."),
            sl("detail", "Non-local cleanup", 0.0, 10.0, 0.1, 0.0, "Slower, detail-preserving denoise. 0 turns it off."),
            sl("grain", "Keep original grain", 0.0, 1.0, 0.05, 0.15, "Blends part of the original texture back in."),
        ]),
        st("decompress", "Compression Cleanup", "restoration", Filter, false, "Reduces block edges, ringing and colour banding.", vec![
            sl("deblock", "Blocking", 0.0, 1.0, 0.05, 0.4, "Softens the edges of compression blocks."),
            sl("dering", "Ringing and mosquito noise", 0.0, 20.0, 0.5, 4.0, "Cleans the shimmer around edges."),
            sl("deband", "Banding", 0.0, 1.0, 0.05, 0.3, "Smooths visible steps in skies and dark gradients."),
        ]),
        st("analog", "Tape Repair (VHS)", "restoration", Filter, false, "Fixes colour that has bled or shifted on analogue tape.", vec![
            sl("shift_x", "Colour shift, horizontal", -16.0, 16.0, 1.0, 0.0, "Moves colour back over the picture. VHS colour often sits to the right, so use a negative value."),
            sl("shift_y", "Colour shift, vertical", -16.0, 16.0, 1.0, 0.0, "Repeated tape copying moves colour downwards; use a negative value."),
            sl("bleed", "Colour bleed", 0.0, 100.0, 1.0, 20.0, "Reduces smeared colour noise."),
            sl("crop_bottom", "Head-switching noise (lines)", 0.0, 24.0, 2.0, 0.0, "Covers the torn lines at the bottom of VHS captures with black."),
        ]),
        st("upscale", "AI Enhance & Upscale", "upscale", Upscale, false,
            "A neural network rebuilds each frame. It creates plausible detail; it cannot recover what was never recorded.", vec![
            ch("focus_fix", "Focus fix", &[("off", "Off"), ("normal", "Normal (half size first)"), ("strong", "Strong (quarter size first)")], "off",
                "For soft footage: shrinks before enhancing so the model sees sharper edges."),
            sl("recover_detail", "Recover original detail", 0.0, 100.0, 1.0, 20.0, "Blends the real source picture back in. Raise for a more natural, faithful result."),
            sl("noise_level", "Built-in denoise", -1.0, 3.0, 1.0, 0.0, "Waifu2x and Real-CUGAN only. -1 is off for Waifu2x and conservative for Real-CUGAN."),
        ]),
        st("sharpen", "Sharpen & Deblur", "restoration", Filter, false, "Classic sharpening with halo control. It cannot undo heavy motion blur.", vec![
            sl("strength", "Contrast-adaptive sharpening", 0.0, 1.0, 0.05, 0.3, "Sharpens soft areas more than edges, which limits halos."),
            sl("fine", "Fine detail", 0.0, 2.0, 0.05, 0.0, "Boosts small texture. Also boosts leftover noise."),
            sl("edge", "Edge contrast", 0.0, 2.0, 0.05, 0.0, "Wider-radius sharpening for soft lenses. Can create halos."),
        ]),
        st("color", "Colour & Light", "color", Filter, false, "Exposure, tone and colour adjustments.", vec![
            tg("auto", "Auto levels", false, "Stretches contrast gradually over time, avoiding flicker. Needs neighbouring frames."),
            sl("exposure", "Exposure", -3.0, 3.0, 0.05, 0.0, "In stops."),
            sl("contrast", "Contrast", 0.5, 2.0, 0.01, 1.0, ""),
            sl("gamma", "Gamma", 0.4, 2.5, 0.01, 1.0, "Brightens or darkens midtones."),
            sl("blacks", "Black level", -0.2, 0.2, 0.005, 0.0, "Positive deepens blacks."),
            sl("whites", "White level", -0.3, 0.3, 0.005, 0.0, "Positive brightens whites."),
            sl("shadows", "Shadows", -0.2, 0.2, 0.01, 0.0, ""),
            sl("highlights", "Highlights", -0.2, 0.2, 0.01, 0.0, ""),
            sl("saturation", "Saturation", 0.0, 3.0, 0.01, 1.0, ""),
            sl("vibrance", "Vibrance", -1.0, 1.0, 0.01, 0.0, "Saturates muted colours first."),
            sl("temperature", "Temperature", 2000.0, 11000.0, 50.0, 6500.0, "6500 is neutral. Lower is warmer."),
            sl("tint", "Tint", -0.5, 0.5, 0.01, 0.0, "Negative is magenta, positive is green."),
        ]),
        st("interpolate", "AI Frame Interpolation", "interpolation", Interpolate, false,
            "Creates in-between frames for smoother motion. Independent of upscaling.", vec![
            ch("target", "Frame rate", &[("2x", "2x source"), ("3x", "3x source"), ("4x", "4x source"), ("30", "30 fps"), ("48", "48 fps"),
                ("60", "60 fps"), ("90", "90 fps"), ("120", "120 fps")], "2x",
                "Must be a whole multiple of the incoming rate. NTSC sources use the matching rate, such as 59.94."),
            sl("scene_cut", "Scene-cut sensitivity", 0.0, 1.0, 0.05, 0.5, "Repeats a frame at cuts instead of morphing between shots. 0 turns it off."),
        ]),
        st("grain", "Film Grain", "restoration", Filter, false, "Adds fine grain to balance over-smooth results.", vec![
            sl("amount", "Amount", 0.0, 30.0, 1.0, 4.0, ""),
        ]),
    ]
}

pub fn spec(id: &str) -> Option<StageSpec> {
    all().into_iter().find(|s| s.id == id)
}
pub fn defaults(id: &str) -> ParamMap {
    spec(id).map(|s| s.params.iter().map(|p| (p.key.to_string(), p.default.clone())).collect()).unwrap_or_default()
}

/// Typed, range-checked access. Anything missing or malformed falls back to the default.
pub struct P<'a> {
    pub map: &'a ParamMap,
    pub spec: StageSpec,
}
impl P<'_> {
    pub fn f(&self, k: &str) -> f64 {
        let p = self.spec.params.iter().find(|p| p.key == k);
        let d = p.and_then(|p| p.default.as_f64()).unwrap_or(0.0);
        let v = self.map.get(k).and_then(|v| v.as_f64()).filter(|v| v.is_finite()).unwrap_or(d);
        match p.map(|p| &p.kind) {
            Some(Kind::Slider { min, max, .. }) => v.clamp(*min, *max),
            _ => v,
        }
    }
    pub fn b(&self, k: &str) -> bool {
        self.map.get(k).and_then(|v| v.as_bool()).unwrap_or_else(|| {
            self.spec.params.iter().find(|p| p.key == k).and_then(|p| p.default.as_bool()).unwrap_or(false)
        })
    }
    /// Only ever returns one of the declared options, so values are safe in a filter string.
    pub fn s(&self, k: &str) -> &'static str {
        let Some(p) = self.spec.params.iter().find(|p| p.key == k) else { return "" };
        let Kind::Choice { options } = &p.kind else { return "" };
        let want = self.map.get(k).and_then(|v| v.as_str()).or(p.default.as_str()).unwrap_or("");
        options.iter().find(|o| o.0 == want).or(options.first()).map(|o| o.0).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Values chosen from the analysis.
    Auto,
    /// Sliders hold -100..100 offsets from the automatic values.
    Relative,
    #[default]
    Manual,
}

/// Combine automatic values and user values according to the tuning mode.
pub fn resolve(id: &str, mode: Mode, user: &ParamMap, auto: &ParamMap) -> ParamMap {
    let mut out = defaults(id);
    let Some(sp) = spec(id) else { return out };
    if mode != Mode::Manual {
        out.extend(auto.clone());
    }
    match mode {
        Mode::Auto => {}
        Mode::Manual => out.extend(user.iter().filter(|(k, _)| sp.params.iter().any(|p| p.key == *k)).map(|(k, v)| (k.clone(), v.clone()))),
        Mode::Relative => {
            for p in &sp.params {
                let Some(u) = user.get(p.key) else { continue };
                if let Kind::Slider { min, max, step } = p.kind {
                    let base = out[p.key].as_f64().unwrap_or(min);
                    let off = u.as_f64().unwrap_or(0.0).clamp(-100.0, 100.0) / 100.0;
                    let room = if off >= 0.0 { max - base } else { base - min };
                    let v = base + off * room;
                    out.insert(p.key.into(), json!(((v - min) / step).round() * step + min));
                } else {
                    out.insert(p.key.into(), u.clone());
                }
            }
        }
    }
    out
}

/// FFmpeg filters for a [`Engine::Filter`] stage. An empty list means no change.
pub fn filters(id: &str, map: &ParamMap, m: &MediaInfo) -> Vec<String> {
    let Some(spec) = spec(id) else { return vec![] };
    let p = P { map, spec };
    let mut v = vec![];
    match id {
        "deinterlace" => {
            let parity = p.s("order");
            match p.s("method") {
                "telecine" => {
                    v.push(format!("fieldmatch=order={parity}:combmatch=full"));
                    v.push("decimate".into());
                }
                "w3fdif" => v.push(format!("w3fdif=filter=complex:mode={}:parity={parity}:deint=all", p.s("rate"))),
                name => v.push(format!("{name}=mode=send_{}:parity={parity}:deint=all", p.s("rate"))),
            }
        }
        "stabilize" => v.push(format!("deshake=rx={0}:ry={0}:edge=mirror", p.f("range") as u32)),
        "denoise" => {
            let (l, c, t, d, g) = (p.f("luma"), p.f("chroma"), p.f("temporal"), p.f("detail"), p.f("grain"));
            let mut chain = vec![];
            if l + c + t > 0.0 {
                // hqdn3d treats an explicit 0 as "use the default", so keep values just above it.
                let z = |x: f64| x.max(0.001);
                chain.push(format!("hqdn3d={:.3}:{:.3}:{:.3}:{:.3}", z(l), z(c), z(t), z(t * 1.2)));
            }
            if d > 0.0 {
                chain.push(format!("nlmeans=s={:.2}:p=5:r=9", d.max(1.0)));
            }
            if !chain.is_empty() {
                let c = chain.join(",");
                v.push(if g > 0.0 {
                    format!("split[dn_a][dn_b];[dn_a]{c}[dn_c];[dn_c][dn_b]blend=all_mode=normal:all_opacity={:.3}", 1.0 - g)
                } else {
                    c
                });
            }
        }
        "decompress" => {
            let (b, r, d) = (p.f("deblock"), p.f("dering"), p.f("deband"));
            if b > 0.0 {
                v.push(format!("deblock=filter=strong:block=8:alpha={:.4}:beta={:.4}:gamma={:.4}:delta={:.4}", b * 0.2, b * 0.1, b * 0.1, b * 0.1));
            }
            if r > 0.0 {
                v.push(format!("fspp=quality=4:qp={}", r.round().max(1.0) as u32));
            }
            if d > 0.0 {
                let t = 0.003 + d * 0.03;
                v.push(format!("deband=1thr={t:.4}:2thr={t:.4}:3thr={t:.4}:range=16:blur=1"));
            }
        }
        "analog" => {
            let (x, y, b, c) = (p.f("shift_x") as i32, p.f("shift_y") as i32, p.f("bleed"), p.f("crop_bottom") as u32);
            if x != 0 || y != 0 {
                v.push(format!("chromashift=cbh={x}:crh={x}:cbv={y}:crv={y}:edge=smear"));
            }
            if b > 0.0 {
                v.push(format!("chromanr=thres={:.1}:sizew=7:sizeh=5", b.max(1.0)));
            }
            if c > 0 && c < m.height / 4 {
                v.push(format!("drawbox=x=0:y=ih-{c}:w=iw:h={c}:color=black:t=fill"));
            }
        }
        "sharpen" => {
            let (s, f, e) = (p.f("strength"), p.f("fine"), p.f("edge"));
            if s > 0.0 {
                v.push(format!("cas=strength={s:.3}:planes=1"));
            }
            if f > 0.0 {
                v.push(format!("unsharp=3:3:{f:.3}:3:3:0"));
            }
            if e > 0.0 {
                v.push(format!("unsharp=9:9:{e:.3}:3:3:0"));
            }
        }
        "color" => {
            if p.b("auto") {
                v.push("normalize=smoothing=50:independence=0:strength=0.8".into());
            }
            let ex = p.f("exposure");
            if ex != 0.0 {
                v.push(format!("exposure=exposure={ex:.3}"));
            }
            let (b, w) = (p.f("blacks"), p.f("whites"));
            if b != 0.0 || w != 0.0 {
                let (lo, hi) = (b.max(0.0), 1.0 - w.max(0.0));
                let (olo, ohi) = ((-b).max(0.0), 1.0 - (-w).max(0.0));
                v.push(format!("colorlevels=rimin={lo:.4}:gimin={lo:.4}:bimin={lo:.4}:rimax={hi:.4}:gimax={hi:.4}:bimax={hi:.4}:romin={olo:.4}:gomin={olo:.4}:bomin={olo:.4}:romax={ohi:.4}:gomax={ohi:.4}:bomax={ohi:.4}"));
            }
            let (sh, hi) = (p.f("shadows"), p.f("highlights"));
            if sh != 0.0 || hi != 0.0 {
                v.push(format!("curves=all='0/0 0.25/{:.3} 0.5/0.5 0.75/{:.3} 1/1'", 0.25 + sh, 0.75 + hi));
            }
            let (c, g, s) = (p.f("contrast"), p.f("gamma"), p.f("saturation"));
            if c != 1.0 || g != 1.0 || s != 1.0 {
                v.push(format!("eq=contrast={c:.3}:gamma={g:.3}:saturation={s:.3}"));
            }
            if p.f("vibrance") != 0.0 {
                v.push(format!("vibrance=intensity={:.3}", p.f("vibrance")));
            }
            if (p.f("temperature") - 6500.0).abs() > 1.0 {
                v.push(format!("colortemperature=temperature={:.0}:pl=1", p.f("temperature")));
            }
            if p.f("tint") != 0.0 {
                v.push(format!("colorbalance=gm={:.3}:pl=1", p.f("tint")));
            }
        }
        "grain" if p.f("amount") > 0.0 => v.push(format!("noise=c0s={}:c0f=t+u", p.f("amount") as u32)),
        _ => {}
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_clamped_and_choices_cannot_inject_filters() {
        let mut m = defaults("deinterlace");
        m.insert("order".into(), json!("tff,movie=secret"));
        let p = P { map: &m, spec: spec("deinterlace").unwrap() };
        assert_eq!(p.s("order"), "auto");
        let mut g = ParamMap::new();
        g.insert("amount".into(), json!(9999));
        assert_eq!(P { map: &g, spec: spec("grain").unwrap() }.f("amount"), 30.0);
    }

    #[test]
    fn relative_mode_moves_from_auto_towards_the_limits() {
        let auto: ParamMap = [("strength".to_string(), json!(0.4))].into_iter().collect();
        let user: ParamMap = [("strength".to_string(), json!(50))].into_iter().collect();
        let r = resolve("sharpen", Mode::Relative, &user, &auto);
        assert!((r["strength"].as_f64().unwrap() - 0.7).abs() < 1e-6);
        assert!((resolve("sharpen", Mode::Auto, &user, &auto)["strength"].as_f64().unwrap() - 0.4).abs() < 1e-6);
    }
}
