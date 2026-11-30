//! Model catalogue, per-engine adapters, and verified installation.
use crate::tools;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

/// A downloadable engine package. Every hash is pinned; a mismatch is never installed.
#[derive(Clone, Debug, Serialize)]
pub struct Package {
    pub id: &'static str,
    pub label: &'static str,
    pub exe: &'static str,
    pub version: &'static str,
    pub url: &'static str,
    pub file: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub license: &'static str,
    pub source: &'static str,
}

pub const PACKAGES: &[Package] = &[
    Package { id: "ffmpeg", label: "FFmpeg", exe: "ffmpeg.exe", version: "9.1 (gyan.dev full)",
        url: "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-full_build.7z", file: "ffmpeg-9.1-full_build.7z",
        bytes: 75452955, sha256: "1a86f2c8b51b4990ae9a0b0f8bd4f345f5c79389d293ac3fda128a58ec507b16",
        license: "GPL-3.0 (run as a separate program)", source: "https://www.gyan.dev/ffmpeg/builds/" },
    Package { id: "realesrgan", label: "Real-ESRGAN", exe: "realesrgan-ncnn-vulkan.exe", version: "20220424",
        url: "https://github.com/xinntao/Real-ESRGAN/releases/download/v0.2.5.0/realesrgan-ncnn-vulkan-20220424-windows.zip", file: "realesrgan-ncnn-vulkan-20220424-windows.zip",
        bytes: 45474481, sha256: "abc02804e17982a3be33675e4d471e91ea374e65b70167abc09e31acb412802d",
        license: "BSD-3-Clause (models), MIT (engine)", source: "https://github.com/xinntao/Real-ESRGAN" },
    Package { id: "realcugan", label: "Real-CUGAN", exe: "realcugan-ncnn-vulkan.exe", version: "20220728",
        url: "https://github.com/nihui/realcugan-ncnn-vulkan/releases/download/20220728/realcugan-ncnn-vulkan-20220728-windows.zip", file: "realcugan-ncnn-vulkan-20220728-windows.zip",
        bytes: 45977449, sha256: "c6e08d46c11704b1e3a1ada9ddd591cb5005f52f132136c8633ba25def400e01",
        license: "MIT", source: "https://github.com/nihui/realcugan-ncnn-vulkan" },
    Package { id: "waifu2x", label: "Waifu2x", exe: "waifu2x-ncnn-vulkan.exe", version: "20250915",
        url: "https://github.com/nihui/waifu2x-ncnn-vulkan/releases/download/20250915/waifu2x-ncnn-vulkan-20250915-windows.zip", file: "waifu2x-ncnn-vulkan-20250915-windows.zip",
        bytes: 35497352, sha256: "7425be94b94e4c8f37a1e433ac0e0100c43790e2c37418f4b65d8235adfbdc87",
        license: "MIT", source: "https://github.com/nihui/waifu2x-ncnn-vulkan" },
    Package { id: "rife", label: "RIFE", exe: "rife-ncnn-vulkan.exe", version: "20221029",
        url: "https://github.com/nihui/rife-ncnn-vulkan/releases/download/20221029/rife-ncnn-vulkan-20221029-windows.zip", file: "rife-ncnn-vulkan-20221029-windows.zip",
        bytes: 431540241, sha256: "d8e4d772d26cd8006ef0ad0bc82eb191b53c68677d1ae2f42506d74cbbbea606",
        license: "MIT", source: "https://github.com/nihui/rife-ncnn-vulkan" },
    Package { id: "ifrnet", label: "IFRNet", exe: "ifrnet-ncnn-vulkan.exe", version: "20220720",
        url: "https://github.com/nihui/ifrnet-ncnn-vulkan/releases/download/20220720/ifrnet-ncnn-vulkan-20220720-windows.zip", file: "ifrnet-ncnn-vulkan-20220720-windows.zip",
        bytes: 109671042, sha256: "89d2d6a94745391f5eccff4c2822dd4f52ac7e932c1b9d43a8c7b0e6b26dd7ab",
        license: "MIT", source: "https://github.com/nihui/ifrnet-ncnn-vulkan" },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Task {
    Upscale,
    Interpolate,
}

#[derive(Clone, Debug, Serialize)]
pub struct Model {
    pub id: &'static str,
    pub label: &'static str,
    pub package: &'static str,
    pub task: Task,
    pub content: &'static str,
    pub about: &'static str,
    /// Folder holding the weights, relative to the engine executable.
    pub dir: &'static str,
    /// Weight file name, where the engine takes one.
    pub name: &'static str,
    /// Native scale factors (frame multipliers for interpolation; empty = any whole number).
    pub scales: &'static [u32],
    /// Guidance only, not a measured limit.
    pub vram_hint_mb: u32,
    pub speed: &'static str,
    pub quality: &'static str,
}

pub const MODELS: &[Model] = &[
    Model { id: "realesrgan-x4plus", label: "Real-ESRGAN x4plus", package: "realesrgan", task: Task::Upscale, content: "Live action",
        about: "Strong general restoration. Can look painted on faces, so keep some original detail.", dir: "models", name: "realesrgan-x4plus",
        scales: &[4], vram_hint_mb: 4000, speed: "Slow", quality: "High" },
    Model { id: "realesrgan-anime", label: "Real-ESRGAN x4plus Anime", package: "realesrgan", task: Task::Upscale, content: "Anime, cartoons",
        about: "Sharp line work on illustrated footage.", dir: "models", name: "realesrgan-x4plus-anime",
        scales: &[4], vram_hint_mb: 3000, speed: "Medium", quality: "High" },
    Model { id: "animevideo-v3", label: "Real-ESRGAN AnimeVideo v3", package: "realesrgan", task: Task::Upscale, content: "Anime, cartoons",
        about: "Small, fast model made for animated video.", dir: "models", name: "realesr-animevideov3",
        scales: &[2, 3, 4], vram_hint_mb: 1500, speed: "Fast", quality: "Good" },
    Model { id: "realcugan-se", label: "Real-CUGAN SE", package: "realcugan", task: Task::Upscale, content: "Anime, cartoons",
        about: "Clean anime upscaling with selectable denoise.", dir: "models-se", name: "",
        scales: &[2, 3, 4], vram_hint_mb: 2500, speed: "Medium", quality: "High" },
    Model { id: "realcugan-pro", label: "Real-CUGAN Pro", package: "realcugan", task: Task::Upscale, content: "Anime, cartoons",
        about: "Sharper than SE, at 2x or 3x.", dir: "models-pro", name: "",
        scales: &[2, 3], vram_hint_mb: 2500, speed: "Medium", quality: "High" },
    Model { id: "waifu2x-photo", label: "Waifu2x Photo", package: "waifu2x", task: Task::Upscale, content: "Live action",
        about: "Gentle and faithful. Adds little invented detail.", dir: "models-upconv_7_photo", name: "",
        scales: &[2], vram_hint_mb: 1500, speed: "Fast", quality: "Natural" },
    Model { id: "waifu2x-cunet", label: "Waifu2x CUNet", package: "waifu2x", task: Task::Upscale, content: "Anime, cartoons",
        about: "Conservative anime upscaling.", dir: "models-cunet", name: "",
        scales: &[2], vram_hint_mb: 2500, speed: "Medium", quality: "Good" },
    Model { id: "rife-v4.6", label: "RIFE v4.6", package: "rife", task: Task::Interpolate, content: "Any",
        about: "Reliable frame interpolation at any whole multiple.", dir: "rife-v4.6", name: "",
        scales: &[], vram_hint_mb: 2500, speed: "Fast", quality: "High" },
    Model { id: "rife-anime", label: "RIFE Anime", package: "rife", task: Task::Interpolate, content: "Anime, cartoons",
        about: "Tuned for animation. 2x only.", dir: "rife-anime", name: "",
        scales: &[2], vram_hint_mb: 2500, speed: "Medium", quality: "Good" },
    Model { id: "ifrnet-vimeo", label: "IFRNet Vimeo90K", package: "ifrnet", task: Task::Interpolate, content: "Live action",
        about: "Alternative interpolation. 2x only.", dir: "IFRNet_Vimeo90K", name: "",
        scales: &[2], vram_hint_mb: 2500, speed: "Medium", quality: "Good" },
];

pub fn model(id: &str) -> Result<&'static Model> {
    MODELS.iter().find(|m| m.id == id).with_context(|| format!("unknown model \"{id}\""))
}
pub fn package(id: &str) -> Result<&'static Package> {
    PACKAGES.iter().find(|p| p.id == id).with_context(|| format!("unknown package \"{id}\""))
}

