import { ArrowDown, ArrowUp, Download, FolderOpen, Pause, Play, RotateCcw, Timer, Trash2, Upload, X } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import { CODECS, CODEC_NAME, Field, Message } from "./Controls";
import {
  applyToSelected, bytes, cacheInfo, cancelInstall, duration, exportClips, fpsOf, installPackage, pickFolder, pickMedia, presetForSelected, queueAction,
  removeClip, removeJob, removePackage, reveal, saveSettings, selectClip, testModel, timecode, useApp, type Job,
} from "./store";

const ACTIVE = ["queued", "running", "paused"];
const STATUS: Record<string, string> = {
  queued: "Waiting", running: "Running", paused: "Paused", done: "Finished", failed: "Failed", cancelled: "Cancelled", interrupted: "Interrupted",
};

/* ---------- media ---------- */
export function MediaLibrary() {
  const clips = useApp((s) => s.clips);
  const analysing = useApp((s) => s.analysing);
  return (
    <>
      <header className="ph"><h2>Media Library</h2><button className="primary" onClick={pickMedia}><Upload size={14} /> Import videos</button></header>
      {clips.length === 0 && <p className="help">No videos yet. Drop files anywhere in this window, or choose Import videos.</p>}
      <div className="media">
        {clips.map((c) => {
          const m = c.media;
          return (
            <article key={m.path} className="card pad">
              <div className="row"><b className="ellipsis" title={m.path}>{m.name}</b><span className="grow" />
                <button title="Remove from project (the file isn't deleted)" aria-label={`Remove ${m.name}`} onClick={() => removeClip(m.path)}><X size={14} /></button></div>
              <dl>
                <dt>Picture</dt><dd>{m.width}×{m.height}{Math.abs(m.sar - 1) > 0.01 ? `, shown at ${Math.round(m.width * m.sar)}×${m.height}` : ""}</dd>
                <dt>Frame rate</dt><dd>{+fpsOf(m.rate).toFixed(3)} fps{m.variable_rate ? " (variable)" : ""}</dd>
                <dt>Length</dt><dd>{timecode(m.duration, fpsOf(m.rate))}</dd>
                <dt>Video</dt><dd>{m.codec}, {m.bit_depth}-bit, {(m.bitrate / 1e6).toFixed(1)} Mbps</dd>
                <dt>Colour</dt><dd>{m.hdr ? "HDR" : "SDR"}, {m.color_matrix || "untagged"}</dd>
                <dt>Scan type</dt><dd>{m.field_order || "not stated in file"}</dd>
                <dt>Audio</dt><dd>{m.audio.map((a) => `${a.codec} ${a.sample_rate / 1000} kHz, ${a.channels} ch`).join("; ") || "none"}</dd>
                <dt>Size</dt><dd>{bytes(m.size_bytes)}</dd>
              </dl>
              <div className="row">
                <span className="dim">{m.path in analysing ? "Analysing…" : c.analysis ? `${c.analysis.problems.length} finding(s)` : "Not analysed"}</span>
                <span className="grow" />
                <button onClick={() => useApp.setState({ active: m.path, view: "enhance" })}>Open</button>
              </div>
            </article>
          );
        })}
      </div>
    </>
  );
}

