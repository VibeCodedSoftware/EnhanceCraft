//! Measures real frames, then reports likely problems. Classifications are heuristics
//! and say how sure they are; they are never presented as facts.
use crate::media::MediaInfo;
use crate::tools;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Analysis {
    pub frames_measured: usize,
    /// Average brightness, 0 to 255.
    pub brightness: f64,
    /// Share of sampled points that are very dark, 0 to 1.
    pub dark_share: f64,
    /// Estimated noise sigma in 8-bit steps.
    pub noise: f64,
    pub chroma_noise: f64,
    /// FFmpeg blockdetect: about 1 is clean.
    pub blocking: f64,
    /// FFmpeg blurdetect: higher is softer.
    pub blur: f64,
    /// Mean change between neighbouring frames, beyond noise.
    pub motion: f64,
    pub duplicate_share: f64,
    /// Share of frames that look interlaced, 0 to 1.
    pub interlaced: f64,
    /// tff | bff | none
    pub field_order: String,
    /// 0 is live action, 1 is animation.
    pub animation: f64,
    /// low | medium | high
    pub animation_confidence: String,
    pub saturation: f64,
    pub problems: Vec<Problem>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Problem {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// 1 minor, 2 clear, 3 severe
    pub severity: u8,
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}
fn mean(v: &[f64]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}
/// Noise sigma from the median Laplacian response, which ignores most real detail.
fn noise_sigma(p: &[u8], w: usize, h: usize) -> f64 {
    let mut hist = [0u32; 4096];
    let mut n = 0u32;
    for y in (1..h - 1).step_by(2) {
        for x in (1..w - 1).step_by(2) {
            let i = y * w + x;
            let g = |k: usize| p[k] as i32;
            let l = g(i - w - 1) - 2 * g(i - w) + g(i - w + 1) - 2 * g(i - 1) + 4 * g(i) - 2 * g(i + 1) + g(i + w - 1) - 2 * g(i + w) + g(i + w + 1);
            hist[l.unsigned_abs().min(4095) as usize] += 1;
            n += 1;
        }
    }
    let (mut c, mut v) = (0u32, 0usize);
    while c + hist[v] < n / 2 {
        c += hist[v];
        v += 1;
    }
    // Interpolate inside the bin: whole steps are too coarse for clean video.
    let frac = (n as f64 / 2.0 - c as f64) / hist[v].max(1) as f64;
    (v as f64 - 0.5 + frac).max(0.0) * 1.4826 / 6.0
}
/// (flat share, strong share of edges) after halving the size to suppress noise.
fn structure(p: &[u8], w: usize, h: usize) -> (f64, f64) {
    let at = |x: usize, y: usize| -> i32 {
        let i = y * 2 * w + x * 2;
        (p[i] as i32 + p[i + 1] as i32 + p[i + w] as i32 + p[i + w + 1] as i32) / 4
    };
    let (mut flat, mut edge, mut strong, mut n) = (0u32, 0u32, 0u32, 0u32);
    for y in (0..h / 2 - 1).step_by(2) {
        for x in (0..w / 2 - 1).step_by(2) {
            let c = at(x, y);
            let g = (at(x + 1, y) - c).abs().max((at(x, y + 1) - c).abs());
            n += 1;
            flat += (g <= 1) as u32;
            edge += (g >= 6) as u32;
            strong += (g >= 28) as u32;
        }
    }
    (flat as f64 / n.max(1) as f64, strong as f64 / edge.max(1) as f64)
}

pub fn analyze(m: &MediaInfo, cancel: &AtomicBool, mut progress: impl FnMut(f64)) -> Result<Analysis> {
    let (w, h) = (m.width as usize, m.height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let fb = w * h + 2 * cw * ch;
    let points = if m.duration < 3.0 { 1 } else { 6 };
    let (mut br, mut no, mut cn, mut bl, mut bu, mut mo, mut fl, mut st, mut sat) =
        (vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
    let (mut dark, mut dup, mut pairs, mut tff, mut bff, mut seen, mut frames) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for k in 0..points {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let t = if points == 1 { 0.0 } else { (m.duration - 1.0).max(0.0) * (k as f64 + 0.5) / points as f64 };
        let seek = format!("{t:.3}");
        let meta = tools::command(&tools::ffmpeg()?)
            .args(["-nostdin", "-v", "error", "-ss", &seek, "-i", &m.path, "-an", "-frames:v", "24", "-vf"])
            .args(["idet,format=yuv420p,blockdetect,blurdetect,metadata=print:file=-", "-f", "null", "-"])
            .output()?;
        for l in String::from_utf8_lossy(&meta.stdout).lines() {
            let Some((key, v)) = l.split_once('=') else { continue };
            match key {
                "lavfi.idet.multiple.current_frame" => match v {
                    "tff" => tff += 1,
                    "bff" => bff += 1,
                    _ => {}
                },
                // Counted separately, so frames the detector is unsure of weigh against it.
                "lavfi.idet.single.current_frame" => seen += 1,
                "lavfi.block" => bl.extend(v.parse::<f64>().ok().filter(|x| x.is_finite())),
                "lavfi.blur" => bu.extend(v.parse::<f64>().ok().filter(|x| x.is_finite())),
                _ => {}
            }
        }
        let raw = tools::command(&tools::ffmpeg()?)
            .args(["-nostdin", "-v", "error", "-ss", &seek, "-i", &m.path, "-an", "-frames:v", "6", "-vf"])
            .args(["scale=out_range=pc,format=yuv420p", "-f", "rawvideo", "-"])
            .output()?;
        let fr: Vec<&[u8]> = raw.stdout.chunks_exact(fb).collect();
        let mut local_dark = 0;
        for (i, f) in fr.iter().enumerate() {
            let y = &f[..w * h];
            let b = y.iter().step_by(13).map(|v| *v as f64).sum::<f64>() / y.len().div_ceil(13) as f64;
            br.push(b);
            local_dark += (b < 28.0) as usize;
            frames += 1;
            if i == 0 {
                no.push(noise_sigma(y, w, h));
                cn.push(noise_sigma(&f[w * h..w * h + cw * ch], cw, ch));
                let (a, s) = structure(y, w, h);
                // Near-black frames look flat whatever they show, so they cannot vote.
                if b > 30.0 {
                    fl.push(a);
                    st.push(s);
                }
                let c = &f[w * h..];
                sat.push(c.iter().step_by(7).map(|v| (*v as f64 - 128.0).abs()).sum::<f64>() / c.len().div_ceil(7) as f64);
            } else {
                let q = fr[i - 1];
                let d = y.iter().zip(q.iter()).step_by(11).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / y.len().div_ceil(11) as f64;
                pairs += 1;
                if *f == q { dup += 1 } else { mo.push(d) }
            }
        }
        dark += (!fr.is_empty() && local_dark * 2 > fr.len()) as usize;
        progress((k + 1) as f64 / points as f64);
    }
    if frames == 0 {
        bail!("no frames could be decoded, so the video can't be analysed. The file may be damaged.");
    }
    let noise = median(&mut no);
    let (tff, bff) = if can_be_interlaced(m) { (tff, bff) } else { (0, 0) };
    let (flat, strong) = (median(&mut fl), median(&mut st));
    // Illustration: large flat areas with few but hard edges.
    let animation = if fl.is_empty() { 0.0 } else { (((flat - 0.45) / 0.35).clamp(0.0, 1.0) * 0.5 + ((strong - 0.08) / 0.20).clamp(0.0, 1.0) * 0.5).clamp(0.0, 1.0) };
    let mut a = Analysis {
        frames_measured: frames,
        brightness: mean(&br),
        dark_share: dark as f64 / points as f64,
        noise,
        chroma_noise: median(&mut cn),
        blocking: median(&mut bl),
        blur: median(&mut bu),
        motion: (median(&mut mo) - noise * 1.13).max(0.0),
        duplicate_share: dup as f64 / pairs.max(1) as f64,
        interlaced: (tff + bff) as f64 / seen.max(tff + bff).max(1) as f64,
        field_order: if tff + bff == 0 { "none" } else if tff >= bff { "tff" } else { "bff" }.into(),
        animation,
        animation_confidence: if fl.len() < 2 { "low" } else if !(0.25..=0.75).contains(&animation) { "high" } else { "medium" }.into(),
        saturation: mean(&sat),
        problems: vec![],
    };
    a.problems = problems(m, &a);
    Ok(a)
}

/// Sharp moving patterns can fool the detector. Broadcast and tape fields have at least
/// 240 lines, so shorter frames cannot hold two, unless the file says it is interlaced.
fn can_be_interlaced(m: &MediaInfo) -> bool {
    m.height > 288 || ["tt", "bb", "tb", "bt"].contains(&m.field_order.as_str())
}

pub fn is_tape_like(m: &MediaInfo, a: &Analysis) -> bool {
    m.height <= 576 && m.height >= 200 && (a.interlaced > 0.3 || m.codec == "dvvideo") && a.animation < 0.6
}

fn problems(m: &MediaInfo, a: &Analysis) -> Vec<Problem> {
    let mut v = vec![];
    let mut add = |id: &str, severity: u8, title: &str, detail: String| v.push(Problem { id: id.into(), title: title.into(), detail, severity });
    if a.dark_share > 0.0 {
        add("dark", if a.dark_share > 0.5 { 3 } else { 2 }, "Very dark footage",
            format!("{:.0}% of sampled points are nearly black. Merging many frames can reveal detail that brightening alone would bury in noise.", a.dark_share * 100.0));
    }
    if a.interlaced > 0.3 {
        add("interlaced", if a.interlaced > 0.7 { 3 } else { 2 }, "Interlacing",
            format!("{:.0}% of frames show interlacing ({}).", a.interlaced * 100.0, if a.field_order == "bff" { "bottom field first" } else { "top field first" }));
    }
    if a.noise > 1.2 {
        add("noise", if a.noise > 4.0 { 3 } else if a.noise > 2.2 { 2 } else { 1 }, "Noise or grain",
            format!("Estimated noise is {:.1} of 255 brightness steps. Film grain measures the same way, so keep some if it belongs to the look.", a.noise));
    }
    if a.chroma_noise > 1.2 {
        add("chroma", 2, "Colour noise", format!("Estimated colour noise is {:.1} steps.", a.chroma_noise));
    }
    if a.blocking > 1.6 {
        add("blocking", if a.blocking > 3.0 { 3 } else { 2 }, "Compression blocks", format!("Block-edge strength is {:.1}; about 1 is clean.", a.blocking));
    }
    if a.blur > 7.0 && a.dark_share < 0.5 {
        add("soft", if a.blur > 11.0 { 2 } else { 1 }, "Soft picture", format!("The blur score is {:.1}; sharper video scores lower.", a.blur));
    }
    if m.height.min(m.width) < 700 {
        add("lowres", if m.height < 400 { 3 } else { 2 }, "Low resolution", format!("The stored picture is {}x{}.", m.width, m.height));
    }
    if a.duplicate_share > 0.08 {
        add("repeats", 1, "Repeated frames", format!("{:.0}% of sampled frames repeat the one before. They are kept so timing doesn't change.", a.duplicate_share * 100.0));
    }
    if m.variable_rate {
        add("vfr", 1, "Variable frame rate", format!("Output will be a constant {:.3} fps, kept in sync with the audio.", m.rate.fps()));
    }
    if is_tape_like(m, a) {
        add("tape", 2, "Possible tape or DV source", "The size and interlacing fit VHS, camcorder or DVD video. Check for colour bleed and torn lines along the bottom edge.".into());
    }
    if a.animation > 0.6 {
        add("animation", 1, "Looks illustrated", format!("Flat areas and hard edges suggest animation ({} confidence). Animation models are recommended.", a.animation_confidence));
    }
    v.sort_by_key(|p| std::cmp::Reverse(p.severity));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_progressive_video_cannot_be_interlaced() {
        let mut m = crate::pipeline::tests::media();
        m.field_order = "unknown".into();
        assert!(can_be_interlaced(&m), "480-line video can be");
        m.height = 240;
        assert!(!can_be_interlaced(&m));
        m.field_order = "tt".into();
        assert!(can_be_interlaced(&m), "an explicit flag wins");
    }

    #[test]
    fn noise_estimate_tracks_known_noise() {
        let (w, h) = (320, 240);
        let mut s = 12345u64;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % 10_000) as f64 / 10_000.0
        };
        let img: Vec<u8> = (0..w * h)
            .map(|_| {
                let g: f64 = (0..12).map(|_| rnd()).sum::<f64>() - 6.0;
                (120.0 + g * 5.0).round() as u8
            })
            .collect();
        let e = noise_sigma(&img, w, h);
        assert!((e - 5.0).abs() < 0.6, "{e}");
        assert!(noise_sigma(&vec![90u8; w * h], w, h) < 0.2);
    }
}
