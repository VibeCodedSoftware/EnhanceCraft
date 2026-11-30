import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ask, open, save } from "@tauri-apps/plugin-dialog";
import { create } from "zustand";

/* ---------- types mirrored from the Rust core ---------- */
export type Params = Record<string, number | boolean | string>;
export interface Rate { num: number; den: number }
export interface Media {
  path: string; name: string; size_bytes: number; container: string; duration: number; codec: string;
  width: number; height: number; sar: number; rate: Rate; variable_rate: boolean; frames: number; bitrate: number;
  pix_fmt: string; bit_depth: number; color_matrix: string; hdr: boolean; field_order: string;
  audio: { codec: string; sample_rate: number; channels: number }[];
}
export interface Problem { id: string; title: string; detail: string; severity: number }
export interface Analysis {
  brightness: number; dark_share: number; noise: number; chroma_noise: number; blocking: number; blur: number; motion: number;
  interlaced: number; field_order: string; animation: number; animation_confidence: string; problems: Problem[];
}
export type Mode = "auto" | "relative" | "manual";
export interface Stage { id: string; enabled: boolean; mode: Mode; model: string | null; params: Params; auto: Params }
export interface Output {
  size: string; scale: number; height: number; custom_width: number; custom_height: number; fit: string; container: string;
  codec: string; hardware: boolean; quality: number; bitrate_mbps: number; ten_bit: boolean; audio: string; tonemap: boolean;
  start: number | null; end: number | null;
}
export interface Pipeline { stages: Stage[]; output: Output }
export interface ParamSpec {
  key: string; label: string; help: string; type: "slider" | "toggle" | "choice"; default: number | boolean | string;
  min?: number; max?: number; step?: number; options?: [string, string][];
}
export interface StageSpec { id: string; label: string; category: string; help: string; engine: string; temporal: boolean; params: ParamSpec[] }
export interface Preset { id: string; label: string; group: string; help: string }
export interface Model {
  id: string; label: string; package: string; task: string; content: string; about: string; scales: number[];
  vram_hint_mb: number; speed: string; quality: string; installed: boolean;
}
export interface Package {
  id: string; label: string; version: string; url: string; file: string; bytes: number; sha256: string; license: string; source: string; installed: boolean;
}
export interface Library { models: Model[]; packages: Package[]; dir: string }
export interface Settings {
  output_dir: string; naming: string; gpu: number | null; tile: number; chunk: number; temp_dir: string; preview_seconds: number;
  ui_scale: number; container: string; codec: string; hardware_encoding: boolean;
}
export interface Job {
  id: number; media: Media; pipeline: Pipeline; dest: string; status: string; phase: string; model: string; done: number; total: number;
  fps: number; eta: number | null; error: string | null; notes: string[]; log: string[]; created: number; seconds: number;
}
export interface Issue { level: "error" | "warning"; stage: number | null; message: string }
export interface Check { issues: Issue[]; size: [number, number] | null; fps: number | null; values: Params[] }
export interface PreviewResult {
  original: string; enhanced: string; start: number; end: number; width: number; height: number; full: boolean; cached: boolean; label: string;
}
export interface Hardware {
  cpu: string; threads: number; ram_mb: number; gpus: { index: number | null; name: string; vram_mb: number | null }[]; encoders: string[]; backends: string[];
}
export interface Usage {
  cpu: number; ram_used_mb: number; ram_total_mb: number; gpu: number | null; vram_used_mb: number | null; vram_total_mb: number | null; disk_free: number | null;
}
export interface UserPreset { name: string; pipeline: Pipeline }

/** One imported video and everything the user chose for it. */
export interface Clip {
  media: Media; analysis: Analysis | null; analysisError: string | null; preset: string; quality: string; pipeline: Pipeline | null; check: Check | null;
  past: Pipeline[]; future: Pipeline[]; previews: PreviewResult[]; shown: number; selected: boolean; src: string | null; srcIsProxy: boolean;
}
export type View = "media" | "enhance" | "upscale" | "restoration" | "noise" | "interpolation" | "color" | "manual" | "batch" | "history" | "models" | "settings" | "help";

interface State {
  ready: boolean; fatal: string | null; view: View; clips: Clip[]; active: string | null; projectName: string; projectPath: string | null; dirty: boolean;
  version: string; stages: StageSpec[]; presets: Preset[]; userPresets: UserPreset[]; library: Library; settings: Settings | null; queue: Job[];
  hardware: Hardware | null; usage: Usage | null; analysing: Record<string, number>;
  previewing: { phase: string; model: string; done: number; total: number } | null;
  installing: { id: string; phase: string; done: number; total: number } | null;
  toast: { text: string; error: boolean } | null; half: boolean; log: string[];
}

