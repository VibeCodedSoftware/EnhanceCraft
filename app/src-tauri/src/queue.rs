//! Persistent job queue. One job runs at a time, to respect GPU memory.
use crate::store;
use ec_core::engine::{self, Ctl, Event, Job};
use ec_core::media::MediaInfo;
use ec_core::pipeline::Pipeline;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
    Cancelled,
    /// The app closed while this job was running. Saved progress can be resumed.
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    pub media: MediaInfo,
    pub pipeline: Pipeline,
    pub dest: PathBuf,
    pub status: Status,
    pub phase: String,
    pub model: String,
    pub done: f64,
    pub total: f64,
    /// Measured speed for the current phase; 0 means not known yet.
    pub fps: f64,
    pub eta: Option<f64>,
    pub error: Option<String>,
    pub notes: Vec<String>,
    pub log: Vec<String>,
    pub created: u64,
    pub seconds: f64,
}

#[derive(Default)]
struct Inner {
    items: Vec<Item>,
    ctl: Option<(u64, Ctl)>,
    /// Set while a preview uses the GPU.
    preview: bool,
}
#[derive(Clone, Default)]
pub struct Queue {
    inner: Arc<(Mutex<Inner>, Condvar)>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Queue {
    pub fn start(app: AppHandle) -> Queue {
        let mut items: Vec<Item> = store::load("queue.json");
        for i in &mut items {
            if matches!(i.status, Status::Running | Status::Paused) {
                i.status = Status::Interrupted;
                i.phase = "Interrupted".into();
            }
        }
        let q = Queue::default();
        q.inner.0.lock().unwrap().items = items;
        let worker = q.clone();
        std::thread::spawn(move || worker.work(app));
        q
    }
    pub fn list(&self) -> Vec<Item> {
        self.inner.0.lock().unwrap().items.clone()
    }
    fn changed(&self, app: &AppHandle) {
        let items = self.list();
        if let Err(e) = store::save("queue.json", &items) {
            let _ = app.emit("notice", format!("The queue could not be saved: {e}"));
        }
        let _ = app.emit("queue", items);
        self.inner.1.notify_all();
    }

    pub fn add(&self, app: &AppHandle, jobs: Vec<(MediaInfo, Pipeline, PathBuf)>) {
        {
            let mut g = self.inner.0.lock().unwrap();
            for (n, (media, pipeline, dest)) in jobs.into_iter().enumerate() {
                let taken: Vec<PathBuf> = g.items.iter().filter(|i| i.status != Status::Cancelled).map(|i| i.dest.clone()).collect();
                let dest = unique(dest, &taken);
                let id = now() * 1000 + n as u64;
                g.items.push(Item {
                    id, media, pipeline, dest, status: Status::Queued, phase: "Waiting".into(), model: String::new(), done: 0.0, total: 0.0,
                    fps: 0.0, eta: None, error: None, notes: vec![], log: vec![], created: now(), seconds: 0.0,
                });
            }
        }
        self.changed(app);
    }

    pub fn action(&self, app: &AppHandle, id: u64, what: &str) -> Result<(), String> {
        {
            let mut g = self.inner.0.lock().unwrap();
            let ctl = g.ctl.as_ref().filter(|c| c.0 == id).map(|c| c.1.clone());
            let at = g.items.iter().position(|i| i.id == id).ok_or("That job no longer exists.")?;
            let active = ctl.is_some();
            match (what, ctl) {
                ("pause", Some(c)) => {
                    c.pause.store(true, Relaxed);
                    g.items[at].status = Status::Paused;
                }
                ("resume", Some(c)) => {
                    c.pause.store(false, Relaxed);
                    g.items[at].status = Status::Running;
                }
                ("cancel", Some(c)) => {
                    c.cancel.store(true, Relaxed);
                    g.items[at].phase = "Stopping".into();
                }
                ("cancel", None) if g.items[at].status == Status::Queued => g.items[at].status = Status::Cancelled,
                // Saved progress is kept, so this continues where it can.
                ("retry", None) if g.items[at].status != Status::Done => {
                    let i = &mut g.items[at];
                    i.status = Status::Queued;
                    i.phase = "Waiting".into();
                    i.error = None;
                }
                ("up", _) if at > 0 => g.items.swap(at, at - 1),
                ("down", _) if at + 1 < g.items.len() => g.items.swap(at, at + 1),
                ("up" | "down", _) => {}
                ("remove", None) if !active => {
                    let i = g.items.remove(at);
                    // Only this job's own temporary folder is removed, never its output.
                    let _ = std::fs::remove_dir_all(store::job_dir(i.id));
                }
                _ => return Err(format!("This job can't be changed that way right now ({what}).")),
            }
        }
        self.changed(app);
        Ok(())
    }

    /// Reserve the GPU for a preview. Refused while a job is running.
    pub fn begin_preview(&self) -> Result<(), String> {
        let mut g = self.inner.0.lock().unwrap();
        if g.ctl.is_some() {
            return Err("A job is running. Previews are available once it finishes.".into());
        }
        if g.preview {
            return Err("A preview is already being made.".into());
        }
        g.preview = true;
        Ok(())
    }
    pub fn end_preview(&self) {
        self.inner.0.lock().unwrap().preview = false;
        self.inner.1.notify_all();
    }

    fn edit(&self, id: u64, f: impl FnOnce(&mut Item)) {
        if let Some(i) = self.inner.0.lock().unwrap().items.iter_mut().find(|i| i.id == id) {
            f(i);
        }
    }

    fn work(&self, app: AppHandle) {
        loop {
            let (item, ctl) = {
                let mut g = self.inner.0.lock().unwrap();
                loop {
                    if !g.preview {
                        if let Some(i) = g.items.iter_mut().find(|i| i.status == Status::Queued) {
                            i.status = Status::Running;
                            i.phase = "Starting".into();
                            i.error = None;
                            let it = i.clone();
                            let ctl = Ctl::default();
                            g.ctl = Some((it.id, ctl.clone()));
                            break (it, ctl);
                        }
                    }
                    g = self.inner.1.wait(g).unwrap();
                }
            };
            self.changed(&app);
            let id = item.id;
            let s = store::settings();
            let t0 = Instant::now();
            // (phase, when it began, frames done when it began, last UI update)
            let track = Mutex::new((String::new(), Instant::now(), 0f64, Instant::now()));
            let work = store::job_dir(id);
            let emit = |e: Event| match e {
                Event::Log(l) => {
                    self.edit(id, |i| {
                        i.log.push(l);
                        let extra = i.log.len().saturating_sub(300);
                        i.log.drain(..extra);
                    });
                    let _ = app.emit("queue", self.list());
                }
                Event::Progress { phase, model, done, total } => {
                    let mut t = track.lock().unwrap();
                    let new = t.0 != phase;
                    if new && !(phase == "Segment saved" || t.0 == "Segment saved") {
                        (t.1, t.2) = (Instant::now(), done);
                    }
                    if !new && t.3.elapsed().as_millis() < 250 {
                        return;
                    }
                    t.0 = phase.clone();
                    t.3 = Instant::now();
                    let el = t.1.elapsed().as_secs_f64();
                    // Report speed only after enough has been measured to mean something.
                    let fps = if el > 3.0 && done > t.2 { (done - t.2) / el } else { 0.0 };
                    self.edit(id, |i| {
                        i.eta = (fps > 0.0 && total > done).then(|| (total - done) / fps);
                        (i.phase, i.model, i.done, i.total, i.fps) = (phase, model, done, total, fps);
                    });
                    let _ = app.emit("queue", self.list());
                }
            };
            let job = Job { media: &item.media, pipeline: &item.pipeline, dest: &item.dest, work: &work, gpu: s.gpu, tile: s.tile, chunk: s.chunk };
            // A panic must fail this job, not silently stop the whole queue.
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine::run(&job, &ctl, &emit)));
            self.edit(id, |i| {
                i.seconds = t0.elapsed().as_secs_f64();
                i.eta = None;
                match res {
                    Ok(Ok(o)) => {
                        i.status = Status::Done;
                        i.phase = "Finished".into();
                        i.done = i.total;
                        i.log.push(format!("Finished: {} frames, {}x{}, {:.3} fps.", o.frames, o.width, o.height, o.rate.fps()));
                        i.notes = o.notes;
                    }
                    Ok(Err(_)) if ctl.cancel.load(Relaxed) => {
                        i.status = Status::Cancelled;
                        i.phase = "Cancelled".into();
                    }
                    Ok(Err(e)) => {
                        i.status = Status::Failed;
                        i.phase = "Failed".into();
                        i.log.push(format!("Error: {e:#}"));
                        i.error = Some(format!("{e:#}"));
                    }
                    Err(_) => {
                        i.status = Status::Failed;
                        i.phase = "Failed".into();
                        i.error = Some("An internal error stopped this job. Saved progress was kept.".into());
                    }
                }
            });
            self.inner.0.lock().unwrap().ctl = None;
            self.changed(&app);
        }
    }
}

/// Never overwrite an existing file or another job's output.
fn unique(p: PathBuf, taken: &[PathBuf]) -> PathBuf {
    if !p.exists() && !taken.contains(&p) {
        return p;
    }
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let ext = p.extension().unwrap_or_default().to_string_lossy().to_string();
    (2..).map(|n| p.with_file_name(format!("{stem} ({n}).{ext}"))).find(|c| !c.exists() && !taken.contains(c)).unwrap()
}
