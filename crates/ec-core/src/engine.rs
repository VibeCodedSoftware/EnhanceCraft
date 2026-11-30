//! Job execution: low-light preparation, checkpointed AI segments, encoding, verification.
use crate::lowlight as ll;
use crate::media::{self, MediaInfo, Rate};
use crate::models::{self, AiJob, Model};
use crate::pipeline::{self, Level, Output, Pipeline, Stage};
use crate::stages::{self, Engine, P};
use crate::{hardware, tools};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Ctl {
    pub cancel: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
}
impl Ctl {
    fn check(&self) -> Result<()> {
        while self.pause.load(Relaxed) && !self.cancel.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(150));
        }
        if self.cancel.load(Relaxed) {
            bail!("cancelled");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub enum Event {
    Progress { phase: String, model: String, done: f64, total: f64 },
    Log(String),
}
type Emit<'a> = &'a (dyn Fn(Event) + Sync);

pub struct Job<'a> {
    pub media: &'a MediaInfo,
    pub pipeline: &'a Pipeline,
    pub dest: &'a Path,
    /// Private folder for this job. Kept after a failure so the job can resume.
    pub work: &'a Path,
    pub gpu: Option<u32>,
    /// 0 lets engines choose.
    pub tile: u32,
    /// Source frames per checkpoint.
    pub chunk: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Outcome {
    pub path: PathBuf,
    pub frames: u64,
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    pub seconds: f64,
    pub notes: Vec<String>,
}

// ------------------------------------------------------------------ child processes

/// Owns a child and kills it if dropped, so an error can never leave one running.
struct Proc {
    child: Child,
    err: Arc<Mutex<String>>,
    reader: Option<std::thread::JoinHandle<()>>,
    suspended: bool,
}
impl Proc {
    fn start(c: &mut Command) -> Result<Proc> {
        let name = c.get_program().to_string_lossy().to_string();
        let mut child = c.stderr(Stdio::piped()).spawn().with_context(|| format!("could not start {name}"))?;
        tools::kill_with_parent(&child);
        let err = Arc::new(Mutex::new(String::new()));
        let (pipe, sink) = (child.stderr.take().context("stderr")?, err.clone());
        // Drained continuously: a full pipe would stall the child forever.
        let reader = std::thread::spawn(move || {
            let mut r = BufReader::new(pipe);
            let mut b = vec![];
            while matches!(r.read_until(b'\n', &mut b), Ok(n) if n > 0) {
                let line = String::from_utf8_lossy(&b).trim().to_string();
                b.clear();
                // Engines print bare percentages; they are not worth keeping.
                if line.is_empty() || (line.ends_with('%') && line.len() < 10) {
                    continue;
                }
                let mut s = sink.lock().unwrap();
                s.push_str(&line);
                s.push('\n');
                if s.len() > 16_000 {
                    let mut cut = s.len() - 8_000;
                    while !s.is_char_boundary(cut) {
                        cut += 1;
                    }
                    *s = s[cut..].to_string();
                }
            }
        });
        Ok(Proc { child, err, reader: Some(reader), suspended: false })
    }
    /// Wait while honouring pause and cancel. `tick` runs a few times a second.
    fn wait(&mut self, ctl: &Ctl, mut tick: impl FnMut()) -> Result<(bool, String)> {
        loop {
            if let Some(s) = self.child.try_wait()? {
                if let Some(r) = self.reader.take() {
                    let _ = r.join();
                }
                return Ok((s.success(), self.err.lock().unwrap().clone()));
            }
            if ctl.cancel.load(Relaxed) {
                bail!("cancelled");
            }
            let want = ctl.pause.load(Relaxed);
            if want != self.suspended {
                tools::set_suspended(&self.child, want);
                self.suspended = want;
            }
            if !want {
                tick();
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    fn finish(mut self, what: &str, ctl: &Ctl) -> Result<()> {
        let (ok, err) = self.wait(ctl, || {})?;
        if !ok {
            bail!("{what} failed: {}", tail(&err));
        }
        Ok(())
    }
}
impl Drop for Proc {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
fn tail(s: &str) -> String {
    let l: Vec<&str> = s.lines().collect();
    if l.is_empty() {
        return "no details were reported".into();
    }
    l[l.len().saturating_sub(6)..].join(" | ")
}
fn ff() -> Result<Command> {
    let mut c = tools::command(&tools::ffmpeg()?);
    c.args(["-hide_banner", "-nostdin", "-v", "error", "-y"]);
    Ok(c)
}
fn ff_run(c: &mut Command, what: &str, ctl: &Ctl) -> Result<()> {
    Proc::start(c)?.finish(what, ctl)
}

// ------------------------------------------------------------------ encoding

/// Encoder arguments and the pixel format they need.
pub fn video_args(o: &Output, w: u32, h: u32) -> (Vec<String>, &'static str) {
    let q = o.quality.clamp(0, 51);
    let hw = if o.hardware { hardware::hardware_encoder(&o.codec, w, h) } else { None };
    let mut a: Vec<String> = vec![];
    let mut push = |x: &[&str]| a.extend(x.iter().map(|s| s.to_string()));
    let qs = q.to_string();
    let rate = (o.bitrate_mbps > 0.0).then(|| format!("{}k", (o.bitrate_mbps * 1000.0) as u64));
    let ten = o.ten_bit && o.codec != "h264";
    let pix = match (hw.as_deref(), o.codec.as_str()) {
        (Some(_), _) => if ten { "p010le" } else { "yuv420p" },
        (None, "prores") => "yuv422p10le",
        (None, "ffv1") => "yuv444p10le",
        _ => if ten { "yuv420p10le" } else { "yuv420p" },
    };
    if let Some(enc) = hw {
        push(&["-c:v", &enc]);
        if enc.ends_with("nvenc") {
            push(&["-preset", "p6", "-tune", "hq", "-rc", "vbr", "-spatial-aq", "1"]);
            match &rate {
                Some(r) => push(&["-b:v", r]),
                None => push(&["-cq", &qs, "-b:v", "0"]),
            }
        } else {
            match &rate {
                Some(r) => push(&["-b:v", r]),
                None => push(&["-rc", "cqp", "-qp_i", &qs, "-qp_p", &qs]),
            }
        }
    } else {
        match o.codec.as_str() {
            "prores" => push(&["-c:v", "prores_ks", "-profile:v", "3", "-vendor", "apl0"]),
            "ffv1" => push(&["-c:v", "ffv1", "-level", "3", "-g", "1", "-slices", "16", "-slicecrc", "1"]),
            c => {
                match c {
                    "h264" => push(&["-c:v", "libx264", "-preset", "medium"]),
                    "av1" => push(&["-c:v", "libsvtav1", "-preset", "6"]),
                    "vp9" => push(&["-c:v", "libvpx-vp9", "-row-mt", "1", "-cpu-used", "3"]),
                    _ => push(&["-c:v", "libx265", "-preset", "medium", "-x265-params", "log-level=error"]),
                }
                match &rate {
                    Some(r) => push(&["-b:v", r]),
                    None if c == "vp9" => push(&["-crf", &qs, "-b:v", "0"]),
                    None => push(&["-crf", &qs]),
                }
            }
        }
    }
    (a, pix)
}
/// Convert to tagged, limited-range BT.709 in the encoder's pixel format.
fn colour_out(pix: &str) -> String {
    format!("scale=out_color_matrix=bt709:out_range=tv:flags=bicubic+accurate_rnd+full_chroma_int,format={pix},setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709")
}
/// Tag untagged sources, and bring HDR down to SDR.
fn colour_in(m: &MediaInfo, o: &Output) -> Vec<String> {
    let mut v = vec![];
    if m.hdr && o.tonemap {
        v.push("zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p10le".into());
    } else if m.color_matrix.is_empty() || m.color_matrix == "unknown" {
        let name = if m.input_matrix() == "bt709" { "bt709" } else { "smpte170m" };
        v.push(format!("setparams=colorspace={name}"));
    }
    v
}

/// Join filters, giving internal labels unique names so a stage can appear twice.
fn chain(f: &[String]) -> String {
    f.iter().enumerate().map(|(i, s)| s.replace("[dn_", &format!("[n{i}_"))).collect::<Vec<_>>().join(",")
}

// ------------------------------------------------------------------ job

/// What later passes read: the original file, or the prepared lossless one.
struct Src {
    input: Vec<String>,
    head: Vec<String>,
    rate: Rate,
    total: f64,
}

pub fn run(job: &Job, ctl: &Ctl, emit: Emit) -> Result<Outcome> {
    let t0 = Instant::now();
    let (m, p) = (job.media, job.pipeline);
    let mut notes = vec![];
    for i in pipeline::validate(m, p) {
        match i.level {
            Level::Error => bail!("{}", i.message),
            Level::Warning => notes.push(i.message),
        }
    }
    if same_file(job.dest, Path::new(&m.path)) {
        bail!("the output would overwrite the source video; choose another name or folder");
    }
    let (w, h) = pipeline::output_size(m, &p.output)?;
    if let Some(d) = job.dest.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    open_work(job)?;
    let o = &p.output;
    let start = o.start.unwrap_or(0.0);
    let end = o.end.unwrap_or(m.duration).min(m.duration);
    let trimmed = start > 0.0 || end < m.duration - 1e-3;
    let on: Vec<&Stage> = p.stages.iter().filter(|s| s.enabled).collect();
    let rates = pipeline::rates(m, &Pipeline { stages: on.iter().map(|s| (*s).clone()).collect(), output: o.clone() })?;
    let final_rate = *rates.last().unwrap();

    let mut input = vec![];
    if trimmed {
        input.extend(["-ss".into(), format!("{start:.6}"), "-t".into(), format!("{:.6}", end - start)]);
    }
    input.extend(["-i".into(), m.path.clone()]);
    let mut head = vec![format!("fps={}", m.rate.arg())];
    head.extend(colour_in(m, o));
    let mut src = Src { input, head, rate: m.rate, total: (end - start) * m.rate.fps() };

    let mut rest: &[&Stage] = &on;
    if let Some(li) = on.iter().position(|s| s.id == "lowlight") {
        src = prepare_lowlight(job, &on[..=li], rates[li], (start, end), ctl, emit, &mut notes)?;
        rest = &on[li + 1..];
    }

    let part = job.work.join(format!("final.{}", o.container));
    let is_ai = |s: &&Stage| matches!(stages::spec(&s.id).map(|x| x.engine), Some(Engine::Upscale | Engine::Interpolate));
    let expected = match rest.iter().position(is_ai) {
        None => {
            let mut f = src.head.clone();
            for s in rest {
                f.extend(stages::filters(&s.id, &s.values(), m));
            }
            encode_direct(job, &src, f, (w, h), final_rate, (start, end), trimmed, &part, ctl, emit)?;
            None
        }
        Some(_) => Some(run_segments(job, &src, rest, (w, h), final_rate, (start, end), trimmed, &part, ctl, emit)?),
    };

    emit(Event::Progress { phase: "Verifying".into(), model: String::new(), done: 1.0, total: 1.0 });
    let frames = verify(&part, w, h, final_rate, expected, end - start)?;
    move_file(&part, job.dest)?;
    let _ = std::fs::remove_dir_all(job.work);
    Ok(Outcome { path: job.dest.into(), frames, width: w, height: h, rate: final_rate, seconds: t0.elapsed().as_secs_f64(), notes })
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}
fn move_file(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // Different drive: copy beside the destination first, so a partial file never takes its name.
    let tmp = to.with_extension("ecpart");
    std::fs::copy(from, &tmp).with_context(|| format!("cannot write {}", to.display()))?;
    std::fs::rename(&tmp, to)?;
    Ok(())
}

/// Reuse earlier progress only if the source and every setting are unchanged.
fn open_work(job: &Job) -> Result<()> {
    let mtime = std::fs::metadata(&job.media.path)?.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
    let key = serde_json::to_string(&(&job.media.path, job.media.size_bytes, mtime, job.pipeline, job.chunk))?;
    let mark = job.work.join("ec-job.json");
    if std::fs::read_to_string(&mark).ok().as_deref() != Some(&key) {
        // Only ever clear a folder this program created.
        if job.work.exists() && std::fs::read_dir(job.work)?.next().is_some() {
            if !mark.exists() {
                bail!("the temporary folder {} contains other files", job.work.display());
            }
            std::fs::remove_dir_all(job.work)?;
        }
        std::fs::create_dir_all(job.work)?;
        std::fs::write(&mark, key)?;
    }
    need_space(job.work, 2_000_000_000)
}
fn need_space(dir: &Path, bytes: u64) -> Result<()> {
    if let Some(free) = hardware::free_space(dir) {
        if free < bytes {
            bail!("not enough disk space: {:.1} GB free at {}, about {:.1} GB needed", free as f64 / 1e9, dir.display(), bytes as f64 / 1e9);
        }
    }
    Ok(())
}

/// Forwards whole frames inside a window; the rest are context for the merge only.
struct Window<W: Write> {
    inner: W,
    frame: usize,
    pos: usize,
    from: usize,
    to: usize,
}
impl<W: Write> Write for Window<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = b.len().min(self.frame - self.pos % self.frame);
        let idx = self.pos / self.frame;
        if idx >= self.from && idx < self.to {
            self.inner.write_all(&b[..n])?;
        }
        self.pos += n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn prepare_lowlight(job: &Job, upto: &[&Stage], rate: Rate, (start, end): (f64, f64), ctl: &Ctl, emit: Emit, notes: &mut Vec<String>) -> Result<Src> {
    let m = job.media;
    let (w, h) = (m.width as usize, m.height as usize);
    let out = job.work.join("prepared.mkv");
    let ready = |n: f64| Src {
        input: vec!["-r".into(), rate.arg(), "-i".into(), out.to_string_lossy().into()],
        head: vec![],
        rate,
        total: n,
    };
    if let Some(n) = std::fs::read_to_string(job.work.join("prepared.ok")).ok().and_then(|s| s.parse::<f64>().ok()) {
        if out.is_file() {
            emit(Event::Log("Resuming: the low-light pass is already complete.".into()));
            return Ok(ready(n));
        }
    }
    let low = upto.last().context("low-light stage")?;
    let params: ll::Params = {
        let v = low.values();
        let spec = stages::spec("lowlight").unwrap();
        let q = P { map: &v, spec };
        ll::Params {
            look: if q.s("look") == "balanced" { ll::Look::Balanced } else { ll::Look::Natural },
            radius: q.f("radius") as usize,
            motion_rejection: q.f("motion_rejection") as f32,
            pattern_removal: q.f("pattern_removal") as f32,
            luma_cleanup: q.f("luma_cleanup") as f32,
            chroma_cleanup: q.f("chroma_cleanup") as f32,
            target_brightness: q.f("target_brightness") as f32,
            exposure_strength: q.f("exposure_strength") as f32,
            max_gain: q.f("max_gain") as f32,
            white_balance: q.f("white_balance") as f32,
            saturation: q.f("saturation") as f32,
            protect_overlay: q.b("protect_overlay"),
        }
    };
    // A trimmed range borrows real neighbours from outside it, at frame-exact offsets.
    let pad = params.radius.max(45) as f64 / m.rate.fps();
    let before = ((start.min(pad)) * m.rate.fps()).floor();
    let from_t = start - before / m.rate.fps();
    let to_t = (end + pad).min(m.duration);
    let mult = rate.fps() / m.rate.fps();
    let want = ((end - start) * rate.fps()).round() as usize;
    let first = (before * mult).round() as usize;

    need_space(job.work, (want as u64) * (w * h) as u64 * 2)?;
    let mut f = vec![format!("fps={}", m.rate.arg())];
    f.extend(colour_in(m, &job.pipeline.output));
    for s in &upto[..upto.len() - 1] {
        f.extend(stages::filters(&s.id, &s.values(), m));
    }
    f.push(ll::INPUT_FILTER.into());
    let vf = chain(&f);
    let decode = || -> Result<Proc> {
        let mut c = ff()?;
        c.args(["-ss", &format!("{from_t:.6}"), "-t", &format!("{:.6}", to_t - from_t), "-i", &m.path, "-map", "0:v:0", "-an", "-vf", &vf]);
        c.args(["-fps_mode", "passthrough", "-f", "rawvideo", "-"]).stdout(Stdio::piped());
        Proc::start(&mut c)
    };
    let model = "Low-Light Recovery".to_string();
    emit(Event::Progress { phase: "Analysing light and noise".into(), model: model.clone(), done: 0.0, total: 0.0 });
    let mut d = decode()?;
    let sv = ll::survey(d.child.stdout.as_mut().context("decoder")?, w, h, &ctl.cancel)?;
    d.finish("decoding", ctl)?;
    emit(Event::Log(format!(
        "{} frames, {} repeated, {} lighting section(s){}.",
        sv.frames, sv.duplicates, sv.sections.len(), if sv.overlay.is_some() { ", burned-in text found" } else { "" }
    )));
    if sv.duplicates > 0 {
        notes.push(format!("The source repeats {} frame(s); they were kept so timing is unchanged.", sv.duplicates));
    }
    let last = (first + want).min(sv.frames);
    if last <= first {
        bail!("no frames were found in the selected range");
    }
    let part = job.work.join("prepared.part.mkv");
    let mut d = decode()?;
    let mut c = ff()?;
    c.args(["-f", "rawvideo", "-pix_fmt", "yuv420p16le", "-s", &format!("{w}x{h}"), "-r", &rate.arg(), "-i", "-"]);
    c.args(["-vf", "setparams=range=pc:colorspace=bt709:color_primaries=bt709:color_trc=bt709,format=yuv420p10le"]);
    c.args(["-c:v", "ffv1", "-level", "3", "-slices", "16", "-slicecrc", "1"]).arg(&part).stdin(Stdio::piped());
    let mut e = Proc::start(&mut c)?;
    let mut sink = Window { inner: e.child.stdin.take().context("encoder")?, frame: ll::frame_bytes(w, h), pos: 0, from: first, to: last };
    let total = (last - first) as f64;
    let st = ll::process(d.child.stdout.as_mut().context("decoder")?, &mut sink, &sv, &params, first..last, ctl.cancel.clone(), |n| {
        let _ = ctl.check();
        emit(Event::Progress { phase: "Merging frames".into(), model: model.clone(), done: n.saturating_sub(first) as f64, total });
    })?;
    drop(sink);
    e.finish("saving the merged frames", ctl)?;
    d.finish("decoding", ctl)?;
    emit(Event::Log(format!("Merged about {:.0} real frames into each output frame (alignment {:.2}).", st.mean_effective_frames, st.mean_alignment)));
    std::fs::rename(&part, &out)?;
    let n = last - first;
    std::fs::write(job.work.join("prepared.ok"), n.to_string())?;
    Ok(ready(n as f64))
}

/// Adds the original audio, aligned to the video, as the next input.
fn add_audio(c: &mut Command, m: &MediaInfo, o: &Output, (start, end): (f64, f64), trimmed: bool) -> bool {
    if m.audio.is_empty() || o.audio == "none" {
        return false;
    }
    if trimmed {
        c.args(["-ss", &format!("{start:.6}"), "-t", &format!("{:.6}", end - start)]);
    } else if m.video_offset > 0.0005 {
        // Rebuilt video starts at zero, so move the audio back by the original gap.
        c.args(["-itsoffset", &format!("-{:.6}", m.video_offset)]);
    }
    c.args(["-vn", "-sn", "-dn", "-i", &m.path]);
    true
}
fn mux_args(c: &mut Command, m: &MediaInfo, o: &Output, audio: bool) {
    c.args(["-map", "0:v:0"]);
    if audio {
        c.args(["-map", "1:a"]).args(pipeline::audio_args(o, m));
    }
    c.args(["-map_metadata", "-1"]);
    if o.container == "mp4" || o.container == "mov" {
        c.args(["-movflags", "+faststart"]);
        // Set only on the final file: segments use a container that rejects this tag.
        if o.codec == "hevc" {
            c.args(["-tag:v", "hvc1"]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_direct(job: &Job, src: &Src, mut f: Vec<String>, (w, h): (u32, u32), rate: Rate, range: (f64, f64), trimmed: bool, part: &Path, ctl: &Ctl, emit: Emit) -> Result<()> {
    let (m, o) = (job.media, &job.pipeline.output);
    let (va, pix) = video_args(o, w, h);
    f.push(pipeline::size_filter(o, w, h));
    f.push(colour_out(pix));
    let mut c = ff()?;
    c.args(["-progress", "pipe:1"]).args(&src.input);
    let audio = add_audio(&mut c, m, o, range, trimmed);
    c.args(["-filter:v", &chain(&f)]);
    mux_args(&mut c, m, o, audio);
    c.args(&va).args(["-r", &rate.arg()]).arg(part).stdout(Stdio::piped());
    let mut pr = Proc::start(&mut c)?;
    let pipe = pr.child.stdout.take().context("progress")?;
    let n = Arc::new(Mutex::new(0f64));
    let nn = n.clone();
    std::thread::spawn(move || {
        for l in BufReader::new(pipe).lines().map_while(|l| l.ok()) {
            if let Some(v) = l.strip_prefix("frame=").and_then(|v| v.trim().parse().ok()) {
                *nn.lock().unwrap() = v;
            }
        }
    });
    let total = src.total * rate.fps() / src.rate.fps();
    let (ok, err) = pr.wait(ctl, || emit(Event::Progress { phase: "Encoding".into(), model: "FFmpeg".into(), done: n.lock().unwrap().min(total), total }))?;
    if !ok {
        bail!("encoding failed: {}", tail(&err));
    }
    Ok(())
}

// ------------------------------------------------------------------ AI segments

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> Result<bool> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 if n == 0 => return Ok(false),
            0 => bail!("the decoder stopped part-way through a frame; the source may be damaged"),
            k => n += k,
        }
    }
    Ok(true)
}
/// 24-bit top-down BMP from tightly packed BGR rows.
fn write_bmp(p: &Path, bgr: &[u8], w: usize, h: usize) -> Result<()> {
    let stride = (w * 3).div_ceil(4) * 4;
    let size = 54 + stride * h;
    let mut b = Vec::with_capacity(size);
    b.extend(b"BM");
    b.extend((size as u32).to_le_bytes());
    b.extend([0; 4]);
    b.extend(54u32.to_le_bytes());
    b.extend(40u32.to_le_bytes());
    b.extend((w as i32).to_le_bytes());
    b.extend((-(h as i32)).to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(24u16.to_le_bytes());
    b.extend([0; 24]);
    for row in bgr.chunks_exact(w * 3) {
        b.extend(row);
        b.resize(b.len() + stride - w * 3, 0);
    }
    std::fs::write(p, b)?;
    Ok(())
}
fn fresh(d: &Path) -> Result<()> {
    if d.exists() {
        std::fs::remove_dir_all(d)?;
    }
    std::fs::create_dir_all(d)?;
    Ok(())
}
fn count(d: &Path) -> usize {
    std::fs::read_dir(d).map(|r| r.flatten().filter(|e| e.metadata().is_ok_and(|m| m.len() > 0)).count()).unwrap_or(0)
}
/// Mean absolute difference, sampled; a large jump means a cut.
fn difference(a: &[u8], b: &[u8]) -> f64 {
    let (mut s, mut n) = (0u64, 0u64);
    for i in (0..a.len()).step_by(97) {
        s += a[i].abs_diff(b[i]) as u64;
        n += 1;
    }
    s as f64 / n.max(1) as f64
}

struct Seq {
    dir: PathBuf,
    ext: &'static str,
    w: f64,
    h: f64,
    /// Frames on disk, which may include one look-ahead frame.
    n: usize,
}
impl Seq {
    fn pattern(&self) -> PathBuf {
        self.dir.join(format!("%08d.{}", self.ext))
    }
}

/// Run a model, shrinking tiles if the GPU runs out of memory. `tile` remembers what worked.
fn infer(m: &Model, mut j: AiJob, expect: usize, tile: &mut u32, ctl: &Ctl, emit: Emit, mut tick: impl FnMut(f64)) -> Result<()> {
    let tiles = models::adapter(m).supports_tiles();
    loop {
        fresh(j.output)?;
        j.tile = *tile;
        let mut p = Proc::start(models::build_command(m, &j)?.stdout(Stdio::null()))?;
        let (ok, err) = p.wait(ctl, || tick(count(j.output) as f64 / expect as f64))?;
        // These engines can exit "successfully" after a GPU error, so read what they said.
        let e = err.to_lowercase();
        let gpu_fault = ["vkallocatememory", "vkqueuesubmit", "vkwaitforfences", "out of memory", "device lost"].iter().any(|k| e.contains(k) && e.contains("fail") || e.contains("out of memory"));
        let got = count(j.output);
        if ok && !gpu_fault && got == expect {
            return Ok(());
        }
        let next = match *tile {
            0 => 200,
            t if t > 128 => 128,
            t if t > 64 => 64,
            t if t > 32 => 32,
            _ => 0,
        };
        if !gpu_fault || !tiles || next == 0 {
            let hint = if gpu_fault { " The GPU ran out of memory; close other GPU programs or choose a lighter model." } else { "" };
            bail!("{} produced {got} of {expect} frames.{hint} Details: {}", m.label, tail(&err));
        }
        emit(Event::Log(format!("{} ran out of GPU memory; retrying with {next}-pixel tiles.", m.label)));
        *tile = next;
    }
}

#[allow(clippy::too_many_arguments)]
fn run_segments(job: &Job, src: &Src, rest: &[&Stage], (w, h): (u32, u32), final_rate: Rate, range: (f64, f64), trimmed: bool, part: &Path, ctl: &Ctl, emit: Emit) -> Result<u64> {
    let (m, o) = (job.media, &job.pipeline.output);
    let engine = |s: &Stage| stages::spec(&s.id).map(|x| x.engine);
    let is_ai = |s: &Stage| matches!(engine(s), Some(Engine::Upscale | Engine::Interpolate));
    let first_ai = rest.iter().position(|s| is_ai(s)).context("AI stage")?;
    let (pre, ai) = rest.split_at(first_ai);
    let interp = ai.iter().any(|s| engine(s) == Some(Engine::Interpolate));
    let n_ai = ai.iter().filter(|s| is_ai(s)).count() as f64;

    // Everything before the first AI stage runs as one continuous stream, so filters
    // that use neighbouring frames never see a segment boundary.
    let mut f = src.head.clone();
    for s in pre {
        f.extend(stages::filters(&s.id, &s.values(), m));
    }
    let mut in_rate = src.rate;
    for s in pre {
        in_rate = *pipeline::rates(&MediaInfo { rate: in_rate, ..m.clone() }, &Pipeline { stages: vec![(*s).clone()], output: o.clone() })?.last().unwrap();
    }
    let total = src.total * in_rate.fps() / src.rate.fps();
    f.push("scale=flags=bicubic+accurate_rnd+full_chroma_int,format=bgr24".into());
    let mut c = ff()?;
    c.args(&src.input).args(["-map", "0:v:0", "-an", "-vf", &chain(&f), "-fps_mode", "passthrough", "-f", "rawvideo", "-"]);
    let mut dec = Proc::start(c.stdout(Stdio::piped()))?;
    let mut pipe = BufReader::with_capacity(1 << 20, dec.child.stdout.take().context("decoder")?);
    let (iw, ih) = (m.width as usize, m.height as usize);
    let fb = iw * ih * 3;

    let segs = job.work.join("segments");
    let tmp = job.work.join("frames");
    std::fs::create_dir_all(&segs)?;
    let seg = |i: usize| segs.join(format!("{i:06}.nut"));
    let okf = |i: usize| segs.join(format!("{i:06}.ok"));
    let (va, pix) = video_args(o, w, h);
    let mut tile = job.tile;
    let mut counts: Vec<u64> = vec![];
    let mut done = 0f64;
    let mut carry: Option<Vec<u8>> = None;
    let mut skipped = false;

    for idx in 0.. {
        ctl.check()?;
        // Read one segment, plus one frame of look-ahead.
        let mut frames: Vec<Vec<u8>> = carry.take().into_iter().collect();
        while frames.len() < job.chunk + 1 {
            let mut b = vec![0u8; fb];
            if !read_full(&mut pipe, &mut b)? {
                break;
            }
            frames.push(b);
        }
        let n = frames.len().min(job.chunk);
        if n == 0 {
            break;
        }
        let ahead = frames.len() > job.chunk;

        let saved = std::fs::read_to_string(okf(idx)).ok().and_then(|s| s.trim().parse::<u64>().ok());
        if let (Some(k), true) = (saved, seg(idx).is_file()) {
            if !skipped {
                emit(Event::Log("Resuming from saved segments.".into()));
                skipped = true;
            }
            counts.push(k);
        } else {
            need_space(job.work, 1_000_000_000)?;
            fresh(&tmp)?;
            let dir = tmp.join("0");
            fresh(&dir)?;
            let on_disk = if interp { frames.len() } else { n };
            for (i, fr) in frames[..on_disk].iter().enumerate() {
                write_bmp(&dir.join(format!("{:08}.bmp", i + 1)), fr, iw, ih)?;
            }
            let diffs: Vec<f64> = frames.windows(2).map(|p| difference(&p[0], &p[1])).collect();
            let mut q = Seq { dir, ext: "bmp", w: iw as f64, h: ih as f64, n: on_disk };
            let mut real = n;
            let mut pending: Vec<String> = vec![];
            let mut step = 0;
            let mut ai_done = 0f64;
            let mut next_dir = || {
                step += 1;
                tmp.join(step.to_string())
            };
            for s in ai {
                let vals = s.values();
                if !is_ai(s) {
                    pending.extend(stages::filters(&s.id, &vals, m));
                    continue;
                }
                if !pending.is_empty() {
                    let out = next_dir();
                    convert(&q, &out, &chain(&pending), ctl)?;
                    pending.clear();
                    q = Seq { dir: out, ext: "png", ..q };
                }
                let spec = stages::spec(&s.id).unwrap();
                let pv = P { map: &vals, spec };
                let model = models::model(s.model.as_deref().unwrap_or(""))?;
                let base = ai_done;
                let tick = |x: f64| {
                    emit(Event::Progress {
                        phase: if model.task == models::Task::Upscale { "Enhancing" } else { "Interpolating" }.into(),
                        model: model.label.into(),
                        done: (done + n as f64 * (base + x.min(1.0)) / n_ai).min(total),
                        total,
                    })
                };
                let out = next_dir();
                if engine(s) == Some(Engine::Upscale) {
                    let shrink = match pv.s("focus_fix") {
                        "normal" => 2.0,
                        "strong" => 4.0,
                        _ => 1.0,
                    };
                    let mut given = Seq { dir: q.dir.clone(), ext: q.ext, ..q };
                    if shrink > 1.0 {
                        let d = next_dir();
                        convert(&q, &d, &format!("scale=w='max(32,trunc(iw/{shrink}))':h='max(32,trunc(ih/{shrink}))':flags=area"), ctl)?;
                        given = Seq { dir: d, ext: "png", w: q.w / shrink, h: q.h / shrink, n: q.n };
                    }
                    // Compare against stored height and display width, so pixel shape is respected.
                    let need = (w as f64 / given.w).max(h as f64 / given.h);
                    let scale = model.pick_scale(need);
                    let j = AiJob { input: &given.dir, output: &out, scale, frames_out: 0, noise_level: pv.f("noise_level") as i32, tile: 0, gpu: job.gpu };
                    infer(model, j, q.n, &mut tile, ctl, emit, tick)?;
                    let mut r = Seq { dir: out, ext: "png", w: given.w * scale as f64, h: given.h * scale as f64, n: q.n };
                    let keep = pv.f("recover_detail") / 100.0;
                    if keep > 0.0 {
                        let d = next_dir();
                        fresh(&d)?;
                        let g = format!("[0:v]format=gbrp[a];[1:v]format=gbrp[b0];[b0][a]scale=w=rw:h=rh:flags=lanczos,setsar=1[b];[0:v]format=gbrp,setsar=1[a2];[a2][b]blend=all_mode=normal:all_opacity={:.3}", 1.0 - keep);
                        // Older graphs need scale2ref; current FFmpeg scales against a reference input.
                        ff_run(ff()?.args(["-start_number", "1", "-i"]).arg(r.pattern()).args(["-start_number", "1", "-i"]).arg(q.pattern())
                            .args(["-filter_complex", &g, "-frames:v", &q.n.to_string(), "-start_number", "1", "-compression_level", "1", "-pix_fmt", "rgb24"]).arg(d.join("%08d.png")),
                            "blending in original detail", ctl)?;
                        check_count(&d, q.n, "blending in original detail")?;
                        r.dir = d;
                    }
                    q = r;
                } else {
                    let rate_now = Rate::new(in_rate.num * (real / n) as u64, in_rate.den);
                    let k = pipeline::multiplier(pv.s("target"), rate_now)? as usize;
                    let expect = q.n * k;
                    if q.n < 2 {
                        // A single trailing frame has nothing to interpolate towards: hold it.
                        fresh(&out)?;
                        convert(&q, &out, &format!("loop=loop={}:size=1:start=0", k - 1), ctl).or_else(|e| if count(&out) == expect { Ok(()) } else { Err(e) })?;
                    } else {
                        let j = AiJob { input: &q.dir, output: &out, scale: 0, frames_out: expect, noise_level: 0, tile: 0, gpu: job.gpu };
                        let mut none = 0;
                        infer(model, j, expect, &mut none, ctl, emit, tick)?;
                        let sens = pv.f("scene_cut");
                        // Frame pairs map one-to-one only before any earlier interpolation.
                        if sens > 0.0 && real == n {
                            for (i, _) in diffs.iter().enumerate().filter(|(_, d)| **d > 55.0 - 40.0 * sens) {
                                let held = out.join(format!("{:08}.png", i * k + 1));
                                for t in 1..k {
                                    let to = out.join(format!("{:08}.png", i * k + 1 + t));
                                    if held.is_file() && to.is_file() {
                                        std::fs::copy(&held, &to)?;
                                    }
                                }
                            }
                        }
                    }
                    real *= k;
                    q = Seq { dir: out, ext: "png", n: expect, ..q };
                }
                ai_done += 1.0;
            }

            // Encode exactly the real frames; look-ahead frames are left out.
            pending.push(pipeline::size_filter(o, w, h));
            pending.push(colour_out(pix));
            let part_seg = segs.join(format!("{idx:06}.part.nut"));
            ff_run(ff()?.args(["-framerate", &final_rate.arg(), "-start_number", "1", "-i"]).arg(q.pattern())
                .args(["-vf", &chain(&pending), "-frames:v", &real.to_string()]).args(&va)
                // No B-frames, so every segment starts cleanly and joins without timing gaps.
                .args(["-bf", "0"]).arg(&part_seg), "encoding a segment", ctl)?;
            let got = packets(&part_seg)?;
            if got != real as u64 {
                bail!("a segment has {got} frames instead of {real}");
            }
            std::fs::rename(&part_seg, seg(idx))?;
            std::fs::write(okf(idx), real.to_string())?;
            counts.push(real as u64);
            let _ = std::fs::remove_dir_all(&tmp);
        }
        done += n as f64;
        emit(Event::Progress { phase: "Segment saved".into(), model: String::new(), done: done.min(total), total });
        if !ahead {
            break;
        }
        carry = frames.pop();
    }
    drop(pipe);
    dec.finish("decoding", ctl)?;
    if counts.is_empty() {
        bail!("no frames could be decoded from the selected range");
    }

    emit(Event::Progress { phase: "Joining segments and audio".into(), model: "FFmpeg".into(), done: total, total });
    let list = job.work.join("segments.txt");
    let mut t = String::from("ffconcat version 1.0\n");
    for (i, k) in counts.iter().enumerate() {
        t += &format!("file 'segments/{i:06}.nut'\nduration {:.9}\n", *k as f64 / final_rate.fps());
    }
    std::fs::write(&list, t)?;
    let mut c = ff()?;
    c.args(["-f", "concat", "-safe", "0", "-i"]).arg(&list);
    let audio = add_audio(&mut c, m, o, range, trimmed);
    mux_args(&mut c, m, o, audio);
    c.args(["-c:v", "copy"]);
    if o.container == "mp4" || o.container == "mov" {
        c.args(["-video_track_timescale", &(final_rate.num * if final_rate.num < 1000 { 1000 } else { 1 }).to_string()]);
    }
    ff_run(c.arg(part), "joining the segments", ctl)?;
    Ok(counts.iter().sum())
}

fn convert(q: &Seq, out: &Path, vf: &str, ctl: &Ctl) -> Result<()> {
    fresh(out)?;
    ff_run(ff()?.args(["-start_number", "1", "-i"]).arg(q.pattern()).args(["-vf", vf, "-start_number", "1", "-compression_level", "1", "-pix_fmt", "rgb24"]).arg(out.join("%08d.png")), "filtering frames", ctl)?;
    if !vf.starts_with("loop=") {
        check_count(out, q.n, "filtering")?;
    }
    Ok(())
}
fn check_count(d: &Path, want: usize, what: &str) -> Result<()> {
    let got = count(d);
    if got != want {
        bail!("{what} produced {got} frames instead of {want}");
    }
    Ok(())
}

// ------------------------------------------------------------------ verification

fn packets(p: &Path) -> Result<u64> {
    let o = tools::command(&tools::ffprobe()?)
        .args(["-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0"])
        .arg(p)
        .output()?;
    let s = String::from_utf8_lossy(&o.stdout);
    s.trim().trim_end_matches(',').parse().with_context(|| format!("the finished file could not be read back: {}", String::from_utf8_lossy(&o.stderr).trim()))
}
fn verify(p: &Path, w: u32, h: u32, rate: Rate, expected: Option<u64>, seconds: f64) -> Result<u64> {
    let m = media::probe(&p.to_string_lossy()).context("the finished file failed verification")?;
    if (m.width, m.height) != (w, h) {
        bail!("the finished video is {}x{} instead of {w}x{h}", m.width, m.height);
    }
    let n = packets(p)?;
    if let Some(e) = expected {
        if n != e {
            bail!("the finished video has {n} frames instead of {e}");
        }
    }
    let len = n as f64 / rate.fps();
    let slack = 0.5 + seconds * 0.002;
    if (len - seconds).abs() > slack {
        bail!("the finished video lasts {len:.2} s instead of {seconds:.2} s; the source may be damaged");
    }
    // Compare with what the file itself reports, so a timing error cannot pass unnoticed.
    if (m.duration - len).abs() > 0.1 + len * 0.002 {
        bail!("the finished file reports {:.2} s, but its frames should last {len:.2} s", m.duration);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_keeps_only_whole_frames_in_range() {
        let mut w = Window { inner: vec![], frame: 4, pos: 0, from: 1, to: 3 };
        w.write_all(&[0, 0, 0, 0, 1, 1, 1]).unwrap();
        w.write_all(&[1, 2, 2, 2, 2, 3, 3, 3, 3]).unwrap();
        assert_eq!(w.inner, [1, 1, 1, 1, 2, 2, 2, 2]);
    }

    #[test]
    fn repeated_denoise_stages_get_unique_labels() {
        let f = "split[dn_a][dn_b];[dn_a]x[dn_c];[dn_c][dn_b]blend".to_string();
        let c = chain(&[f.clone(), f]);
        assert!(c.contains("[n0_a]") && c.contains("[n1_a]") && !c.contains("[dn_"));
    }

    #[test]
    fn bmp_rows_are_padded_to_four_bytes() {
        let p = std::env::temp_dir().join(format!("ec-bmp-test-{}.bmp", std::process::id()));
        write_bmp(&p, &[1; 5 * 2 * 3], 5, 2).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 54 + 16 * 2);
        std::fs::remove_file(p).unwrap();
    }
}
