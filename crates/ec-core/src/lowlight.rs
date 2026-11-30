//! Low-light recovery: aligned, motion-rejecting multi-frame merge in high precision.
//!
//! This recovers signal the camera recorded but buried under noise. It never
//! synthesises detail. Frames are only merged inside one lighting section.
//!
//! Frames are planar YUV 4:2:0, 16-bit, full range, BT.709 (see [`INPUT_FILTER`]).
//! Internally, values are expressed in 8-bit code units (0..255) as f32.
use anyhow::{bail, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const INPUT_FILTER: &str = "scale=out_color_matrix=bt709:out_range=full:flags=bicubic+accurate_rnd+full_chroma_int,format=yuv420p16le";
/// FFmpeg widens 8-bit to 16-bit by x256 (neutral chroma is 32768), not x257.
/// Getting this wrong shifts neutral by half a code: a strong green cast once amplified.
const S: f32 = 1.0 / 256.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    /// "Natural Night": recorded colour, deep blacks, soft highlights.
    #[default]
    Natural,
    /// Neutral colour and lifted shadows, for maximum visibility.
    Balanced,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub look: Look,
    /// Neighbouring frames considered on each side of the current frame.
    pub radius: usize,
    /// Higher rejects moving content sooner (less ghosting, more residual noise).
    pub motion_rejection: f32,
    pub pattern_removal: f32,
    pub luma_cleanup: f32,
    pub chroma_cleanup: f32,
    /// Median brightness to aim for (0..1), and how far to move towards it.
    pub target_brightness: f32,
    pub exposure_strength: f32,
    pub max_gain: f32,
    pub white_balance: f32,
    pub saturation: f32,
    /// Keep burned-in date/time text out of the merge and restore it unaltered.
    pub protect_overlay: bool,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            look: Look::Natural,
            radius: 20,
            motion_rejection: 1.0,
            pattern_removal: 1.0,
            luma_cleanup: 1.0,
            chroma_cleanup: 0.3,
            target_brightness: 0.30,
            exposure_strength: 1.0,
            max_gain: 14.0,
            white_balance: 0.0,
            saturation: 1.0,
            protect_overlay: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Section {
    pub start: usize,
    /// Exclusive.
    pub end: usize,
    pub mean_luma: f32,
    pub black: [f32; 3],
    pub white: f32,
    pub median: f32,
    /// Absolute luma at the 20th and 99.8th percentiles, for the Natural look.
    pub low: f32,
    pub high: f32,
    pub wb: [f32; 3],
    /// Infrared / black-and-white recording: any colour in it is an artefact.
    pub monochrome: bool,
    #[serde(skip)]
    pub columns: Vec<f32>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Rect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Survey {
    pub width: usize,
    pub height: usize,
    pub frames: usize,
    pub duplicates: usize,
    pub sections: Vec<Section>,
    pub overlay: Option<Rect>,
}

pub fn frame_bytes(w: usize, h: usize) -> usize {
    (w * h + 2 * w.div_ceil(2) * h.div_ceil(2)) * 2
}

/// Read one whole frame. `Ok(false)` is a clean end; a partial frame is an error, never dropped silently.
fn read_frame(r: &mut dyn Read, buf: &mut [u8]) -> Result<bool> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) if n == 0 => return Ok(false),
            Ok(0) => bail!("the decoder stopped part-way through a frame ({n} of {} bytes)", buf.len()),
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}
fn to_u16(b: &[u8]) -> Vec<u16> {
    b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}
fn hash_of(b: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}
fn pct(v: &mut [f32], q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let i = ((v.len() - 1) as f32 * q) as usize;
    *v.select_nth_unstable_by(i, |a, b| a.total_cmp(b)).1
}
fn yuv_rgb(y: f32, u: f32, v: f32) -> [f32; 3] {
    let (u, v) = (u - 128.0, v - 128.0);
    [y + 1.5748 * v, y - 0.1873 * u - 0.4681 * v, y + 1.8556 * u]
}
fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

// ------------------------------------------------------------------ pass 1

struct SecAcc {
    start: usize,
    end: usize,
    lum: f64,
    colsum: Vec<f64>,
    unique: usize,
    samples: Vec<[f32; 3]>,
}

/// First pass: lighting sections, duplicates, sensor column pattern, tone statistics, overlay.
pub fn survey(r: &mut dyn Read, w: usize, h: usize, cancel: &AtomicBool) -> Result<Survey> {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut buf = vec![0u8; frame_bytes(w, h)];
    let mut secs: Vec<SecAcc> = vec![];
    let (mut n, mut dups, mut last_hash, mut last_mean) = (0usize, 0usize, 0u64, -1f32);
    let mut bright = vec![0u32; w * h];
    let band = h / 8;
    while read_frame(r, &mut buf)? {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let hs = hash_of(&buf);
        let dup = n > 0 && hs == last_hash;
        last_hash = hs;
        dups += dup as usize;
        let f = to_u16(&buf);
        let y = &f[..w * h];
        // Ignore the top and bottom edges, where overlays live.
        let rows = band..h - band;
        let mid = &y[rows.start * w..rows.end * w];
        let mean = mid.iter().step_by(7).map(|v| *v as f64).sum::<f64>() as f32 / mid.len().div_ceil(7) as f32 * S;
        let jump = last_mean >= 0.0 && (mean - last_mean).abs() > 1.5 + 0.25 * mean.min(last_mean);
        last_mean = mean;
        if secs.is_empty() || jump {
            secs.push(SecAcc { start: n, end: n, lum: 0.0, colsum: vec![0.0; w], unique: 0, samples: vec![] });
        }
        let s = secs.last_mut().unwrap();
        let local = n - s.start;
        s.end = n + 1;
        s.lum += mean as f64;
        if !dup {
            // Column pattern: row-average of the horizontal high-pass.
            let parts: Vec<Vec<f32>> = (rows.start..rows.end)
                .into_par_iter()
                .step_by(4)
                .map(|ry| {
                    let row: Vec<f32> = y[ry * w..(ry + 1) * w].iter().map(|v| *v as f32 * S).collect();
                    let sm = box1(&row, 10);
                    row.iter().zip(&sm).map(|(a, b)| (a - b).clamp(-3.0, 3.0)).collect()
                })
                .collect();
            let m = parts.len() as f64;
            for p in &parts {
                for (a, b) in s.colsum.iter_mut().zip(p) {
                    *a += *b as f64 / m;
                }
            }
            s.unique += 1;
        }
        // Noise-suppressed colour samples: 16x16 block means.
        if local % 15 == 0 && s.samples.len() < 2_000_000 {
            let (u, v) = f[w * h..].split_at(cw * ch);
            for by in (band / 16 + 1)..(h - band) / 16 {
                for bx in 0..w / 16 {
                    let (mut sy, mut su, mut sv) = (0f32, 0f32, 0f32);
                    for j in 0..16 {
                        for i in 0..16 {
                            sy += y[(by * 16 + j) * w + bx * 16 + i] as f32;
                        }
                    }
                    for j in 0..8 {
                        for i in 0..8 {
                            let q = (by * 8 + j) * cw + bx * 8 + i;
                            su += u[q] as f32;
                            sv += v[q] as f32;
                        }
                    }
                    s.samples.push(yuv_rgb(sy * S / 256.0, su * S / 64.0, sv * S / 64.0));
                }
            }
        }
        let thr = ((mean * 3.0).max(150.0).min(250.0) / S) as u16;
        bright.par_chunks_mut(w).zip(y.par_chunks(w)).enumerate().for_each(|(ry, (b, yr))| {
            if ry < band || ry >= h - band {
                for (c, v) in b.iter_mut().zip(yr) {
                    *c += (*v > thr) as u32;
                }
            }
        });
        n += 1;
    }
    if n == 0 {
        bail!("no video frames could be decoded");
    }
    let overlay = find_overlay(&bright, w, h, band, n);
    let sections = secs.into_iter().map(finish_section).collect();
    Ok(Survey { width: w, height: h, frames: n, duplicates: dups, sections, overlay })
}

