//! Settings and other small files, saved atomically under %APPDATA%\EnhanceCraft.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Empty means beside the source video.
    pub output_dir: String,
    /// {name} and {preset} are replaced.
    pub naming: String,
    pub gpu: Option<u32>,
    /// 0 lets the AI engine choose.
    pub tile: u32,
    pub chunk: usize,
    /// Empty means the default cache folder.
    pub temp_dir: String,
    pub preview_seconds: f64,
    pub ui_scale: f64,
    pub container: String,
    pub codec: String,
    pub hardware_encoding: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Settings {
            output_dir: String::new(),
            naming: "{name}_enhanced".into(),
            gpu: None,
            tile: 0,
            chunk: 48,
            temp_dir: String::new(),
            preview_seconds: 2.0,
            ui_scale: 1.0,
            container: String::new(),
            codec: "hevc".into(),
            hardware_encoding: true,
        }
    }
}

fn env(k: &str) -> PathBuf {
    std::env::var_os(k).map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}
fn config_dir() -> PathBuf {
    env("APPDATA").join("EnhanceCraft")
}
/// Always our own sub-folder, so clearing it can never touch anything else.
pub fn cache_dir() -> PathBuf {
    let s = settings();
    if s.temp_dir.trim().is_empty() {
        env("LOCALAPPDATA").join("EnhanceCraft").join("cache")
    } else {
        Path::new(&s.temp_dir).join("EnhanceCraft-cache")
    }
}
pub fn job_dir(id: u64) -> PathBuf {
    cache_dir().join("jobs").join(id.to_string())
}

pub fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    let p = config_dir().join(name);
    let Ok(b) = std::fs::read(&p) else { return T::default() };
    serde_json::from_slice(&b).unwrap_or_else(|_| {
        // Keep an unreadable file for recovery rather than overwriting it.
        let _ = std::fs::rename(&p, p.with_extension("damaged.json"));
        T::default()
    })
}
pub fn save<T: Serialize>(name: &str, v: &T) -> anyhow::Result<()> {
    write_atomic(&config_dir().join(name), &serde_json::to_vec_pretty(v)?)
}
pub fn write_atomic(p: &Path, b: &[u8]) -> anyhow::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, b)?;
    std::fs::rename(&tmp, p)?;
    Ok(())
}
pub fn settings() -> Settings {
    let mut s: Settings = load("settings.json");
    s.chunk = s.chunk.clamp(8, 240);
    if s.tile != 0 {
        s.tile = s.tile.clamp(32, 1024);
    }
    s.preview_seconds = s.preview_seconds.clamp(0.5, 10.0);
    s.ui_scale = s.ui_scale.clamp(0.8, 1.5);
    s
}
