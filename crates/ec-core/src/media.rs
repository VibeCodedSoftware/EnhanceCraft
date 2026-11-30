//! Media inspection through ffprobe.
use crate::tools;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Exact frame rate. Never stored as a float: 29.97 is 30000/1001.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    pub num: u64,
    pub den: u64,
}
impl Rate {
    pub fn new(num: u64, den: u64) -> Rate {
        fn gcd(a: u64, b: u64) -> u64 {
            if b == 0 { a } else { gcd(b, a % b) }
        }
        let g = gcd(num, den).max(1);
        Rate { num: num / g, den: den / g }
    }
    pub fn parse(s: &str) -> Option<Rate> {
        let (a, b) = s.split_once('/').unwrap_or((s, "1"));
        let (a, b) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (a > 0 && b > 0).then(|| Rate::new(a, b))
    }
    pub fn fps(&self) -> f64 {
        self.num as f64 / self.den as f64
    }
    pub fn times(&self, k: u64) -> Rate {
        Rate::new(self.num * k, self.den)
    }
    pub fn arg(&self) -> String {
        format!("{}/{}", self.num, self.den)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioStream {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaInfo {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub container: String,
    pub duration: f64,
    pub codec: String,
    /// Stored size, after any rotation flag has been applied.
    pub width: u32,
    pub height: u32,
    /// Sample aspect ratio (pixel shape); 1.0 for square pixels.
    pub sar: f64,
    pub rotation: i32,
    pub rate: Rate,
    pub variable_rate: bool,
    pub frames: u64,
    pub bitrate: u64,
    pub pix_fmt: String,
    pub bit_depth: u32,
    pub color_matrix: String,
    pub color_transfer: String,
    pub color_range: String,
    pub hdr: bool,
    pub field_order: String,
    pub audio: Vec<AudioStream>,
    /// Seconds by which video starts after the earliest stream.
    pub video_offset: f64,
}

impl MediaInfo {
    /// Width once pixels are made square.
    pub fn display_width(&self) -> f64 {
        self.width as f64 * self.sar
    }
    /// Matrix to assume when decoding. Untagged HD is BT.709; untagged SD is BT.601.
    pub fn input_matrix(&self) -> &'static str {
        match self.color_matrix.as_str() {
            "bt709" => "bt709",
            "bt2020nc" | "bt2020c" => "bt2020",
            "bt470bg" | "smpte170m" => "bt601",
            _ if self.height >= 720 => "bt709",
            _ => "bt601",
        }
    }
}

pub fn probe(path: &str) -> Result<MediaInfo> {
    let meta = std::fs::metadata(path).with_context(|| format!("cannot open {path}"))?;
    if !meta.is_file() || meta.len() == 0 {
        bail!("{path} is empty or is not a file");
    }
    let out = tools::command(&tools::ffprobe()?)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", path])
        .output()?;
    if !out.status.success() {
        bail!("this file could not be read as video: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let j: Value = serde_json::from_slice(&out.stdout)?;
    parse(path, meta.len(), &j)
}

fn parse(path: &str, size: u64, j: &Value) -> Result<MediaInfo> {
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let f = |v: &Value, k: &str| v[k].as_str().and_then(|x| x.parse::<f64>().ok());
    let streams = j["streams"].as_array().cloned().unwrap_or_default();
    let v = streams
        .iter()
        .find(|x| x["codec_type"] == "video" && x["disposition"]["attached_pic"] != 1)
        .context("there is no video stream in this file")?;
    let rate_r = Rate::parse(&s(v, "r_frame_rate"));
    let rate_a = Rate::parse(&s(v, "avg_frame_rate"));
    let (rate, variable) = match (rate_r, rate_a) {
        (Some(r), Some(a)) => {
            let rel = (r.fps() - a.fps()).abs() / a.fps();
            // r_frame_rate can be a meaningless timebase (e.g. 90000) on variable-rate files.
            if rel < 0.005 { (r, false) } else if r.fps() <= 240.0 && r.fps() > a.fps() { (r, true) } else { (a, true) }
        }
        (Some(r), None) | (None, Some(r)) => (r, false),
        _ => bail!("the frame rate could not be determined"),
    };
    let rotation = v["side_data_list"]
        .as_array()
        .and_then(|l| l.iter().find_map(|d| d["rotation"].as_i64()))
        .unwrap_or(0) as i32;
    let (mut w, mut h) = (v["width"].as_u64().unwrap_or(0) as u32, v["height"].as_u64().unwrap_or(0) as u32);
    if w < 16 || h < 16 {
        bail!("the video size is invalid ({w}x{h})");
    }
    let mut sar = s(v, "sample_aspect_ratio")
        .split_once(':')
        .and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?))
        .filter(|x| x.is_finite() && *x > 0.1 && *x < 10.0)
        .unwrap_or(1.0);
    if rotation.rem_euclid(180) == 90 {
        std::mem::swap(&mut w, &mut h);
        sar = 1.0 / sar;
    }
    let fmt = &j["format"];
    let duration = f(v, "duration").or_else(|| f(fmt, "duration")).unwrap_or(0.0);
    if duration <= 0.0 {
        bail!("the duration is unknown; the file may be truncated or damaged");
    }
    let pix = s(v, "pix_fmt");
    let bit_depth = if pix.contains("16") { 16 } else if pix.contains("12") { 12 } else if pix.contains("10") { 10 } else { 8 };
    let transfer = s(v, "color_transfer");
    let starts: Vec<f64> = streams.iter().filter_map(|x| f(x, "start_time")).collect();
    let first = starts.iter().cloned().fold(f64::INFINITY, f64::min);
    let vs = f(v, "start_time").unwrap_or(0.0);
    Ok(MediaInfo {
        path: path.into(),
        name: std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into()).unwrap_or_default(),
        size_bytes: size,
        container: s(fmt, "format_name"),
        duration,
        codec: s(v, "codec_name"),
        width: w,
        height: h,
        sar,
        rotation,
        frames: f(v, "nb_frames").map(|n| n as u64).unwrap_or((duration * rate.fps()).round() as u64),
        rate,
        variable_rate: variable,
        bitrate: f(v, "bit_rate").or_else(|| f(fmt, "bit_rate")).unwrap_or(0.0) as u64,
        bit_depth,
        pix_fmt: pix,
        color_matrix: s(v, "color_space"),
        hdr: transfer == "smpte2084" || transfer == "arib-std-b67",
        color_transfer: transfer,
        color_range: s(v, "color_range"),
        field_order: s(v, "field_order"),
        audio: streams
            .iter()
            .filter(|x| x["codec_type"] == "audio")
            .map(|a| AudioStream {
                codec: s(a, "codec_name"),
                sample_rate: f(a, "sample_rate").unwrap_or(0.0) as u32,
                channels: a["channels"].as_u64().unwrap_or(0) as u32,
            })
            .collect(),
        video_offset: if first.is_finite() { (vs - first).max(0.0) } else { 0.0 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rates_stay_exact() {
        assert_eq!(Rate::parse("30000/1001").unwrap().times(2), Rate::new(60000, 1001));
        assert!(Rate::parse("0/0").is_none());
    }

    #[test]
    fn ntsc_dvd_keeps_its_pixel_shape() {
        let j = json!({"format":{"duration":"10","format_name":"mpeg"},"streams":[{"codec_type":"video","codec_name":"mpeg2video",
            "width":720,"height":480,"sample_aspect_ratio":"8:9","r_frame_rate":"30000/1001","avg_frame_rate":"30000/1001","pix_fmt":"yuv420p"}]});
        let m = parse("x", 1, &j).unwrap();
        assert!((m.display_width() - 640.0).abs() < 0.01);
        assert_eq!(m.input_matrix(), "bt601");
        assert!(!m.variable_rate);
    }

    #[test]
    fn variable_rate_and_rotation_are_detected() {
        let j = json!({"format":{"duration":"10"},"streams":[{"codec_type":"video","width":1920,"height":1080,"r_frame_rate":"90000/1",
            "avg_frame_rate":"28/1","pix_fmt":"yuv420p","side_data_list":[{"rotation":-90}]}]});
        let m = parse("x", 1, &j).unwrap();
        assert!(m.variable_rate && m.rate == Rate::new(28, 1));
        assert_eq!((m.width, m.height), (1080, 1920));
    }
}