export const useApp = create<State>(() => ({
  ready: false, fatal: null, view: "enhance", clips: [], active: null, projectName: "Untitled project", projectPath: null, dirty: false,
  version: "", stages: [], presets: [], userPresets: [], library: { models: [], packages: [], dir: "" }, settings: null, queue: [], hardware: null,
  usage: null, analysing: {}, previewing: null, installing: null, toast: null, half: false, log: [],
}));
const set = useApp.setState;
const get = useApp.getState;

let toastTimer = 0;
export function toast(text: string, error = false) {
  clearTimeout(toastTimer);
  set({ toast: { text, error } });
  toastTimer = window.setTimeout(() => set({ toast: null }), error ? 9000 : 4000);
}
/** Call the backend and show any failure, so nothing fails silently. */
async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T | undefined> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    if (String(e) !== "cancelled") toast(String(e), true);
    return undefined;
  }
}
export const activeClip = (s: State) => s.clips.find((c) => c.media.path === s.active) ?? null;
const patch = (path: string, f: (c: Clip) => Partial<Clip>) =>
  set((s) => ({ clips: s.clips.map((c) => (c.media.path === path ? { ...c, ...f(c) } : c)) }));
const clone = <T,>(v: T): T => structuredClone(v);

/* ---------- start-up ---------- */
let started = false;
export async function boot() {
  if (started) return;
  started = true;
  try {
    await listen<Job[]>("queue", (e) => {
      const before = get().queue;
      for (const j of e.payload) {
        const old = before.find((b) => b.id === j.id);
        if (old && old.status !== j.status && j.status === "done") toast(`Finished: ${j.media.name}`);
        if (old && old.status !== j.status && j.status === "failed") toast(`${j.media.name}: ${j.error}`, true);
      }
      set({ queue: e.payload });
    });
    await listen<{ path: string; progress: number }>("analysis", (e) =>
      set((s) => ({ analysing: e.payload.path in s.analysing ? { ...s.analysing, [e.payload.path]: e.payload.progress } : s.analysing })));
    await listen<{ log?: string; phase: string; model: string; done: number; total: number }>("preview", (e) => {
      if (e.payload.log) set((s) => ({ log: [...s.log, e.payload.log!].slice(-200) }));
      else if (get().previewing) set({ previewing: e.payload });
    });
    await listen<{ id: string; progress: { phase: string; done: number; total: number } }>("install", (e) =>
      set({ installing: { id: e.payload.id, ...e.payload.progress } }));
    await listen<string>("notice", (e) => toast(e.payload, true));
    const b = await invoke<any>("bootstrap");
    set({ ...b, ready: true });
    applyScale(b.settings.ui_scale);
    if (!b.library.packages.find((p: Package) => p.id === "ffmpeg")?.installed) {
      set({ view: "models" });
      toast("FFmpeg isn't installed yet. Install it here to begin.", true);
    }
    set({ hardware: (await call<Hardware>("get_hardware")) ?? null });
    const poll = async () => {
      if (!document.hidden) {
        // Quiet on failure: a missed reading isn't worth interrupting anyone.
        try { set({ usage: await invoke<Usage>("get_usage") }); } catch { set({ usage: null }); }
      }
      window.setTimeout(poll, 2000);
    };
    void poll();
  } catch (e) {
    set({ fatal: String(e) });
  }
}
async function applyScale(z: number) {
  const { getCurrentWebview } = await import("@tauri-apps/api/webview");
  await getCurrentWebview().setZoom(z).catch(() => undefined);
}

/* ---------- media ---------- */
const VIDEO = ["avi", "mp4", "mov", "mkv", "webm", "mpg", "mpeg", "vob", "m2v", "ts", "m2ts", "mts", "dv", "wmv", "flv", "3gp", "m4v", "ogv", "asf", "mxf"];

