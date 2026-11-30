//! Hardware detection. Encoders are tested with a real encode, never assumed.
use crate::tools;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use sysinfo::{Disks, System};

#[derive(Clone, Debug, Serialize)]
pub struct Gpu {
    /// Vulkan device index as reported by the AI engine; `None` if unknown.
    pub index: Option<u32>,
    pub name: String,
    pub vram_mb: Option<u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Hardware {
    pub cpu: String,
    pub threads: usize,
    pub ram_mb: u64,
    pub gpus: Vec<Gpu>,
    pub encoders: Vec<String>,
    pub backends: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Usage {
    pub cpu: f32,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    /// Only reported for NVIDIA GPUs; `None` means unavailable, not zero.
    pub gpu: Option<f32>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
}

fn smi(q: &str) -> Option<Vec<Vec<String>>> {
    let o = tools::command(Path::new("C:\\Windows\\System32\\nvidia-smi.exe"))
        .args([&format!("--query-gpu={q}"), "--format=csv,noheader,nounits"])
        .output()
        .ok()?;
    if !o.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&o.stdout).lines().map(|l| l.split(',').map(|s| s.trim().to_string()).collect()).collect())
}

/// Ask an AI engine which Vulkan devices it sees, so indices match what it will use.
fn vulkan_devices() -> Vec<(u32, String)> {
    let Some(p) = crate::models::PACKAGES.iter().filter(|p| p.id != "ffmpeg").find_map(|p| tools::find_exe(p.id, p.exe).ok()) else {
        return vec![];
    };
    // The engine lists its devices before it notices that the input does not exist.
    let Ok(o) = tools::command(&p).args(["-i", "ec-none.png", "-o", "ec-none-out.png"]).current_dir(p.parent().unwrap_or(Path::new("."))).output() else {
        return vec![];
    };
    let mut v: Vec<(u32, String)> = vec![];
    for l in String::from_utf8_lossy(&o.stderr).lines() {
        // Example line: "[0 Example GPU]  queueC=2[8]"
        let Some((head, _)) = l.strip_prefix('[').and_then(|r| r.split_once(']')) else { continue };
        let Some((i, name)) = head.split_once(' ') else { continue };
        if let Ok(i) = i.parse::<u32>() {
            if !v.iter().any(|d| d.0 == i) {
                v.push((i, name.trim().to_string()));
            }
        }
    }
    v
}

pub fn detect() -> Hardware {
    let mut s = System::new();
    s.refresh_memory();
    s.refresh_cpu_all();
    let nv = smi("name,memory.total").unwrap_or_default();
    let vk = vulkan_devices();
    let vram = |n: &str| nv.iter().find(|r| r[0] == n).and_then(|r| r.get(1)?.parse().ok());
    let gpus = if vk.is_empty() {
        nv.iter().map(|r| Gpu { index: None, name: r[0].clone(), vram_mb: vram(&r[0]) }).collect()
    } else {
        vk.iter().map(|(i, n)| Gpu { index: Some(*i), name: n.clone(), vram_mb: vram(n) }).collect()
    };
    let mut backends = vec![];
    if !vk.is_empty() {
        backends.push("Vulkan (AI models)".to_string());
    }
    backends.push("CPU, multi-threaded (Low-Light Recovery and filters)".to_string());
    let encoders = ["h264", "hevc", "av1"].iter().filter_map(|c| hardware_encoder(c, 1920, 1080)).collect();
    Hardware {
        cpu: s.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
        threads: s.cpus().len(),
        ram_mb: s.total_memory() / 1_048_576,
        gpus,
        encoders,
        backends,
    }
}

pub fn usage() -> Usage {
    static SYS: OnceLock<Mutex<System>> = OnceLock::new();
    let mut s = SYS.get_or_init(|| Mutex::new(System::new())).lock().unwrap();
    s.refresh_cpu_usage();
    s.refresh_memory();
    let g = smi("utilization.gpu,memory.used,memory.total").and_then(|v| v.into_iter().next());
    let at = |i: usize| g.as_ref().and_then(|r| r.get(i)?.parse::<f64>().ok());
    Usage {
        cpu: s.global_cpu_usage(),
        ram_used_mb: s.used_memory() / 1_048_576,
        ram_total_mb: s.total_memory() / 1_048_576,
        gpu: at(0).map(|v| v as f32),
        vram_used_mb: at(1).map(|v| v as u64),
        vram_total_mb: at(2).map(|v| v as u64),
    }
}

pub fn free_space(dir: &Path) -> Option<u64> {
    let full = std::path::absolute(dir).ok()?;
    let disks = Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|d| full.to_string_lossy().to_lowercase().starts_with(&d.mount_point().to_string_lossy().to_lowercase()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// First hardware encoder that passes a real test encode for this codec and size.
pub fn hardware_encoder(codec: &str, w: u32, h: u32) -> Option<String> {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    if !["h264", "hevc", "av1"].contains(&codec) || (codec == "h264" && w.max(h) > 4096) || w.max(h) > 8192 || w.min(h) < 160 {
        return None;
    }
    ["nvenc", "amf"].iter().map(|k| format!("{codec}_{k}")).find(|e| {
        let cache = CACHE.get_or_init(Default::default);
        if let Some(ok) = cache.lock().unwrap().get(e) {
            return *ok;
        }
        let ok = tools::ffmpeg().is_ok_and(|f| {
            tools::command(&f)
                .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", "color=black:s=640x360:r=30", "-frames:v", "5", "-pix_fmt", "yuv420p", "-c:v", e, "-f", "null", "-"])
                .output()
                .is_ok_and(|o| o.status.success())
        });
        cache.lock().unwrap().insert(e.clone(), ok);
        ok
    })
}