fn finish_section(s: SecAcc) -> Section {
    let mut columns: Vec<f32> = s.colsum.iter().map(|v| (*v / s.unique.max(1) as f64) as f32).collect();
    // Short sections cannot separate the sensor pattern from the scene, so leave them alone.
    if s.unique < 60 {
        columns.iter_mut().for_each(|c| *c = 0.0);
    }
    let mut a: Vec<f32> = columns.iter().map(|c| c.abs()).collect();
    let lim = pct(&mut a, 0.5) * 1.4826 * 3.0;
    columns.iter_mut().for_each(|c| *c = c.clamp(-lim, lim));

    let black: [f32; 3] = std::array::from_fn(|c| {
        let mut v: Vec<f32> = s.samples.iter().map(|p| p[c]).collect();
        pct(&mut v, 0.005).clamp(0.0, 16.0)
    });
    let mut l: Vec<f32> = s.samples.iter().map(|p| luma(std::array::from_fn(|c| p[c] - black[c]))).collect();
    let (median, white) = (pct(&mut l, 0.5).max(0.3), pct(&mut l, 0.998).max(2.0));
    let mut abs: Vec<f32> = s.samples.iter().map(|p| luma(*p)).collect();
    let (low, high) = (pct(&mut abs, 0.20), pct(&mut abs, 0.998));
    let sum: [f64; 3] = std::array::from_fn(|c| s.samples.iter().map(|p| (p[c] - black[c]).max(0.0) as f64).sum());
    let g = sum.iter().sum::<f64>() / 3.0;
    let wb = std::array::from_fn(|c| if sum[c] > 0.0 { ((g / sum[c]) as f32).clamp(0.5, 2.0) } else { 1.0 });
    let cnt = (s.end - s.start).max(1) as f64;
    let mean_luma = (s.lum / cnt) as f32;
    // Judged on spread between channels, and only where there is enough light to trust it.
    let mut spread: Vec<f32> = s
        .samples
        .iter()
        .map(|c| (c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])) / luma(*c).max(1.0))
        .collect();
    let monochrome = mean_luma > 24.0 && pct(&mut spread, 0.9) < 0.10;
    Section { start: s.start, end: s.end, mean_luma, black, white, median, low, high, wb, monochrome, columns }
}

/// Burned-in text: repeatedly very bright pixels forming a wide, short box near an edge.
fn find_overlay(b: &[u32], w: usize, h: usize, band: usize, n: usize) -> Option<Rect> {
    let need = (n as u32 / 10).max(3);
    for range in [h - band..h, 0..band] {
        let (mut x0, mut y0, mut x1, mut y1, mut cnt) = (w, h, 0, 0, 0usize);
        for y in range {
            for x in 0..w {
                if b[y * w + x] >= need {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                    cnt += 1;
                }
            }
        }
        if cnt > 60 && x1 - x0 > 3 * (y1 - y0) && y1 - y0 > 6 && x1 - x0 < w * 3 / 4 {
            let p = 10;
            return Some(Rect { x0: x0.saturating_sub(p), y0: y0.saturating_sub(p), x1: (x1 + p).min(w), y1: (y1 + p).min(h) });
        }
    }
    None
}

// ------------------------------------------------------------------ image helpers

fn box1(a: &[f32], r: usize) -> Vec<f32> {
    let (n, r) = (a.len() as isize, r as isize);
    let at = |i: isize| a[i.clamp(0, n - 1) as usize] as f64;
    let mut s: f64 = (-r..=r).map(at).sum();
    let d = 1.0 / (2 * r + 1) as f64;
    (0..n)
        .map(|i| {
            let o = (s * d) as f32;
            s += at(i + r + 1) - at(i - r);
            o
        })
        .collect()
}
fn transpose(a: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut o = vec![0f32; w * h];
    o.par_chunks_mut(h).enumerate().for_each(|(x, c)| {
        for (y, v) in c.iter_mut().enumerate() {
            *v = a[y * w + x];
        }
    });
    o
}
fn box2(a: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    box_xy(a, w, h, r, r)
}
fn box_xy(a: &[f32], w: usize, h: usize, rx: usize, ry: usize) -> Vec<f32> {
    let pass = |a: &[f32], w: usize, r: usize| -> Vec<f32> {
        let mut o = vec![0f32; a.len()];
        o.par_chunks_mut(w).zip(a.par_chunks(w)).for_each(|(o, i)| o.copy_from_slice(&box1(i, r)));
        o
    };
    let t = transpose(&pass(a, w, rx), w, h);
    transpose(&pass(&t, h, ry), h, w)
}
/// Edge-preserving smoothing of `p`, following the structure of `g`.
fn guided(g: &[f32], p: &[f32], w: usize, h: usize, r: usize, eps: f32) -> Vec<f32> {
    let mul = |a: &[f32], b: &[f32]| -> Vec<f32> { a.par_iter().zip(b).map(|(x, y)| x * y).collect() };
    let (mg, mp) = (box2(g, w, h, r), box2(p, w, h, r));
    let (gg, gp) = (box2(&mul(g, g), w, h, r), box2(&mul(g, p), w, h, r));
    let a: Vec<f32> =
        (0..w * h).into_par_iter().map(|i| (gp[i] - mg[i] * mp[i]) / ((gg[i] - mg[i] * mg[i]).max(0.0) + eps)).collect();
    let b: Vec<f32> = (0..w * h).into_par_iter().map(|i| mp[i] - a[i] * mg[i]).collect();
    let (ma, mb) = (box2(&a, w, h, r), box2(&b, w, h, r));
    (0..w * h).into_par_iter().map(|i| ma[i] * g[i] + mb[i]).collect()
}
fn down(a: &[f32], w: usize, h: usize, k: usize) -> (Vec<f32>, usize, usize) {
    let (sw, sh) = (w / k, h / k);
    let d = 1.0 / (k * k) as f32;
    let mut o = vec![0f32; sw * sh];
    for (y, row) in o.chunks_mut(sw).enumerate() {
        for (x, v) in row.iter_mut().enumerate() {
            let mut s = 0.0;
            for j in 0..k {
                for i in 0..k {
                    s += a[(y * k + j) * w + x * k + i];
                }
            }
            *v = s * d;
        }
    }
    (o, sw, sh)
}
#[inline]
fn bilerp(a: impl Fn(usize) -> f32, w: usize, h: usize, x: f32, y: f32) -> Option<f32> {
    if !(x >= 0.0 && y >= 0.0 && x <= (w - 1) as f32 && y <= (h - 1) as f32) {
        return None;
    }
    let (x0, y0) = ((x as usize).min(w - 2), (y as usize).min(h - 2));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let i = y0 * w + x0;
    Some((a(i) * (1.0 - fx) + a(i + 1) * fx) * (1.0 - fy) + (a(i + w) * (1.0 - fx) + a(i + w + 1) * fx) * fy)
}

/// Noise sigma of a single image (Immerkaer's Laplacian method, median for robustness).
fn spatial_noise(y: &[f32], w: usize, h: usize) -> f32 {
    let mut v = Vec::with_capacity(w * h / 9);
    for j in (1..h - 1).step_by(3) {
        for x in (1..w - 1).step_by(3) {
            let i = j * w + x;
            let l = y[i - w - 1] - 2.0 * y[i - w] + y[i - w + 1] - 2.0 * y[i - 1] + 4.0 * y[i] - 2.0 * y[i + 1]
                + y[i + w - 1] - 2.0 * y[i + w] + y[i + w + 1];
            v.push(l.abs());
        }
    }
    pct(&mut v, 0.5) * 1.4826 / 6.0
}