export async function pickMedia() {
  const r = await open({ multiple: true, filters: [{ name: "Video", extensions: VIDEO }, { name: "All files", extensions: ["*"] }] });
  if (r) await importPaths(r);
}
export async function importPaths(paths: string[]) {
  const project = paths.find((p) => p.toLowerCase().endsWith(".ecproj"));
  if (project) return openProject(project);
  for (const path of paths) {
    if (get().clips.some((c) => c.media.path === path)) {
      set({ active: path });
      continue;
    }
    const media = await call<Media>("import_media", { path });
    if (!media) continue;
    set((s) => ({ clips: [...s.clips, newClip(media)], active: media.path, dirty: true }));
    void loadSource(media);
    await analyse(media.path);
  }
}
const newClip = (media: Media): Clip => ({
  media, analysis: null, analysisError: null, preset: "auto", quality: "balanced", pipeline: null, check: null, past: [], future: [], previews: [], shown: -1,
  selected: true, src: null, srcIsProxy: false,
});
async function loadSource(media: Media) {
  // Anything the built-in player might not decode gets a viewing copy. Exports always read the original.
  const p = await call<string>("proxy", { media });
  if (p) patch(media.path, () => ({ src: convertFileSrc(p), srcIsProxy: true }));
}
export async function analyse(path: string) {
  const clip = get().clips.find((c) => c.media.path === path);
  if (!clip || path in get().analysing) return;
  set((s) => ({ analysing: { ...s.analysing, [path]: 0 } }));
  try {
    const analysis = await invoke<Analysis>("analyze", { media: clip.media });
    patch(path, () => ({ analysis, analysisError: null }));
    const now = get().clips.find((c) => c.media.path === path);
    if (now && !now.pipeline) await applyPreset(path, "auto");
  } catch (e) {
    if (String(e) !== "cancelled") {
      patch(path, () => ({ analysisError: String(e) }));
      toast(String(e), true);
    }
  } finally {
    set((s) => {
      const { [path]: _, ...rest } = s.analysing;
      return { analysing: rest };
    });
  }
}
export function removeClip(path: string) {
  set((s) => {
    const clips = s.clips.filter((c) => c.media.path !== path);
    return { clips, active: s.active === path ? (clips[0]?.media.path ?? null) : s.active, dirty: true };
  });
}
export const selectClip = (path: string, selected: boolean) => patch(path, () => ({ selected }));