impl Model {
    /// The executable and weights folder, only if both really exist.
    pub fn locate(&self) -> Result<(PathBuf, PathBuf)> {
        let exe = tools::find_exe(self.package, package(self.package)?.exe)?;
        let dir = exe.parent().context("engine folder")?.join(self.dir);
        let has_weights = std::fs::read_dir(&dir).map(|d| {
            d.flatten().any(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.ends_with(".bin") && n.starts_with(self.name)
            })
        });
        if !has_weights.unwrap_or(false) {
            bail!("the weights for {} are missing from {}", self.label, dir.display());
        }
        Ok((exe, dir))
    }
    pub fn installed(&self) -> bool {
        self.locate().is_ok()
    }
    /// Smallest native scale that reaches `need`, otherwise the largest available.
    pub fn pick_scale(&self, need: f64) -> u32 {
        let fit = self.scales.iter().copied().filter(|s| *s as f64 >= need - 1e-6).min();
        fit.or(self.scales.iter().copied().max()).unwrap_or(2)
    }
}

/// One directory-to-directory inference run.
pub struct AiJob<'a> {
    pub input: &'a Path,
    pub output: &'a Path,
    pub scale: u32,
    /// Output frame count (interpolation only).
    pub frames_out: usize,
    pub noise_level: i32,
    /// 0 lets the engine choose.
    pub tile: u32,
    /// Vulkan device index; `None` lets the engine choose.
    pub gpu: Option<u32>,
}