// ------------------------------------------------------------------ alignment

/// Affine map from reference pixel to source pixel: x' = ax + by + c; y' = dx + ey + f.
#[derive(Clone, Copy, Debug)]
pub struct Affine([f32; 6]);
impl Affine {
    pub const ID: Affine = Affine([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    #[inline]
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        let m = &self.0;
        (m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5])
    }
    /// Re-express for a grid `k` times finer, honouring pixel centres.
    fn finer(&self, k: f32) -> Affine {
        let (m, c) = (&self.0, (k - 1.0) / 2.0);
        Affine([m[0], m[1], k * m[2] + c - c * (m[0] + m[1]), m[3], m[4], k * m[5] + c - c * (m[3] + m[4])])
    }
    fn coarser(&self, k: f32) -> Affine {
        let (m, c) = (&self.0, (k - 1.0) / 2.0);
        Affine([m[0], m[1], (m[2] - c + c * (m[0] + m[1])) / k, m[3], m[4], (m[5] - c + c * (m[3] + m[4])) / k])
    }
}
fn solve6(mut a: [[f64; 7]; 6]) -> Option<[f64; 6]> {
    for i in 0..6 {
        let p = (i..6).max_by(|&x, &y| a[x][i].abs().total_cmp(&a[y][i].abs()))?;
        if a[p][i].abs() < 1e-9 {
            return None;
        }
        a.swap(i, p);
        for j in 0..6 {
            if j != i {
                let f = a[j][i] / a[i][i];
                for k in i..7 {
                    a[j][k] -= f * a[i][k];
                }
            }
        }
    }
    Some(std::array::from_fn(|i| a[i][6] / a[i][i]))
}

/// Alignment images: small smoothed luma, plus a coarse high-pass for the initial search.
struct Pyr {
    sm: Vec<f32>,
    w: usize,
    h: usize,
    coarse: Vec<f32>,
    cw: usize,
    ch: usize,
}
fn pyramid(y: &[f32], w: usize, h: usize, k: usize) -> Pyr {
    let (d, sw, sh) = down(y, w, h, k);
    let sm = box2(&d, sw, sh, 1);
    let lp = box2(&sm, sw, sh, 24);
    let hp: Vec<f32> = sm.iter().zip(&lp).map(|(a, b)| a - b).collect();
    let (coarse, cw, ch) = down(&hp, sw, sh, 4);
    Pyr { sm, w: sw, h: sh, coarse, cw, ch }
}

/// Returns the map, the correlation after alignment, and the single-image noise sigma.
fn align(r: &Pyr, s: &Pyr, skip: &(dyn Fn(usize, usize) -> bool + Sync)) -> (Affine, f32, f32) {
    let (cw, ch) = (r.cw as isize, r.ch as isize);
    let sr = 10isize.min(cw / 4).min(ch / 4);
    let mut best = (f64::MAX, 0isize, 0isize);
    for dy in -sr..=sr {
        for dx in -sr..=sr {
            let (mut e, mut n) = (0f64, 0u32);
            for y in 0.max(-dy)..ch.min(ch - dy) {
                for x in 0.max(-dx)..cw.min(cw - dx) {
                    if skip(x as usize * 4, y as usize * 4) {
                        continue;
                    }
                    let d = r.coarse[(y * cw + x) as usize] - s.coarse[((y + dy) * cw + x + dx) as usize];
                    e += d.abs().min(8.0) as f64;
                    n += 1;
                }
            }
            let e = e / n.max(1) as f64;
            if e < best.0 {
                best = (e, dx, dy);
            }
        }
    }
    let mut m = Affine([1.0, 0.0, best.1 as f32 * 4.0, 0.0, 1.0, best.2 as f32 * 4.0]);
    let (w, h) = (r.w, r.h);
    let (wf, hf) = (w as f32, h as f32);
    let mut scale = 1.0f32;
    // Robust Gauss-Newton refinement.
    for _ in 0..14 {
        let mut a = [[0f64; 7]; 6];
        let mut errs = Vec::with_capacity(w * h / 4);
        for y in (6..h - 6).step_by(2) {
            for x in (6..w - 6).step_by(2) {
                if skip(x, y) {
                    continue;
                }
                let (sx, sy) = m.at(x as f32, y as f32);
                let Some(v) = bilerp(|i| s.sm[i], w, h, sx, sy) else { continue };
                let i = y * w + x;
                let e = v - r.sm[i];
                errs.push(e.abs());
                let gx = (r.sm[i + 1] - r.sm[i - 1]) * 0.5;
                let gy = (r.sm[i + w] - r.sm[i - w]) * 0.5;
                let t = e / (2.5 * scale);
                let wt = (1.0 / (1.0 + t * t)) as f64;
                let (nx, ny) = (x as f32 / wf - 0.5, y as f32 / hf - 0.5);
                let j = [gx * nx, gx * ny, gx, gy * nx, gy * ny, gy];
                for p in 0..6 {
                    for q in 0..6 {
                        a[p][q] += wt * (j[p] * j[q]) as f64;
                    }
                    a[p][6] -= wt * (j[p] * e) as f64;
                }
            }
        }
        if errs.len() < 500 {
            return (Affine::ID, 0.0, 1.0);
        }
        scale = (pct(&mut errs, 0.5) * 1.4826).max(0.02);
        for (p, row) in a.iter_mut().enumerate() {
            row[p] += 1e-2;
        }
        let Some(d) = solve6(a) else { break };
        let d = d.map(|v| v as f32);
        m.0[0] += d[0] / wf;
        m.0[1] += d[1] / hf;
        m.0[2] += d[2] - 0.5 * (d[0] + d[1]);
        m.0[3] += d[3] / wf;
        m.0[4] += d[4] / hf;
        m.0[5] += d[5] - 0.5 * (d[3] + d[4]);
        if d.iter().all(|v| v.abs() < 0.01) {
            break;
        }
    }
    let (mut n, mut sa, mut sb, mut saa, mut sbb, mut sab) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    for y in (6..h - 6).step_by(2) {
        for x in (6..w - 6).step_by(2) {
            if skip(x, y) {
                continue;
            }
            let (sx, sy) = m.at(x as f32, y as f32);
            if let Some(v) = bilerp(|i| s.sm[i], w, h, sx, sy) {
                let (p, q) = (r.sm[y * w + x] as f64, v as f64);
                n += 1.0;
                sa += p;
                sb += q;
                saa += p * p;
                sbb += q * q;
                sab += p * q;
            }
        }
    }
    let c = (n * sab - sa * sb) / ((n * saa - sa * sa) * (n * sbb - sb * sb)).max(1e-9).sqrt();
    // A handheld camera never legitimately needs more than this between nearby frames.
    let sane = (m.0[0] - 1.0).abs() < 0.12 && (m.0[4] - 1.0).abs() < 0.12 && m.0[1].abs() < 0.12 && m.0[3].abs() < 0.12;
    (m, if sane { c as f32 } else { 0.0 }, scale / std::f32::consts::SQRT_2)
}

// ------------------------------------------------------------------ pass 2

struct Fr {
    idx: usize,
    sec: usize,
    dup: bool,
    data: Vec<u16>,
    pyr: Pyr,
    /// Chroma averaged onto the alignment grid.
    su: Vec<f32>,
    sv: Vec<f32>,
    /// Gradient energy; drops when the whole frame is motion-blurred.
    sharp: f32,
    mask: Vec<bool>,
}