/* ---------- pipeline editing ---------- */
export async function applyPreset(path: string, preset: string) {
  const c = get().clips.find((x) => x.media.path === path);
  if (!c) return;
  const user = preset.startsWith("user:") ? get().userPresets.find((p) => `user:${p.name}` === preset) : undefined;
  if (user) {
    const p = clone(user.pipeline);
    // In and Out points belong to a clip, not to a preset.
    p.output.start = c.pipeline?.output.start ?? null;
    p.output.end = c.pipeline?.output.end ?? null;
    return commit(path, p, preset);
  }
  if (!c.analysis) return toast("Wait for the analysis to finish first.", true);
  const p = await call<Pipeline>("build_preset", { preset, quality: c.quality, media: c.media, analysis: c.analysis });
  if (!p) return;
  p.output.start = c.pipeline?.output.start ?? null;
  p.output.end = c.pipeline?.output.end ?? null;
  commit(path, p, preset);
}
/** Changing quality rebuilds the preset, so it can be undone like any other edit. */
export async function setQuality(path: string, quality: string) {
  patch(path, () => ({ quality }));
  const c = get().clips.find((x) => x.media.path === path);
  if (c) await applyPreset(path, c.preset);
}
let lastKey = "";
let lastAt = 0;
/** Record a change for undo. Rapid edits with the same key (a slider drag) become one step. */
function commit(path: string, next: Pipeline, preset?: string, key = "") {
  const join = key !== "" && key === lastKey && Date.now() - lastAt < 900;
  lastKey = key;
  lastAt = Date.now();
  patch(path, (c) => ({
    pipeline: next, preset: preset ?? c.preset,
    past: c.pipeline && !join ? [...c.past, c.pipeline].slice(-100) : c.past, future: [],
  }));
  set({ dirty: true });
  void recheck(path);
}
export function edit(f: (p: Pipeline) => void, key = "") {
  const c = activeClip(get());
  if (!c?.pipeline) return;
  const p = clone(c.pipeline);
  f(p);
  commit(c.media.path, p, undefined, key);
}
export function undo(redo = false) {
  const c = activeClip(get());
  const from = redo ? c?.future : c?.past;
  if (!c?.pipeline || !from?.length) return;
  lastKey = "";
  const target = from[from.length - 1];
  patch(c.media.path, () => ({
    pipeline: target,
    past: redo ? [...c.past, c.pipeline!] : c.past.slice(0, -1),
    future: redo ? c.future.slice(0, -1) : [...c.future, c.pipeline!],
  }));
  set({ dirty: true });
  void recheck(c.media.path);
}
let checkSeq = 0;
async function recheck(path: string) {
  const c = get().clips.find((x) => x.media.path === path);
  if (!c?.pipeline) return;
  const seq = ++checkSeq;
  const pipeline = c.pipeline;
  const check = await call<Check>("check", { media: c.media, pipeline });
  // Ignore answers about a pipeline that has since changed.
  if (check && (seq === checkSeq || get().clips.find((x) => x.media.path === path)?.pipeline === pipeline)) patch(path, () => ({ check }));
}
export async function addStage(id: string) {
  const c = activeClip(get());
  const spec = get().stages.find((s) => s.id === id);
  if (!c || !spec) return;
  const auto = c.analysis ? ((await call<Params>("stage_auto", { id, media: c.media, analysis: c.analysis })) ?? {}) : {};
  const task = spec.engine === "upscale" ? "upscale" : spec.engine === "interpolate" ? "interpolate" : null;
  const options = get().library.models.filter((m) => m.task === task && m.installed);
  const want = (c.analysis?.animation ?? 0) > 0.6 ? "Anime" : "Live";
  const model = task ? ((options.find((m) => m.content.startsWith(want)) ?? options[0])?.id ?? null) : null;
  edit((p) => {
    const stage: Stage = { id, enabled: true, mode: "auto", model, params: {}, auto };
    // Put it where it's allowed: temporal stages go before the first AI stage.
    const order = ["deinterlace", "lowlight", "stabilize", "denoise", "analog", "decompress", "upscale", "sharpen", "color", "interpolate", "grain"];
    const at = p.stages.findIndex((s) => order.indexOf(s.id) > order.indexOf(id));
    if (at < 0) p.stages.push(stage);
    else p.stages.splice(at, 0, stage);
  });
}
/** Copy the active clip's pipeline to other clips, keeping each one's own In and Out points. */
export function applyToSelected() {
  const c = activeClip(get());
  if (!c?.pipeline) return;
  const others = get().clips.filter((x) => x.selected && x !== c);
  for (const o of others) {
    const p = clone(c.pipeline);
    p.output.start = o.pipeline?.output.start ?? null;
    p.output.end = o.pipeline?.output.end ?? null;
    commit(o.media.path, p, c.preset);
  }
  toast(others.length ? `Settings copied to ${others.length} video(s).` : "Select other videos first.", !others.length);
}
export async function presetForSelected(preset: string) {
  for (const c of get().clips.filter((x) => x.selected)) await applyPreset(c.media.path, preset);
}

/* ---------- previews ---------- */
export async function makePreview(start: number, end: number) {
  const c = activeClip(get());
  if (!c?.pipeline || get().previewing) return;
  const path = c.media.path;
  const main = c.pipeline.stages.find((s) => s.enabled && s.model);
  const model = get().library.models.find((m) => m.id === main?.model)?.label;
  const name = model ?? get().presets.find((p) => p.id === c.preset)?.label ?? "Preview";
  set({ previewing: { phase: "Starting", model: "", done: 0, total: 0 } });
  const r = await call<Omit<PreviewResult, "label">>("preview", { media: c.media, pipeline: c.pipeline, start, end, half: get().half });
  set({ previewing: null });
  if (!r) return;
  const n = (get().clips.find((x) => x.media.path === path)?.previews.length ?? 0) + 1;
  const made: PreviewResult = { ...r, original: convertFileSrc(r.original), enhanced: convertFileSrc(r.enhanced), label: `${n}. ${name}` };
  patch(path, (x) => {
    const at = x.previews.findIndex((p) => p.enhanced === made.enhanced);
    return at >= 0 ? { shown: at } : { previews: [...x.previews, made], shown: x.previews.length };
  });
}
export const cancelPreview = () => call("cancel_preview");
export const showPreview = (path: string, shown: number) => patch(path, () => ({ shown }));
export const closePreview = (path: string, i: number) =>
  patch(path, (c) => ({ previews: c.previews.filter((_, k) => k !== i), shown: c.shown === i ? -1 : c.shown > i ? c.shown - 1 : c.shown }));