/// Every engine integrates through this one interface.
pub trait Adapter: Sync {
    fn args(&self, m: &Model, dir: &Path, j: &AiJob) -> Vec<String>;
    fn supports_tiles(&self) -> bool {
        true
    }
}

struct RealEsrgan;
struct Ncnn2x;
struct Interp;

impl Adapter for RealEsrgan {
    fn args(&self, m: &Model, dir: &Path, j: &AiJob) -> Vec<String> {
        sv(&["-m", &dir.to_string_lossy(), "-n", m.name, "-s", &j.scale.to_string(), "-t", &j.tile.to_string(), "-f", "png"])
    }
}
impl Adapter for Ncnn2x {
    fn args(&self, m: &Model, dir: &Path, j: &AiJob) -> Vec<String> {
        let mut n = j.noise_level.clamp(-1, 3);
        // Only some noise levels ship with Real-CUGAN's 3x, 4x and Pro weights.
        if m.package == "realcugan" && (j.scale > 2 || m.id == "realcugan-pro") && (n == 1 || n == 2) {
            n = 3;
        }
        sv(&["-m", &dir.to_string_lossy(), "-n", &n.to_string(), "-s", &j.scale.to_string(), "-t", &j.tile.to_string(), "-f", "png"])
    }
}
impl Adapter for Interp {
    fn args(&self, m: &Model, dir: &Path, j: &AiJob) -> Vec<String> {
        let mut a = sv(&["-m", &dir.to_string_lossy(), "-f", "%08d.png"]);
        // Fixed 2x models reject any explicit frame count; doubling is their default.
        if m.scales.is_empty() {
            a.extend(sv(&["-n", &j.frames_out.to_string()]));
        }
        a
    }
    fn supports_tiles(&self) -> bool {
        false
    }
}
fn sv(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

pub fn adapter(m: &Model) -> &'static dyn Adapter {
    match (m.package, m.task) {
        (_, Task::Interpolate) => &Interp,
        ("realesrgan", _) => &RealEsrgan,
        _ => &Ncnn2x,
    }
}

pub fn build_command(m: &Model, j: &AiJob) -> Result<Command> {
    let (exe, dir) = m.locate()?;
    let mut c = tools::command(&exe);
    c.current_dir(exe.parent().context("engine folder")?);
    c.arg("-i").arg(j.input).arg("-o").arg(j.output).args(adapter(m).args(m, &dir, j));
    if let Some(g) = j.gpu {
        c.args(["-g", &g.to_string()]);
    }
    Ok(c)
}

// ------------------------------------------------------------------ installation

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstallProgress {
    pub phase: String,
    pub done: u64,
    pub total: u64,
}