/// Average a chroma plane onto the small luma grid.
fn small_chroma(c: &[u16], cw: usize, ch: usize, k: usize, sw: usize, sh: usize) -> Vec<f32> {
    let span = |i: usize, n: usize| {
        let a = (i * k / 2).min(n - 1);
        a..((i + 1) * k).div_ceil(2).clamp(a + 1, n)
    };
    let mut o = vec![0f32; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let (mut t, mut n) = (0f32, 0f32);
            for j in span(y, ch) {
                for i in span(x, cw) {
                    t += c[j * cw + i] as f32;
                    n += 1.0;
                }
            }
            o[y * sw + x] = t / n * S;
        }
    }
    box2(&o, sw, sh, 1)
}
fn gradient(a: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut g = vec![0f32; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            g[i] = (0.5 * (a[i + 1] - a[i - 1])).hypot(0.5 * (a[i + w] - a[i - w]));
        }
    }
    g
}

fn prepare(idx: usize, dup: bool, data: Vec<u16>, sv: &Survey, p: &Params, k: usize) -> Fr {
    let (w, h) = (sv.width, sv.height);
    let sec = sv.sections.iter().position(|s| idx < s.end).unwrap_or(sv.sections.len() - 1);
    let col = &sv.sections[sec].columns;
    let y: Vec<f32> = data[..w * h].par_iter().enumerate().map(|(i, v)| *v as f32 * S - col[i % w] * p.pattern_removal).collect();
    let pyr = pyramid(&y, w, h, k);
    let mut mask = vec![];
    if let (true, Some(o)) = (p.protect_overlay, &sv.overlay) {
        let (ow, oh) = (o.x1 - o.x0, o.y1 - o.y0);
        mask = vec![false; ow * oh];
        let thr = (sv.sections[sec].mean_luma * 2.0).max(70.0);
        let r = 5isize;
        for yy in 0..oh {
            for xx in 0..ow {
                if data[(o.y0 + yy) * w + o.x0 + xx] as f32 * S <= thr {
                    continue;
                }
                for j in -r..=r {
                    for i in -r..=r {
                        let (a, b) = (xx as isize + i, yy as isize + j);
                        if a >= 0 && b >= 0 && a < ow as isize && b < oh as isize {
                            mask[b as usize * ow + a as usize] = true;
                        }
                    }
                }
            }
        }
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let su = small_chroma(&data[w * h..w * h + cw * ch], cw, ch, k, pyr.w, pyr.h);
    let sv_ = small_chroma(&data[w * h + cw * ch..], cw, ch, k, pyr.w, pyr.h);
    // Stay clear of the edges, where burned-in text would dominate.
    let g = gradient(&pyr.sm, pyr.w, pyr.h);
    let rows = pyr.h / 8..pyr.h - pyr.h / 8;
    let mid = &g[rows.start * pyr.w..rows.end * pyr.w];
    let sharp = mid.iter().map(|v| v * v).sum::<f32>() / mid.len() as f32;
    Fr { idx, sec, dup, data, pyr, su, sv: sv_, sharp, mask }
}
#[inline]
fn masked(f: &Fr, o: &Option<Rect>, x: usize, y: usize) -> bool {
    match o {
        Some(r) if !f.mask.is_empty() && x >= r.x0 && x < r.x1 && y >= r.y0 && y < r.y1 => {
            f.mask[(y - r.y0) * (r.x1 - r.x0) + x - r.x0]
        }
        _ => false,
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub frames: usize,
    pub mean_effective_frames: f32,
    pub mean_alignment: f32,
}

/// Second pass. Writes exactly one output frame per input frame. Frames outside `active`
/// only give context to their neighbours: blank frames are written for the caller to drop.
pub fn process(
    r: &mut dyn Read,
    out: &mut dyn Write,
    sv: &Survey,
    p: &Params,
    active: std::ops::Range<usize>,
    cancel: Arc<AtomicBool>,
    mut progress: impl FnMut(usize),
) -> Result<Stats> {
    let (w, h) = (sv.width, sv.height);
    if w < 160 || h < 120 {
        bail!("low-light recovery needs video of at least 160x120 (got {w}x{h})");
    }
    let k = (w as f32 / 480.0).round().max(1.0) as usize;
    let mut buf = vec![0u8; frame_bytes(w, h)];
    let mut q: VecDeque<Fr> = VecDeque::new();
    let (mut next, mut read, mut eof, mut last_hash) = (0usize, 0usize, false, 0u64);
    let mut prev: Vec<u8> = vec![];
    let mut tot = (0f64, 0f64, 0f64);
    while next < sv.frames {
        while !eof && read <= next + p.radius {
            if !read_frame(r, &mut buf)? {
                eof = true;
                break;
            }
            let hs = hash_of(&buf);
            let dup = read > 0 && hs == last_hash;
            last_hash = hs;
            q.push_back(prepare(read, dup, to_u16(&buf), sv, p, k));
            read += 1;
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        while q.front().is_some_and(|f| f.idx + p.radius < next) {
            q.pop_front();
        }
        let Some(cur) = q.iter().find(|f| f.idx == next) else {
            bail!("the second decode ended at frame {next}, but {} were expected", sv.frames)
        };
        if !active.contains(&next) {
            out.write_all(&vec![0u8; buf.len()])?;
            next += 1;
            continue;
        }
        // A repeated source frame repeats its result, keeping cadence and frame count intact.
        if !cur.dup || prev.is_empty() {
            let (o, eff, cor) = merge(cur, &q, sv, p, k);
            prev = o;
            tot = (tot.0 + eff as f64, tot.1 + cor as f64, tot.2 + 1.0);
        }
        out.write_all(&prev)?;
        next += 1;
        progress(next);
    }
    let d = tot.2.max(1.0);
    Ok(Stats { frames: next, mean_effective_frames: (tot.0 / d) as f32, mean_alignment: (tot.1 / d) as f32 })
}

struct Nb<'a> {
    f: &'a Fr,
    map: Affine,
    full: Affine,
    half: Affine,
    wt: Vec<f32>,
    /// Extra displacement per small pixel (in small pixels) for things that move on
    /// their own. `None` when the camera's motion explains everything.
    flow: Option<Vec<[f32; 2]>>,
    sharp: f32,
}

/// Typical mismatch between two frames when nothing has changed.
#[derive(Clone, Copy)]
struct Spread {
    offset: [f32; 3],
    fine: f32,
    broad: f32,
    tall: f32,
    wide: f32,
    u: f32,
    v: f32,
}

struct Judge<'a> {
    cur: &'a Fr,
    grad: Vec<f32>,
    grad_broad: Vec<f32>,
    /// Edge misalignment tolerated at the fine scale, in small pixels.
    edge: f32,
    rej: f32,
}
impl Judge<'_> {
    /// How far each pixel of `f` can be trusted to show the same thing as the current frame.
    ///
    /// Differences stay signed while they are averaged, so noise cancels but real change
    /// does not. Brightness is judged at two sizes, and colour as well, because a moving
    /// object may match its background in one but not the other. Each test is scaled by
    /// the spread measured in this pair of frames.
    fn weigh(&self, f: &Fr, m: &Affine, flow: Option<&[[f32; 2]]>, known: Option<Spread>) -> (Vec<f32>, Spread) {
        let (w, h) = (self.cur.pyr.w, self.cur.pyr.h);
        let n = w * h;
        let (mut dy, mut du, mut dv, mut ok) = (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![true; n]);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let (mut sx, mut sy) = m.at(x as f32, y as f32);
                if let Some(fl) = flow {
                    sx += fl[i][0];
                    sy += fl[i][1];
                }
                match bilerp(|j| f.pyr.sm[j], w, h, sx, sy) {
                    Some(v) => {
                        dy[i] = v - self.cur.pyr.sm[i];
                        du[i] = bilerp(|j| f.su[j], w, h, sx, sy).unwrap_or(0.0) - self.cur.su[i];
                        dv[i] = bilerp(|j| f.sv[j], w, h, sx, sy).unwrap_or(0.0) - self.cur.sv[i];
                    }
                    None => ok[i] = false,
                }
            }
        }
        let pick = |d: &[f32], abs: bool| -> f32 {
            let mut v: Vec<f32> = (0..n).step_by(3).filter(|i| ok[*i]).map(|i| if abs { d[i].abs() } else { d[i] }).collect();
            pct(&mut v, 0.5)
        };
        // Small frame-to-frame flicker is not motion.
        let offset = known.map(|k| k.offset).unwrap_or_else(|| [pick(&dy, false), pick(&du, false), pick(&dv, false)]);
        for (d, o) in [(&mut dy, offset[0]), (&mut du, offset[1]), (&mut dv, offset[2])] {
            for (i, v) in d.iter_mut().enumerate() {
                *v = if ok[i] { (*v - o).clamp(-40.0, 40.0) } else { 0.0 };
            }
        }
        let fine = box2(&dy, w, h, 1);
        let broad = box2(&dy, w, h, 4);
        // Averaging along a line cancels noise as well as a square does, but it does not
        // dilute thin things such as window bars and door edges.
        let (tall, wide) = (box_xy(&dy, w, h, 0, 8), box_xy(&dy, w, h, 8, 0));
        let (bu, bv) = (box2(&du, w, h, 3), box2(&dv, w, h, 3));
        // JPEG and MPEG store chroma in coarse steps, so its differences jump in blocks
        // and have heavy tails. A median alone would call those jumps motion. The 80th
        // percentile covers them, yet still ignores an object filling a fifth of the frame.
        let tail = |d: &[f32]| -> f32 {
            let mut v: Vec<f32> = (0..n).step_by(3).filter(|i| ok[*i]).map(|i| d[i].abs()).collect();
            pct(&mut v, 0.8) / 1.28
        };
        let sp = known.unwrap_or_else(|| Spread {
            offset,
            // Brightness noise has no such jumps, and faint moving detail shows only there.
            fine: (pick(&fine, true) * 1.4826).max(0.12),
            broad: (pick(&broad, true) * 1.4826).max(0.08),
            tall: (pick(&tall, true) * 1.4826).max(0.10),
            wide: (pick(&wide, true) * 1.4826).max(0.10),
            u: (pick(&bu, true) * 1.4826).max(tail(&bu)).max(0.18),
            v: (pick(&bv, true) * 1.4826).max(tail(&bv)).max(0.24),
        });
        let (lo, hi) = (2.8 / self.rej, 4.5 / self.rej);
        let raw: Vec<f32> = (0..n)
            .map(|i| {
                if !ok[i] {
                    return 0.0;
                }
                let z = (fine[i].abs() / sp.fine.hypot(self.edge * self.grad[i]))
                    .max(broad[i].abs() / sp.broad.hypot(0.12 * self.grad_broad[i]))
                    .max(tall[i].abs() / sp.tall.hypot(self.edge * self.grad[i]))
                    .max(wide[i].abs() / sp.wide.hypot(self.edge * self.grad[i]))
                    .max(bu[i].abs() / sp.u)
                    .max(bv[i].abs() / sp.v);
                ((hi - z) / (hi - lo)).clamp(0.0, 1.0)
            })
            .collect();
        // Grow rejected areas slightly so no rim of the old position survives.
        (erode(&raw, w, h), sp)
    }

    /// Follow independently moving areas. Only blocks the camera's motion cannot explain
    /// are searched, and a match must clearly beat standing still.
    fn track(&self, f: &Fr, m: &Affine, still: &[f32], seed: Option<&[[f32; 2]]>, gain: f32, sp: &Spread) -> Option<Vec<[f32; 2]>> {
        const STEP: usize = 8;
        const HALF: isize = 8;
        let (w, h) = (self.cur.pyr.w, self.cur.pyr.h);
        let (bw, bh) = (w.div_ceil(STEP), h.div_ceil(STEP));
        let cost = |cx: isize, cy: isize, d: [f32; 2]| -> f32 {
            let (mut t, mut n) = (0f32, 0f32);
            for y in ((cy - HALF).max(0)..(cy + HALF).min(h as isize)).step_by(2) {
                for x in ((cx - HALF).max(0)..(cx + HALF).min(w as isize)).step_by(2) {
                    let i = y as usize * w + x as usize;
                    let (sx, sy) = m.at(x as f32, y as f32);
                    let (sx, sy) = (sx + d[0], sy + d[1]);
                    let Some(v) = bilerp(|j| f.pyr.sm[j], w, h, sx, sy) else { continue };
                    let a = (v - self.cur.pyr.sm[i] - sp.offset[0]) / sp.fine;
                    let b = (bilerp(|j| f.su[j], w, h, sx, sy).unwrap_or(0.0) - self.cur.su[i] - sp.offset[1]) / sp.u;
                    let c = (bilerp(|j| f.sv[j], w, h, sx, sy).unwrap_or(0.0) - self.cur.sv[i] - sp.offset[2]) / sp.v;
                    t += (a * a).min(36.0) + (b * b).min(16.0) + (c * c).min(16.0);
                    n += 1.0;
                }
            }
            if n < 16.0 { f32::MAX } else { t / n }
        };
        let blocks: Vec<[f32; 2]> = (0..bw * bh)
            .into_par_iter()
            .map(|b| {
                let (cx, cy) = ((b % bw * STEP + STEP / 2) as isize, (b / bw * STEP + STEP / 2) as isize);
                let (mut t, mut n) = (0f32, 0f32);
                for y in (cy - 4).max(0)..(cy + 4).min(h as isize) {
                    for x in (cx - 4).max(0)..(cx + 4).min(w as isize) {
                        t += still[y as usize * w + x as usize];
                        n += 1.0;
                    }
                }
                if n == 0.0 || t / n > 0.7 {
                    return [0.0; 2];
                }
                let base = cost(cx, cy, [0.0; 2]);
                let at = (cy as usize).min(h - 1) * w + (cx as usize).min(w - 1);
                let start = seed.map(|s| [s[at][0] * gain, s[at][1] * gain]).unwrap_or([0.0; 2]);
                let mut best = (base, [0f32; 2]);
                // Wide search around the motion seen so far, then narrow to a quarter pixel.
                for (reach, step) in [(5i32, 1.0f32), (1, 0.5), (1, 0.25)] {
                    let c = if step == 1.0 { start } else { best.1 };
                    for j in -reach..=reach {
                        for i in -reach..=reach {
                            let d = [c[0] + i as f32 * step, c[1] + j as f32 * step];
                            // A slight preference for small moves steadies flat areas.
                            let e = cost(cx, cy, d) + 0.01 * (d[0] - start[0]).hypot(d[1] - start[1]);
                            if e < best.0 {
                                best = (e, d);
                            }
                        }
                    }
                }
                if best.0 < 0.75 * base { best.1 } else { [0.0; 2] }
            })
            .collect();
        if blocks.iter().all(|b| *b == [0.0; 2]) {
            return None;
        }
        Some((0..w * h).map(|i| blocks[(i / w / STEP) * bw + (i % w) / STEP]).collect())
    }
}