export async function saveSnapshot(path: string, time: number, name: string) {
  const dest = await save({ defaultPath: `${name}.png`, filters: [{ name: "PNG image", extensions: ["png"] }] });
  if (dest && (await call("snapshot", { path, time, dest })) !== undefined) toast("Snapshot saved.");
}
export const exactFrame = (path: string, time: number) => invoke<ArrayBuffer>("frame", { path, time });

/* ---------- queue ---------- */
export async function exportClips(all: boolean, choose = false) {
  const list = all ? get().clips.filter((c) => c.selected) : [activeClip(get())].filter((c): c is Clip => !!c);
  const ready = list.filter((c) => c.pipeline);
  if (!ready.length) return toast("Nothing is ready to export yet.", true);
  if (ready.length < list.length && !(await ask(`${list.length - ready.length} video(s) haven't been analysed and will be skipped. Continue?`, { title: "Export" }))) return;
  let dest: string | null = null;
  if (choose && ready.length === 1) {
    const ext = ready[0].pipeline!.output.container;
    dest = await save({ defaultPath: ready[0].media.name.replace(/\.[^.]+$/, "") + `_enhanced.${ext}`, filters: [{ name: ext.toUpperCase(), extensions: [ext] }] });
    if (!dest) return;
  }
  const n = await call<number>("enqueue", { jobs: ready.map((c) => ({ media: c.media, pipeline: c.pipeline, preset: c.preset.replace("user:", ""), dest })) });
  if (n) toast(`${n} job(s) added to the queue.`);
}
export const queueAction = (id: number, action: string) => call("queue_action", { id, action });
export async function removeJob(j: Job) {
  const keeps = ["failed", "interrupted", "cancelled"].includes(j.status);
  if (keeps && !(await ask("Remove this job? Any saved progress will be deleted, so it can't be resumed. Finished videos are never deleted.", { title: "Remove job", kind: "warning" }))) return;
  await queueAction(j.id, "remove");
}
export const reveal = (path: string) => call("reveal", { path });

/* ---------- models ---------- */
export async function installPackage(p: Package) {
  const mb = (p.bytes / 1e6).toFixed(0);
  if (!(await ask(`Download ${p.file} (${mb} MB) from ${new URL(p.url).host}?\n\nLicense: ${p.license}\nIt's checked against a pinned SHA-256 checksum before it's installed.`, { title: `Install ${p.label}` }))) return;
  set({ installing: { id: p.id, phase: "Starting", done: 0, total: p.bytes } });
  const library = await call<Library>("install_package", { id: p.id });
  set(library ? { installing: null, library } : { installing: null });
  if (!library) return;
  toast(`${p.label} is installed.`);
  for (const c of get().clips) void recheck(c.media.path);
  set({ hardware: (await call<Hardware>("get_hardware")) ?? get().hardware });
}
export const cancelInstall = () => call("cancel_install");
export async function removePackage(p: Package) {
  if (get().queue.some((j) => ["running", "paused"].includes(j.status))) return toast("Wait for the current job to finish first.", true);
  if (!(await ask(`Remove ${p.label} and its downloaded file? You can download it again later.`, { title: "Remove", kind: "warning" }))) return;
  const library = await call<Library>("remove_package", { id: p.id });
  if (!library) return;
  set({ library });
  for (const c of get().clips) void recheck(c.media.path);
}
export const testModel = (id: string) => call<number>("test_model", { id });

/* ---------- settings, presets and projects ---------- */
export async function saveSettings(p: Partial<Settings>) {
  const cur = get().settings;
  if (!cur) return;
  const settings = await call<Settings>("save_settings", { settings: { ...cur, ...p } });
  if (!settings) return;
  set({ settings });
  if (p.ui_scale) void applyScale(settings.ui_scale);
}
export const pickFolder = () => open({ directory: true });
export const cacheInfo = (clear: boolean) => call<number>("cache_info", { clear });