/* ---------- batch ---------- */
export function Batch() {
  const clips = useApp((s) => s.clips);
  const presets = useApp((s) => s.presets);
  const user = useApp((s) => s.userPresets);
  const active = useApp((s) => s.active);
  const [preset, setPreset] = useState("auto");
  const n = clips.filter((c) => c.selected).length;
  const errors = clips.some((c) => c.selected && c.check?.issues.some((i) => i.level === "error"));
  return (
    <>
      <header className="ph"><h2>Batch Processing</h2><button onClick={pickMedia}><Upload size={14} /> Add videos</button></header>
      <div className="row wrap">
        <select aria-label="Preset for the selected videos" value={preset} onChange={(e) => setPreset(e.target.value)}>
          {presets.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
          {user.map((p) => <option key={p.name} value={`user:${p.name}`}>{p.name}</option>)}
        </select>
        <button disabled={!n} onClick={() => presetForSelected(preset)}>Apply preset to {n} selected</button>
        <button disabled={!active || !clips.find((c) => c.media.path === active)?.pipeline} onClick={applyToSelected}>Copy the current video's settings</button>
        <span className="grow" />
        <button className="primary" disabled={!n || errors} title={errors ? "Fix the videos marked with problems first" : ""} onClick={() => exportClips(true)}>Add {n} to queue</button>
      </div>
      <p className="help">Each video keeps its own pipeline and its own In and Out points. Jobs run one at a time so they don't compete for GPU memory.</p>
      <table>
        <thead><tr><th /><th>Video</th><th>Preset</th><th>Output</th><th>Status</th><th /></tr></thead>
        <tbody>
          {clips.map((c) => {
            const errs = c.check?.issues.filter((i) => i.level === "error") ?? [];
            return (
              <tr key={c.media.path}>
                <td><input type="checkbox" aria-label={`Select ${c.media.name}`} checked={c.selected} onChange={(e) => selectClip(c.media.path, e.target.checked)} /></td>
                <td className="ellipsis" title={c.media.path}>{c.media.name}</td>
                <td>{presets.find((p) => p.id === c.preset)?.label ?? c.preset.replace("user:", "")}</td>
                <td>{c.check?.size ? `${c.check.size[0]}×${c.check.size[1]} ${c.pipeline?.output.container.toUpperCase()}` : ""}</td>
                <td className={errs.length ? "err" : ""} title={errs.map((e) => e.message).join("\n")}>
                  {errs.length ? errs[0].message : c.pipeline ? "Ready" : c.analysisError ? "Analysis failed" : "Analysing"}</td>
                <td><button onClick={() => useApp.setState({ active: c.media.path, view: "enhance" })}>Edit</button></td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </>
  );
}

/* ---------- queue and history ---------- */
function JobRow({ j, history }: { j: Job; history?: boolean }) {
  const busy = j.status === "running" || j.status === "paused";
  const pct = j.total > 0 ? Math.min(100, (j.done / j.total) * 100) : 0;
  const B = ({ a, t, children }: { a: string; t: string; children: ReactNode }) => <button title={t} aria-label={t} onClick={() => queueAction(j.id, a)}>{children}</button>;
  return (
    <div className={`job ${j.status}`}>
      <div className="row">
        <b className="ellipsis" title={j.dest}>{j.media.name}</b>
        <span className={`pill ${j.status}`}>{STATUS[j.status]}</span>
        <span className="dim">{busy ? [j.phase, j.model].filter(Boolean).join(" · ") : j.status === "done" ? `took ${duration(j.seconds)}` : ""}</span>
        <span className="grow" />
        {busy && j.total > 0 && <span className="num">{pct.toFixed(1)}%</span>}
        {busy && j.fps > 0 && <span className="num">{j.fps.toFixed(2)} fps</span>}
        {j.status === "running" && <span className="num" title="Based on the current phase only">{j.eta ? `about ${duration(j.eta)} left in this phase` : ""}</span>}
        {j.status === "running" && <B a="pause" t="Pause"><Pause size={13} /></B>}
        {j.status === "paused" && <B a="resume" t="Resume"><Play size={13} /></B>}
        {j.status === "queued" && <><B a="up" t="Move up"><ArrowUp size={13} /></B><B a="down" t="Move down"><ArrowDown size={13} /></B></>}
        {ACTIVE.includes(j.status) && <B a="cancel" t="Cancel (saved progress is kept)"><X size={13} /></B>}
        {["failed", "cancelled", "interrupted"].includes(j.status) && <B a="retry" t="Retry, continuing from saved progress where possible"><RotateCcw size={13} /></B>}
        {j.status === "done" && <button title="Show in folder" aria-label="Show in folder" onClick={() => reveal(j.dest)}><FolderOpen size={13} /></button>}
        {!busy && <button title="Remove from list" aria-label="Remove from list" onClick={() => removeJob(j)}><Trash2 size={13} /></button>}
      </div>
      {busy && <progress value={j.total > 0 ? j.done : undefined} max={j.total || undefined} />}
      {j.error && <Message level="error" text={j.error} />}
      {history && <div className="dim ellipsis" title={j.dest}>{j.dest} · {new Date(j.created).toLocaleString()}</div>}
      {history && j.notes.map((n) => <Message key={n} level="warning" text={n} />)}
    </div>
  );
}
export function HistoryView() {
  const jobs = useApp((s) => s.queue).filter((j) => !ACTIVE.includes(j.status)).sort((a, b) => b.created - a.created);
  return (
    <>
      <header className="ph"><h2>Export History</h2></header>
      {jobs.length === 0 && <p className="help">Finished, failed and cancelled exports appear here.</p>}
      {jobs.map((j) => <JobRow key={j.id} j={j} history />)}
    </>
  );
}
function Meter({ label, value, text }: { label: string; value: number | null; text: string }) {
  return (
    <div className="meter" title={value === null ? `${label}: not available on this GPU` : `${label}: ${text}`}>
      <span>{label}</span><i><b style={{ width: `${Math.min(100, value ?? 0)}%` }} /></i><span className="num">{value === null ? "n/a" : text}</span>
    </div>
  );
}
export function BottomPanel({ open, toggle }: { open: boolean; toggle: ReactNode }) {
  const [tab, setTab] = useState<"queue" | "log">("queue");
  const queue = useApp((s) => s.queue);
  const u = useApp((s) => s.usage);
  const previewLog = useApp((s) => s.log);
  const active = queue.filter((j) => ACTIVE.includes(j.status));
  const recent = queue.filter((j) => ["failed", "interrupted"].includes(j.status));
  const running = queue.find((j) => j.status === "running" || j.status === "paused");
  const logged = running ?? [...queue].reverse().find((j) => j.log.length);
  const gb = (v: number) => (v / 1024).toFixed(1);
  return (
    <>
      <header>
        <button className={tab === "queue" ? "on" : ""} onClick={() => setTab("queue")}>Queue ({active.length})</button>
        <button className={tab === "log" ? "on" : ""} onClick={() => setTab("log")}>Log</button>
        {!open && running && <span className="dim ellipsis">{running.media.name}: {running.phase} {running.total > 0 ? `${((running.done / running.total) * 100).toFixed(0)}%` : ""}</span>}
        <span className="grow" />
        <Meter label="CPU" value={u ? u.cpu : null} text={`${u?.cpu.toFixed(0)}%`} />
        <Meter label="RAM" value={u ? (u.ram_used_mb / u.ram_total_mb) * 100 : null} text={u ? `${gb(u.ram_used_mb)} GB` : ""} />
        <Meter label="GPU" value={u?.gpu ?? null} text={`${u?.gpu?.toFixed(0)}%`} />
        <Meter label="VRAM" value={u?.vram_used_mb != null && u.vram_total_mb ? (u.vram_used_mb / u.vram_total_mb) * 100 : null} text={u?.vram_used_mb != null ? `${gb(u.vram_used_mb)} GB` : ""} />
        {u?.disk_free != null && <span className={u.disk_free < 1e10 ? "err num" : "dim num"} title="Free space on the temporary-files drive">{bytes(u.disk_free)} free</span>}
        {toggle}
      </header>
      {open && (
        <div className="content">
          {tab === "queue" && (
            <>
              {active.length + recent.length === 0 && <p className="help">The queue is empty. Export a video to add it here.</p>}
              {active.map((j) => <JobRow key={j.id} j={j} />)}
              {recent.map((j) => <JobRow key={j.id} j={j} />)}
            </>
          )}
          {tab === "log" && (
            <pre>{logged?.log.length ? `${logged.media.name}\n${logged.log.join("\n")}\n` : ""}{previewLog.length ? `\nPreviews\n${previewLog.join("\n")}` : ""}{!logged?.log.length && !previewLog.length ? "Nothing has been logged yet." : ""}</pre>
          )}
        </div>
      )}
    </>
  );
}

/* ---------- models ---------- */
export function Models() {
  const lib = useApp((s) => s.library);
  const ins = useApp((s) => s.installing);
  const [results, setResults] = useState<Record<string, string>>({});
  const [testing, setTesting] = useState<string | null>(null);
  const test = async (id: string) => {
    setTesting(id);
    const r = await testModel(id);
    setTesting(null);
    setResults((x) => ({ ...x, [id]: r ? `${r.toFixed(1)} fps` : "Failed" }));
  };
  return (
    <>
      <header className="ph"><h2>Model Library</h2></header>
      <p className="help">Each download is checked against a pinned SHA-256 checksum, and nothing is installed if it doesn't match. Installed means the program and its model files were found on disk. VRAM figures are estimates. Stored in {lib.dir}</p>
      {lib.packages.map((p) => {
        const models = lib.models.filter((m) => m.package === p.id);
        const now = ins?.id === p.id ? ins : null;
        return (
          <section key={p.id} className="card pad">
            <div className="row">
              <b>{p.label}</b><span className={`pill ${p.installed ? "done" : ""}`}>{p.installed ? "Installed" : "Not installed"}</span>
              <span className="dim">Version {p.version} · {bytes(p.bytes)} download · {p.license}</span><span className="grow" />
              {now ? <button onClick={cancelInstall}>Cancel</button>
                : p.installed
                  ? <button disabled={!!ins || p.id === "ffmpeg"} title={p.id === "ffmpeg" ? "EnhanceCraft can't work without FFmpeg" : ""} onClick={() => removePackage(p)}><Trash2 size={13} /> Remove</button>
                  : <button className="primary" disabled={!!ins} onClick={() => installPackage(p)}><Download size={13} /> Install</button>}
            </div>
            {now && <><span className="dim">{now.phase} {now.phase === "Downloading" ? `${bytes(now.done)} of ${bytes(now.total)}` : ""}</span><progress value={now.phase === "Downloading" ? now.done : undefined} max={now.total} /></>}
            <p className="dim small">Source: {p.source}</p>
            {models.length > 0 && (
              <table>
                <thead><tr><th>Model</th><th>Best for</th><th>Scale</th><th>Speed</th><th>Quality</th><th>VRAM</th><th>Speed test (320×240)</th></tr></thead>
                <tbody>
                  {models.map((m) => (
                    <tr key={m.id}>
                      <td title={m.about}>{m.label}{p.installed && !m.installed && <span className="err"> files missing</span>}</td>
                      <td>{m.content}</td><td>{m.scales.length ? m.scales.map((s) => `${s}×`).join(" ") : "Any whole multiple"}</td>
                      <td>{m.speed}</td><td>{m.quality}</td><td>about {(m.vram_hint_mb / 1000).toFixed(1)} GB</td>
                      <td><button disabled={!m.installed || !!testing} onClick={() => test(m.id)}><Timer size={13} /> {testing === m.id ? "Testing…" : (results[m.id] ?? "Test")}</button></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>
        );
      })}
    </>
  );
}

/* ---------- settings ---------- */
export function SettingsView() {
  const s = useApp((x) => x.settings);
  const hw = useApp((x) => x.hardware);
  const [cache, setCache] = useState<number | undefined>();
  useEffect(() => { void cacheInfo(false).then(setCache); }, []);
  if (!s) return null;
  const folder = async (key: "output_dir" | "temp_dir") => {
    const d = await pickFolder();
    if (d) void saveSettings({ [key]: d });
  };
  const codecs = s.container ? CODECS[s.container] : Object.keys(CODEC_NAME);
  return (
    <div className="settings">
      <header className="ph"><h2>Settings</h2></header>
      <section className="card pad"><h3>Hardware</h3>
        {hw ? (
          <dl>
            <dt>Processor</dt><dd>{hw.cpu} ({hw.threads} threads)</dd><dt>Memory</dt><dd>{(hw.ram_mb / 1024).toFixed(0)} GB</dd>
            {hw.gpus.map((g) => <div key={g.name} className="contents"><dt>GPU {g.index ?? ""}</dt><dd>{g.name}{g.vram_mb ? `, ${(g.vram_mb / 1024).toFixed(0)} GB` : ""}</dd></div>)}
            <dt>Processing</dt><dd>{hw.backends.join("; ")}</dd><dt>Hardware encoders (tested)</dt><dd>{hw.encoders.join(", ") || "none working"}</dd>
          </dl>
        ) : <p className="help">Checking…</p>}
      </section>
      <section className="card pad"><h3>Processing</h3>
        <Field label="GPU for AI models">
          <select value={s.gpu ?? ""} onChange={(e) => saveSettings({ gpu: e.target.value === "" ? null : +e.target.value })}>
            <option value="">Automatic</option>{hw?.gpus.filter((g) => g.index !== null).map((g) => <option key={g.index} value={g.index!}>{g.name}</option>)}
          </select>
        </Field>
        <Field label="GPU memory use" help="Smaller tiles use less memory but run slower. If memory runs out, smaller tiles are tried automatically.">
          <select value={s.tile} onChange={(e) => saveSettings({ tile: +e.target.value })}>
            <option value={0}>Automatic</option><option value={400}>400-pixel tiles</option><option value={200}>200-pixel tiles</option><option value={100}>Low VRAM (100-pixel tiles)</option>
            {![0, 400, 200, 100].includes(s.tile) && <option value={s.tile}>{s.tile}-pixel tiles</option>}
          </select>
        </Field>
        <Field label="Save progress every" help="AI jobs resume from the last saved point. Shorter uses less temporary space.">
          <select value={s.chunk} onChange={(e) => saveSettings({ chunk: +e.target.value })}>{[...new Set([24, 48, 96, 192, s.chunk])].sort((a, b) => a - b).map((n) => <option key={n} value={n}>{n} frames</option>)}</select>
        </Field>
        <Field label="Temporary files"><span className="pair"><span className="ellipsis" title={s.temp_dir}>{s.temp_dir || "Default"}</span><button onClick={() => folder("temp_dir")}>Change</button>{s.temp_dir && <button onClick={() => saveSettings({ temp_dir: "" })}>Reset</button>}</span></Field>
        <p className="help">Change this only while the queue is empty. Saved job progress stays in the old folder.</p>
        <Field label="Preview and viewing files"><span className="pair"><span>{cache === undefined ? "…" : bytes(cache)}</span><button onClick={() => cacheInfo(true).then(setCache)}>Clear</button></span></Field>
      </section>
      <section className="card pad"><h3>Export defaults</h3>
        <Field label="Save videos in"><span className="pair"><span className="ellipsis" title={s.output_dir}>{s.output_dir || "Same folder as the source"}</span><button onClick={() => folder("output_dir")}>Change</button>{s.output_dir && <button onClick={() => saveSettings({ output_dir: "" })}>Reset</button>}</span></Field>
        <Field label="File name" help="{name} is the source name and {preset} is the preset. Existing files are never overwritten."><input defaultValue={s.naming} onBlur={(e) => saveSettings({ naming: e.target.value })} /></Field>
        <Field label="File type">
          <select value={s.container} onChange={(e) => { const c = e.target.value; void saveSettings({ container: c, codec: c && !CODECS[c].includes(s.codec) ? CODECS[c][0] : s.codec }); }}>
            <option value="">Automatic (keeps original audio)</option>{Object.keys(CODECS).map((c) => <option key={c} value={c}>{c.toUpperCase()}</option>)}
          </select>
        </Field>
        <Field label="Video codec"><select value={s.codec} onChange={(e) => saveSettings({ codec: e.target.value })}>{codecs.map((c) => <option key={c} value={c}>{CODEC_NAME[c]}</option>)}</select></Field>
        <Field label="Use hardware encoding when available"><input type="checkbox" className="switch" checked={s.hardware_encoding} onChange={(e) => saveSettings({ hardware_encoding: e.target.checked })} /></Field>
      </section>
      <section className="card pad"><h3>Interface</h3>
        <Field label="Interface size"><select value={s.ui_scale} onChange={(e) => saveSettings({ ui_scale: +e.target.value })}>{[0.8, 0.9, 1, 1.1, 1.25, 1.5].map((z) => <option key={z} value={z}>{Math.round(z * 100)}%</option>)}</select></Field>
        <Field label="Preview length"><select value={s.preview_seconds} onChange={(e) => saveSettings({ preview_seconds: +e.target.value })}>{[0.5, 1, 2, 3, 5, 10].map((n) => <option key={n} value={n}>{n} s</option>)}</select></Field>
        <p className="help">Not available yet: other themes and languages, desktop notifications, start-up options, and running several jobs at once.</p>
      </section>
    </div>
  );
}

/* ---------- help ---------- */
export function Help() {
  const v = useApp((s) => s.version);
  const packages = useApp((s) => s.library.packages);
  return (
    <div className="settings">
      <header className="ph"><img src="/logo.png" alt="" width={40} /><h2>EnhanceCraft {v}</h2></header>
      <section className="card pad"><h3>Quick start</h3>
        <ol><li>Drop a video into the window. It's analysed automatically, and a pipeline is recommended.</li><li>Press Preview to render a short range with the real engine. Use the divider to compare it with the original.</li><li>Change the preset or any stage, then preview again. Each preview gets its own tab.</li><li>Press Export. The job runs in the queue below.</li></ol>
      </section>
      <section className="card pad"><h3>Tips</h3>
        <ul>
          <li><b>Very dark footage:</b> use Low-Light Recovery first. AI upscalers can turn noise into false texture.</li>
          <li><b>Trails behind moving things:</b> raise Motion rejection. This keeps motion cleaner but leaves more grain there.</li>
          <li><b>Plastic-looking faces:</b> raise Recover original detail, or use Waifu2x Photo or Natural Enhancement.</li>
          <li><b>Use the original file:</b> converted or shared copies have usually lost detail that can't be recovered.</li>
          <li><b>Motion judders after deinterlacing:</b> switch the field order.</li>
        </ul>
      </section>
      <section className="card pad"><h3>Keyboard shortcuts</h3>
        <dl><dt>Space</dt><dd>Play or pause</dd><dt>Left / Right</dt><dd>One frame (with Shift, ten frames)</dd><dt>Home / End</dt><dd>Go to the start or end</dd><dt>I / O</dt><dd>Mark In or Out</dd><dt>F</dt><dd>Fit to window</dd><dt>Ctrl+I / O / S</dt><dd>Import videos, open project, save project</dd><dt>Ctrl+Z / Ctrl+Y</dt><dd>Undo or redo</dd></dl>
      </section>
      <section className="card pad"><h3>What it can't do</h3>
        <ul>
          <li>AI models create plausible detail. They can't recover faces, text or objects the camera didn't capture.</li>
          <li>AI upscaling works on one frame at a time, so fine texture can flicker. Preview moving shots before exporting.</li>
          <li>Motion blur that was recorded can't be reliably removed.</li>
          <li>Output is SDR.</li>
        </ul>
      </section>
      <section className="card pad"><h3>Open-source software</h3>
        <p className="help">These run as separate programs under their own licenses. Interface conventions were informed by FilmCraft (MIT or Apache-2.0); none of its code or branding is included.</p>
        <dl>{packages.map((p) => <div key={p.id} className="contents"><dt>{p.label}</dt><dd>{p.license}. {p.source}</dd></div>)}</dl>
      </section>
    </div>
  );
}