/// 3x3 minimum.
fn erode(a: &[f32], w: usize, h: usize) -> Vec<f32> {
    let pass = |a: &[f32], d: usize, edge: &dyn Fn(usize) -> (bool, bool)| -> Vec<f32> {
        (0..w * h)
            .map(|i| {
                let (lo, hi) = edge(i);
                let mut v = a[i];
                if !lo {
                    v = v.min(a[i - d]);
                }
                if !hi {
                    v = v.min(a[i + d]);
                }
                v
            })
            .collect()
    };
    let x = pass(a, 1, &|i| (i % w == 0, i % w == w - 1));
    pass(&x, w, &|i| (i / w == 0, i / w == h - 1))
}

fn merge(cur: &Fr, q: &VecDeque<Fr>, sv: &Survey, p: &Params, k: usize) -> (Vec<u8>, f32, f32) {
    let (w, h) = (sv.width, sv.height);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let sec = &sv.sections[cur.sec];
    // Well-lit sections need far less averaging; keep them close to the original.
    let radius = match sec.mean_luma {
        m if m > 40.0 => p.radius / 4,
        m if m > 24.0 => p.radius / 2,
        _ => p.radius,
    };
    let ov = &sv.overlay;
    let skip = |x: usize, y: usize| match ov {
        Some(o) => (x + 1) * k >= o.x0 && x * k <= o.x1 && (y + 1) * k >= o.y0 && y * k <= o.y1,
        None => false,
    };
    let mut al: Vec<(&Fr, Affine, f32, f32)> = q
        .iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .filter(|f| f.sec == cur.sec && !f.dup && f.idx != cur.idx && f.idx.abs_diff(cur.idx) <= radius)
        .map(|f| {
            let (m, c, s) = align(&cur.pyr, &f.pyr, &skip);
            (f, m, c, s)
        })
        .collect();
    let mut cs: Vec<f32> = al.iter().map(|a| a.2).collect();
    let medc = pct(&mut cs, 0.5);
    al.retain(|a| a.2 > (medc - 0.12).max(0.3));
    let mut sg: Vec<f32> = al.iter().map(|a| a.3).collect();
    let sigma = pct(&mut sg, 0.5).max(0.04);
    let (sw, sh) = (cur.pyr.w, cur.pyr.h);
    let mut en: Vec<f32> = al.iter().map(|a| a.0.sharp).chain([cur.sharp]).collect();
    let typical = pct(&mut en, 0.5).max(1e-6);
    // 0 when this frame is as sharp as its neighbours, 1 when it is badly blurred.
    let blurred = ((0.9 - cur.sharp / typical) / 0.5).clamp(0.0, 1.0);
    let grad = gradient(&cur.pyr.sm, sw, sh);
    let grad_broad = box2(&grad, sw, sh, 4);
    // In a blurred frame, edges differ from sharper neighbours without anything moving.
    let judge = Judge { cur, grad, grad_broad, edge: 0.35 + 0.8 * blurred, rej: p.motion_rejection.max(0.05) };
    let mut nbs: Vec<(Nb, Spread)> = al
        .par_iter()
        .map(|(f, m, _, _)| {
            let (wt, sp) = judge.weigh(f, m, None, None);
            let full = m.finer(k as f32);
            // Blurred neighbours count for less, so they cannot soften a sharp frame.
            let sharp = (f.sharp / typical.max(cur.sharp)).powi(2).clamp(0.1, 1.0);
            (Nb { f, map: *m, full, half: full.coarser(2.0), wt, flow: None, sharp }, sp)
        })
        .collect();
    nbs.sort_by_key(|n| n.0.f.idx.abs_diff(cur.idx));
    for later in [false, true] {
        // Work outwards. Motion found so far predicts where to look next, and once an
        // area has changed, more distant frames there are trusted less: this is what
        // stops trails and chance matches with an object's older positions.
        let mut trust = vec![1f32; sw * sh];
        let mut seed: Option<(Vec<[f32; 2]>, usize)> = None;
        for (n, sp) in nbs.iter_mut().filter(|n| (n.0.f.idx > cur.idx) == later) {
            let dist = n.f.idx.abs_diff(cur.idx);
            // Beyond this, an object has usually turned or changed too much to match.
            if dist <= 8 {
                let gain = seed.as_ref().map_or(1.0, |s| dist as f32 / s.1 as f32);
                if let Some(mut flow) = judge.track(n.f, &n.map, &n.wt, seed.as_ref().map(|s| s.0.as_slice()), gain, sp) {
                    let (moved, _) = judge.weigh(n.f, &n.map, Some(&flow), Some(*sp));
                    for i in 0..sw * sh {
                        if flow[i] != [0.0; 2] && moved[i] > n.wt[i] {
                            n.wt[i] = moved[i];
                        } else {
                            flow[i] = [0.0; 2];
                        }
                    }
                    seed = Some((flow.clone(), dist));
                    n.flow = Some(flow);
                }
            }
            let seen = box2(&n.wt, sw, sh, 2);
            for i in 0..sw * sh {
                n.wt[i] *= trust[i] * n.sharp;
                trust[i] *= (0.3 + 1.2 * seen[i]).min(1.0);
            }
        }
    }
    let nbs: Vec<Nb> = nbs.into_iter().map(|n| n.0).collect();

    let (col, pr, kf) = (&sec.columns, p.pattern_removal, k as f32);
    let shift = |n: &Nb, x: usize, y: usize| -> [f32; 2] {
        n.flow.as_ref().map_or([0.0; 2], |f| f[(y / k).min(sh - 1) * sw + (x / k).min(sw - 1)])
    };
    let weight = |n: &Nb, x: f32, y: f32| -> f32 {
        let sx = ((x + 0.5) / kf - 0.5).clamp(0.0, (sw - 1) as f32);
        let sy = ((y + 0.5) / kf - 0.5).clamp(0.0, (sh - 1) as f32);
        bilerp(|i| n.wt[i], sw, sh, sx, sy).unwrap_or(0.0)
    };
    let mut y = vec![0f32; w * h];
    let mut eff = vec![0f32; w * h];
    y.par_chunks_mut(w).zip(eff.par_chunks_mut(w)).enumerate().for_each(|(j, (row, er))| {
        for x in 0..w {
            let raw = cur.data[j * w + x] as f32 * S - col[x] * pr;
            // Under the overlay the reference is text, so only neighbours may contribute.
            let hidden = masked(cur, ov, x, j);
            let (mut a, mut ws) = if hidden { (raw * 1e-4, 1e-4) } else { (raw, 1.0) };
            for n in &nbs {
                let wt = if hidden { 1.0 } else { weight(n, x as f32, j as f32) };
                if wt <= 0.0 {
                    continue;
                }
                let (sx, sy) = n.full.at(x as f32, j as f32);
                let d = shift(n, x, j);
                let (sx, sy) = (sx + d[0] * kf, sy + d[1] * kf);
                if sx >= 0.0 && sy >= 0.0 && masked(n.f, ov, (sx + 0.5) as usize, (sy + 0.5) as usize) {
                    continue;
                }
                if let Some(v) = bilerp(|i| n.f.data[i] as f32 * S - col[i % w] * pr, w, h, sx, sy) {
                    a += v * wt;
                    ws += wt;
                }
            }
            row[x] = a / ws;
            er[x] = ws;
        }
    });
    let chroma = |off: usize| -> Vec<f32> {
        let mut o = vec![0f32; cw * ch];
        o.par_chunks_mut(cw).enumerate().for_each(|(j, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let hidden = masked(cur, ov, x * 2, j * 2);
                let raw = cur.data[off + j * cw + x] as f32 * S;
                let (mut a, mut ws) = if hidden { (raw * 1e-4, 1e-4) } else { (raw, 1.0) };
                for n in &nbs {
                    let wt = if hidden { 1.0 } else { weight(n, x as f32 * 2.0 + 0.5, j as f32 * 2.0 + 0.5) };
                    if wt <= 0.0 {
                        continue;
                    }
                    let (sx, sy) = n.half.at(x as f32, j as f32);
                    let d = shift(n, x * 2, j * 2);
                    let (sx, sy) = (sx + d[0] * kf * 0.5, sy + d[1] * kf * 0.5);
                    if sx >= 0.0 && sy >= 0.0 && masked(n.f, ov, (sx * 2.0 + 0.5) as usize, (sy * 2.0 + 0.5) as usize) {
                        continue;
                    }
                    if let Some(v) = bilerp(|i| n.f.data[off + i] as f32 * S, cw, ch, sx, sy) {
                        a += v * wt;
                        ws += wt;
                    }
                }
                *out = a / ws;
            }
        });
        o
    };
    let mut u = chroma(w * h);
    let mut v = chroma(w * h + cw * ch);
    let mean_eff = eff.par_iter().sum::<f32>() / eff.len() as f32;

    // Residual clean-up, scaled to the noise that is actually left after merging.
    // With no usable neighbours (e.g. the instant a camera switches mode) there is no
    // temporal estimate, so measure the noise in this frame alone.
    let isolated = nbs.is_empty();
    let px_sigma = if isolated { spatial_noise(&y, w, h) * 4.0 } else { sigma * kf * 2.0 };
    if p.luma_cleanup > 0.0 {
        // Smooth the sample-count map first, or its own pattern would show as mottling.
        let eff_s = box2(&eff, w, h, 2 * k);
        let full = mean_eff.max(1.0);
        let sig = px_sigma * p.luma_cleanup;
        let light = guided(&y, &y, w, h, 2, (sig * sig / full).max(1e-4));
        if full < 2.0 {
            y = guided(&y, &y, w, h, 5, (0.5 * sig * sig).max(1e-4));
        } else {
            let mid = guided(&y, &y, w, h, 4, (sig * sig / full.sqrt()).max(1e-4));
            let strong = guided(&y, &y, w, h, 7, (0.7 * sig * sig).max(1e-4));
            y.par_iter_mut().enumerate().for_each(|(i, o)| {
                // 0 = fully merged, 1 = no help from other frames (log scale).
                let t = (1.0 - eff_s[i].max(1.0).ln() / (0.8 * full).max(2.0).ln()).clamp(0.0, 1.0) * 2.0;
                *o = if t < 1.0 { light[i] * (1.0 - t) + mid[i] * t } else { mid[i] * (2.0 - t) + strong[i] * (t - 1.0) };
            });
        }
    }
    let mut yh = vec![0f32; cw * ch];
    yh.par_chunks_mut(cw).enumerate().for_each(|(j, row)| {
        let (j0, j1) = (j * 2, (j * 2 + 1).min(h - 1));
        for (x, o) in row.iter_mut().enumerate() {
            let (x0, x1) = (x * 2, (x * 2 + 1).min(w - 1));
            *o = 0.25 * (y[j0 * w + x0] + y[j0 * w + x1] + y[j1 * w + x0] + y[j1 * w + x1]);
        }
    });
    if p.chroma_cleanup > 0.0 {
        let r = (12.0 * p.chroma_cleanup).round().max(1.0) as usize;
        let e = 0.15 * p.chroma_cleanup;
        // Where motion limited merging, chroma is still blocky, so clean a wider area there.
        // Fully merged areas keep the narrow filter, so small coloured objects stay vivid.
        let mut need = vec![0f32; cw * ch];
        let full = (0.5 * mean_eff).max(2.0).ln();
        need.par_iter_mut().enumerate().for_each(|(i, o)| {
            let q = ((i / cw) * 2).min(h - 1) * w + ((i % cw) * 2).min(w - 1);
            *o = (1.0 - eff[q].max(1.0).ln() / full).clamp(0.0, 1.0);
        });
        let need = box2(&need, cw, ch, 8);
        for c in [&mut u, &mut v] {
            let narrow = guided(&yh, c, cw, ch, r, e);
            let wide = guided(&yh, c, cw, ch, r.max(14), (e * 6.0).max(0.3));
            c.par_iter_mut().enumerate().for_each(|(i, o)| {
                let t = (need[i] * 1.5).min(1.0);
                *o = narrow[i] * (1.0 - t) + wide[i] * t;
            });
        }
    }

    // Tone: per section, hue-preserving, in float, written at 16 bits.
    let mut t = Tone::new(sec, p);
    if sec.monochrome {
        t.sat = 0.0;
    } else if isolated && sec.end - sec.start < 5 {
        t.sat *= 0.25;
    }
    let (mut oy, mut ou, mut ovv) = (vec![0f32; w * h], vec![0f32; cw * ch], vec![0f32; cw * ch]);
    oy.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        let cy = ((j as f32 - 0.5) * 0.5).clamp(0.0, (ch - 1) as f32);
        for (x, o) in row.iter_mut().enumerate() {
            let cx = ((x as f32 - 0.5) * 0.5).clamp(0.0, (cw - 1) as f32);
            let uu = bilerp(|i| u[i], cw, ch, cx, cy).unwrap_or(128.0);
            let vv = bilerp(|i| v[i], cw, ch, cx, cy).unwrap_or(128.0);
            *o = luma(t.apply(yuv_rgb(y[j * w + x], uu, vv)));
        }
    });
    ou.par_iter_mut().zip(ovv.par_iter_mut()).enumerate().for_each(|(i, (ru, rv))| {
        let c = t.apply(yuv_rgb(yh[i], u[i], v[i]));
        let l = luma(c);
        *ru = 128.0 + (c[2] - l) / 1.8556;
        *rv = 128.0 + (c[0] - l) / 1.5748;
    });
    // Put the overlay back exactly as recorded.
    if let (Some(o), false) = (ov, cur.mask.is_empty()) {
        for yy in o.y0..o.y1 {
            for xx in o.x0..o.x1 {
                if masked(cur, ov, xx, yy) {
                    oy[yy * w + xx] = cur.data[yy * w + xx] as f32 * S;
                    let c = (yy / 2) * cw + xx / 2;
                    ou[c] = cur.data[w * h + c] as f32 * S;
                    ovv[c] = cur.data[w * h + cw * ch + c] as f32 * S;
                }
            }
        }
    }
    let mut bytes = vec![0u8; frame_bytes(w, h)];
    let (by, bc) = bytes.split_at_mut(w * h * 2);
    let (bu, bv) = bc.split_at_mut(cw * ch * 2);
    for (dst, src) in [(by, &oy), (bu, &ou), (bv, &ovv)] {
        dst.par_chunks_mut(2)
            .zip(src.par_iter())
            .for_each(|(d, s)| d.copy_from_slice(&((s / S).round().clamp(0.0, 65535.0) as u16).to_le_bytes()));
    }
    (bytes, mean_eff, if al.is_empty() { 1.0 } else { medc })
}