async function storePresets(userPresets: UserPreset[]) {
  if ((await call("save_user_presets", { presets: userPresets })) !== undefined) set({ userPresets });
}
export async function savePreset(name: string) {
  const c = activeClip(get());
  const n = name.trim();
  if (!c?.pipeline || !n) return;
  const pipeline = clone(c.pipeline);
  pipeline.output.start = pipeline.output.end = null;
  await storePresets([...get().userPresets.filter((p) => p.name !== n), { name: n, pipeline }]);
  patch(c.media.path, () => ({ preset: `user:${n}` }));
  toast(`Preset "${n}" saved.`);
}
export async function deletePreset(name: string) {
  if (await ask(`Delete the preset "${name}"?`, { title: "Delete preset", kind: "warning" })) await storePresets(get().userPresets.filter((p) => p.name !== name));
}
export async function exportPreset(p: UserPreset) {
  const path = await save({ defaultPath: `${p.name}.ecpreset`, filters: [{ name: "EnhanceCraft preset", extensions: ["ecpreset"] }] });
  if (path && (await call("save_doc", { path, doc: { kind: "preset", version: 1, ...p } })) !== undefined) toast("Preset exported.");
}
const isPipeline = (p: any): p is Pipeline => !!p && Array.isArray(p.stages) && p.stages.every((s: any) => typeof s?.id === "string" && s.params) && !!p.output;
export async function importPreset() {
  const path = await open({ filters: [{ name: "EnhanceCraft preset", extensions: ["ecpreset"] }] });
  if (!path) return;
  const d = await call<any>("load_doc", { path });
  if (!d) return;
  if (d.kind !== "preset" || typeof d.name !== "string" || !isPipeline(d.pipeline)) return toast("That isn't a valid EnhanceCraft preset.", true);
  await storePresets([...get().userPresets.filter((p) => p.name !== d.name), { name: d.name, pipeline: d.pipeline }]);
  toast(`Preset "${d.name}" imported.`);
}
export async function saveProject(as = false) {
  const s = get();
  let path = s.projectPath;
  if (!path || as) path = await save({ defaultPath: `${s.projectName}.ecproj`, filters: [{ name: "EnhanceCraft project", extensions: ["ecproj"] }] });
  if (!path) return;
  // Projects refer to source videos; they never copy them.
  const doc = {
    kind: "project", version: 1, name: s.projectName, saved: new Date().toISOString(), active: s.active,
    clips: s.clips.map((c) => ({ path: c.media.path, preset: c.preset, quality: c.quality, pipeline: c.pipeline, analysis: c.analysis })),
  };
  if ((await call("save_doc", { path, doc })) !== undefined) {
    set({ projectPath: path, dirty: false });
    toast("Project saved.");
  }
}
export async function openProject(given?: string) {
  if (get().dirty && get().clips.length && !(await ask("Open another project? Unsaved changes will be lost.", { title: "Open project", kind: "warning" }))) return;
  const path = given ?? (await open({ filters: [{ name: "EnhanceCraft project", extensions: ["ecproj"] }] }));
  if (!path) return;
  const d = await call<any>("load_doc", { path });
  if (!d) return;
  if (d.kind !== "project" || !Array.isArray(d.clips)) return toast("That isn't a valid EnhanceCraft project.", true);
  const clips: Clip[] = [];
  const missing: string[] = [];
  for (const c of d.clips) {
    try {
      const media = await invoke<Media>("import_media", { path: c.path });
      clips.push({ ...newClip(media), preset: c.preset ?? "auto", quality: c.quality ?? "balanced", pipeline: isPipeline(c.pipeline) ? c.pipeline : null, analysis: c.analysis ?? null });
    } catch {
      missing.push(String(c.path));
    }
  }
  set({
    clips, projectPath: path, projectName: String(d.name ?? "Project"), dirty: false,
    active: clips.some((c) => c.media.path === d.active) ? d.active : (clips[0]?.media.path ?? null),
  });
  for (const c of clips) {
    void loadSource(c.media);
    if (c.pipeline) void recheck(c.media.path);
    if (!c.analysis) void analyse(c.media.path);
  }
  if (missing.length) toast(`Couldn't open: ${missing.join(", ")}. The files may have been moved or be on a disconnected drive.`, true);
}

/* ---------- formatting ---------- */
export const fpsOf = (r: Rate) => r.num / r.den;
export function timecode(t: number, fps: number) {
  const total = Math.max(0, Math.round(t * fps));
  const base = Math.round(fps);
  const p = (n: number) => String(n).padStart(2, "0");
  const s = Math.floor(total / base);
  return `${p(Math.floor(s / 3600))}:${p(Math.floor(s / 60) % 60)}:${p(s % 60)}:${p(total % base)}`;
}
export function duration(s: number) {
  if (!Number.isFinite(s)) return "";
  if (s < 60) return `${Math.max(1, Math.round(s))} s`;
  const m = Math.round(s / 60);
  return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60} min`;
}
export const bytes = (n: number) => (n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : `${(n / 1e6).toFixed(1)} MB`);