pub fn sha256_file(p: &Path) -> Result<String> {
    let mut f = std::fs::File::open(p)?;
    let (mut h, mut b) = (Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        let n = f.read(&mut b)?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Download, verify, unpack to a staging folder, check, then swap into place.
/// An existing install is untouched unless every step succeeds.
pub fn install(id: &str, cancel: &AtomicBool, mut report: impl FnMut(InstallProgress)) -> Result<()> {
    let p = package(id)?;
    let root = tools::engines_dir();
    let dl = root.parent().unwrap_or(&root).join("downloads");
    std::fs::create_dir_all(&dl)?;
    std::fs::create_dir_all(&root)?;
    let mut say = |phase: &str, done: u64| report(InstallProgress { phase: phase.into(), done, total: p.bytes });
    let archive = dl.join(p.file);

    say("Checking", 0);
    let cached = archive.is_file() && sha256_file(&archive)? == p.sha256;
    if !cached {
        let part = dl.join(format!("{}.part", p.file));
        let mut child = tools::command(Path::new("C:\\Windows\\System32\\curl.exe"))
            .args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--retry", "3", "-o"])
            .arg(&part)
            .arg(p.url)
            .spawn()
            .context("could not start the downloader")?;
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&part);
                bail!("cancelled");
            }
            say("Downloading", std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0));
            std::thread::sleep(std::time::Duration::from_millis(300));
        };
        if !status.success() {
            let _ = std::fs::remove_file(&part);
            bail!("the download failed ({status}). Check your connection and try again.");
        }
        say("Verifying", p.bytes);
        let got = sha256_file(&part)?;
        if got != p.sha256 {
            let _ = std::fs::remove_file(&part);
            bail!("the downloaded file failed its integrity check and was deleted (expected {}, got {got})", p.sha256);
        }
        std::fs::rename(&part, &archive)?;
    }

    say("Unpacking", p.bytes);
    let stage = root.join(format!(".staging-{id}"));
    if stage.exists() {
        std::fs::remove_dir_all(&stage)?;
    }
    std::fs::create_dir_all(&stage)?;
    let ok = tools::command(Path::new("C:\\Windows\\System32\\tar.exe")).arg("-xf").arg(&archive).arg("-C").arg(&stage).status()?;
    if !ok.success() || !contains_file(&stage, p.exe, 3) {
        let _ = std::fs::remove_dir_all(&stage);
        bail!("{} could not be unpacked", p.file);
    }
    let dest = root.join(id);
    if dest.exists() {
        std::fs::remove_dir_all(&dest).with_context(|| format!("{} is in use; stop any running jobs and try again", p.label))?;
    }
    std::fs::rename(&stage, &dest)?;
    say("Installed", p.bytes);
    Ok(())
}

fn contains_file(d: &Path, name: &str, depth: u8) -> bool {
    d.join(name).is_file()
        || (depth > 0
            && std::fs::read_dir(d).is_ok_and(|r| r.flatten().any(|e| e.path().is_dir() && contains_file(&e.path(), name, depth - 1))))
}

/// Remove an engine folder and its cached download. Only catalogue ids are accepted.
pub fn remove(id: &str) -> Result<()> {
    let p = package(id)?;
    let root = tools::engines_dir();
    let dir = root.join(p.id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).with_context(|| format!("{} is in use", p.label))?;
    }
    let archive = root.parent().unwrap_or(&root).join("downloads").join(p.file);
    if archive.exists() {
        std::fs::remove_file(archive)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_consistent() {
        for m in MODELS {
            assert!(package(m.package).is_ok(), "{}", m.id);
            assert!(m.task == Task::Interpolate || !m.scales.is_empty(), "{}", m.id);
        }
        for p in PACKAGES {
            assert!(p.sha256.len() == 64 && p.url.starts_with("https://github.com/") && p.url.ends_with(p.file));
        }
    }

    #[test]
    fn scale_choice_prefers_the_smallest_that_fits() {
        let m = model("animevideo-v3").unwrap();
        assert_eq!((m.pick_scale(1.0), m.pick_scale(2.25), m.pick_scale(6.0)), (2, 3, 4));
    }

    #[test]
    fn removing_an_unknown_package_is_refused() {
        assert!(remove("../../something").is_err());
    }
}