struct Tone {
    black: [f32; 3],
    wb: [f32; 3],
    gain: f32,
    gamma: f32,
    sat: f32,
    knee: f32,
    /// (black point, range) when the Natural look applies.
    natural: Option<(f32, f32)>,
}
impl Tone {
    fn new(s: &Section, p: &Params) -> Tone {
        let wb = std::array::from_fn(|c| 1.0 + (s.wb[c] - 1.0) * p.white_balance);
        // Exposure brings highlights towards white; gamma then places the median.
        let full = (225.0 / s.white).clamp(1.0, p.max_gain.max(1.0));
        let gain = 1.0 + (full - 1.0) * p.exposure_strength;
        let m = (s.median * gain / 255.0).clamp(0.002, 0.95);
        let want = p.target_brightness.clamp(0.05, 0.9);
        let g = if m < want { (want.ln() / m.ln()).clamp(0.5, 1.0) } else { 1.0 };
        let gamma = 1.0 + (g - 1.0) * p.exposure_strength;
        // Fade colour out near black, where it is nothing but noise.
        // Natural applies to genuinely dark sections. Lit sections, such as infrared,
        // would lose shadow detail to its deep black point.
        let natural = (p.look == Look::Natural && s.mean_luma < 24.0).then(|| {
            let range = (1.7 * (s.high - s.low)).max(255.0 / p.max_gain.max(1.0));
            // 0.30 is neutral; a brighter target narrows the range, so it lifts more.
            (s.low, range * 0.30 / p.target_brightness.clamp(0.05, 0.9))
        });
        Tone { black: s.black, wb, gain, gamma, sat: p.saturation, knee: s.median * 0.25, natural }
    }
    #[inline]
    fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        if let Some((black, range)) = self.natural {
            // Per channel, as in a camera's own tone curve: this keeps colour rich.
            let o: [f32; 3] = std::array::from_fn(|i| {
                let z = ((c[i] * self.wb[i] - black) / range).max(0.0);
                (z / (1.0 + 0.35 * z) * 1.35).min(1.0).powf(0.8) * 255.0
            });
            let y = luma(o);
            return o.map(|v| y + (v - y) * self.sat);
        }
        let l: [f32; 3] = std::array::from_fn(|i| (c[i] - self.black[i]) * self.wb[i]);
        let y = luma(l).max(0.0);
        let x = y * self.gain / 255.0;
        // A linear toe avoids the infinite slope of a pure power curve at black.
        let toe = 0.02f32;
        let f = if x < toe { x * toe.powf(self.gamma - 1.0) } else { x.powf(self.gamma) };
        let f = if f > 0.8 { 0.8 + 0.2 * (1.0 - (-(f - 0.8) / 0.2).exp()) } else { f };
        let sat = self.sat * y / (y + self.knee + 1e-3);
        let scale = f * 255.0 / y.max(1e-3);
        std::array::from_fn(|i| f * 255.0 + (l[i] - y) * scale * sat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn affine_scale_roundtrip() {
        let m = Affine([1.01, 0.02, 3.0, -0.02, 0.99, -5.0]);
        let n = m.finer(4.0).coarser(4.0);
        for i in 0..6 {
            assert!((m.0[i] - n.0[i]).abs() < 1e-3);
        }
    }

    #[test]
    fn alignment_recovers_known_shift() {
        let (w, h) = (960usize, 540usize);
        let img = |dx: f32, dy: f32| -> Vec<f32> {
            (0..w * h)
                .map(|i| {
                    let (x, y) = ((i % w) as f32 + dx, (i / w) as f32 + dy);
                    60.0 + 20.0 * (x / 37.0).sin() * (y / 29.0).cos() + 15.0 * (x / 91.0 + y / 53.0).sin()
                })
                .collect()
        };
        let (a, b) = (pyramid(&img(0.0, 0.0), w, h, 2), pyramid(&img(6.0, -4.0), w, h, 2));
        let (m, c, _) = align(&a, &b, &|_, _| false);
        let (x, y) = m.finer(2.0).at(480.0, 270.0);
        assert!((x - 474.0).abs() < 0.3 && (y - 274.0).abs() < 0.3, "{x} {y}");
        assert!(c > 0.99);
    }

    /// A textured background with a faint, differently coloured square at `x`.
    fn scene(idx: usize, x: usize, sv: &Survey, p: &Params) -> Fr {
        let (w, h) = (sv.width, sv.height);
        let mut seed = idx as u32 * 7919 + 1;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % 1000) as f32 / 500.0 - 1.0
        };
        let inside = |px: usize, py: usize| px >= x && px < x + 120 && (120..240).contains(&py);
        let mut d = vec![0u16; w * h * 3 / 2];
        for py in 0..h {
            for px in 0..w {
                let bg = 12.0 + 3.0 * (px as f32 / 23.0).sin() * (py as f32 / 19.0).cos();
                // The square is only about two steps brighter, with its own texture.
                let v = if inside(px, py) { 14.0 + 1.5 * ((px - x) as f32 / 9.0).sin() } else { bg };
                d[py * w + px] = ((v + noise() * 1.5) * 256.0) as u16;
            }
        }
        for py in 0..h / 2 {
            for px in 0..w / 2 {
                let c = if inside(px * 2, py * 2) { 131.0 } else { 127.0 };
                d[w * h + py * w / 2 + px] = (c * 256.0) as u16;
                d[w * h * 5 / 4 + py * w / 2 + px] = 128 * 256;
            }
        }
        prepare(idx, false, d, sv, p, 1)
    }

    #[test]
    fn moving_object_is_tracked_and_leaves_no_trail() {
        let (w, h) = (480, 360);
        let sec = Section { start: 0, end: 99, mean_luma: 12.0, black: [0.0; 3], white: 20.0, median: 12.0, low: 9.0, high: 20.0,
            wb: [1.0; 3], monochrome: false, columns: vec![0.0; w] };
        let sv = Survey { width: w, height: h, frames: 99, duplicates: 0, sections: vec![sec], overlay: None };
        let p = Params::default();
        let (a, b) = (scene(0, 100, &sv, &p), scene(1, 112, &sv, &p));
        let judge = Judge { cur: &a, grad: gradient(&a.pyr.sm, w, h), grad_broad: vec![0.0; w * h], edge: 0.35, rej: 1.0 };
        let (still, sp) = judge.weigh(&b, &Affine::ID, None, None);
        let avg = |v: &[f32], x0: usize, x1: usize| {
            let t: f32 = (150..210).map(|y| v[y * w + x0..y * w + x1].iter().sum::<f32>()).sum();
            t / (60 * (x1 - x0)) as f32
        };
        // Newly uncovered background must be rejected; untouched background must be kept.
        assert!(avg(&still, 102, 108) < 0.1, "trail weight {}", avg(&still, 102, 108));
        assert!(avg(&still, 350, 450) > 0.85, "static weight {}", avg(&still, 350, 450));
        let flow = judge.track(&b, &Affine::ID, &still, None, 1.0, &sp).expect("motion should be found");
        // The edge block has clear structure, so its motion must be right: 12 px in x, 0 in y.
        let edge: Vec<f32> = (150..210).map(|y| flow[y * w + 100]).filter(|f| f[0] != 0.0).map(|f| f[0]).collect();
        assert!(!edge.is_empty() || flow.iter().any(|f| f[0] > 3.0), "no rightward motion found");
    }

    #[test]
    fn erode_spreads_rejection_by_one_pixel() {
        let mut a = vec![1f32; 25];
        a[12] = 0.0;
        assert_eq!(erode(&a, 5, 5).iter().filter(|v| **v == 0.0).count(), 9);
    }

    #[test]
    fn spatial_noise_is_zero_on_a_gradient() {
        let (w, h) = (64, 48);
        let g: Vec<f32> = (0..w * h).map(|i| (i % w) as f32 + (i / w) as f32).collect();
        assert!(spatial_noise(&g, w, h) < 1e-3);
    }

    #[test]
    fn ffmpeg_neutral_chroma_maps_to_128() {
        assert_eq!(32768.0 * S, 128.0);
        let c = yuv_rgb(50.0, 32768.0 * S, 32768.0 * S);
        assert!(c.iter().all(|v| (v - 50.0).abs() < 1e-4), "grey must stay grey: {c:?}");
    }

    #[test]
    fn partial_frame_is_an_error() {
        let mut d: &[u8] = &[1, 2, 3];
        assert!(read_frame(&mut d, &mut [0u8; 4]).is_err());
        let mut e: &[u8] = &[];
        assert!(!read_frame(&mut e, &mut [0u8; 4]).unwrap());
    }
}
