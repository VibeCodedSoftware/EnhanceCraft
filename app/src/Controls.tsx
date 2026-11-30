import { ChevronDown, ChevronRight, ChevronUp, CircleAlert, Download, FileUp, Plus, RotateCcw, Save, Trash2, TriangleAlert } from "lucide-react";
import { useState, type ReactNode } from "react";
import {
  activeClip, addStage, analyse, applyPreset, deletePreset, edit, exportClips, exportPreset, importPreset, savePreset, setQuality, useApp,
  type Mode, type Output, type ParamSpec, type Params, type Stage, type StageSpec,
} from "./store";

const CATEGORY: Record<string, string[]> = { upscale: ["upscale"], restoration: ["restoration"], noise: ["noise"], interpolation: ["interpolation"], color: ["color"] };

export function Field({ label, help, children }: { label: string; help?: string; children: ReactNode }) {
  return <label className="field" title={help}><span>{label}</span>{children}</label>;
}
function Slider({ label, help, min, max, step, value, onChange, onReset, suffix = "" }: {
  label: string; help?: string; min: number; max: number; step: number; value: number; onChange: (v: number) => void; onReset?: () => void; suffix?: string;
}) {
  const digits = step >= 1 ? 0 : step >= 0.1 ? 1 : step >= 0.01 ? 2 : 3;
  const put = (v: number) => { if (Number.isFinite(v)) onChange(Math.min(max, Math.max(min, v))); };
  return (
    <div className="slider" title={help}>
      <span onDoubleClick={onReset}>{label}</span>
      <input type="range" aria-label={label} min={min} max={max} step={step} value={value} style={{ "--p": `${((value - min) / (max - min)) * 100}%` } as React.CSSProperties}
        onChange={(e) => put(+e.target.value)} onDoubleClick={onReset} />
      <input className="value" type="number" aria-label={`${label} value`} min={min} max={max} step={step} value={+value.toFixed(digits)} onChange={(e) => put(e.target.valueAsNumber)} />
      {suffix && <i>{suffix}</i>}
    </div>
  );
}

/** One control, generated from the backend's own description of the stage. */
function Control({ spec, stage, index, resolved }: { spec: ParamSpec; stage: Stage; index: number; resolved: Params }) {
  const write = (v: number | boolean | string) => edit((p) => { p.stages[index].params[spec.key] = v; }, `${index}:${spec.key}`);
  const reset = () => edit((p) => { delete p.stages[index].params[spec.key]; });
  const auto = stage.mode === "auto";
  if (spec.type === "slider") {
    const now = Number(resolved[spec.key] ?? spec.default);
    if (stage.mode === "relative") {
      return <Slider label={`${spec.label} (${+now.toFixed(2)})`} help={`${spec.help} Adjusts the automatic value; 0 leaves it unchanged.`} min={-100} max={100} step={5}
        value={Number(stage.params[spec.key] ?? 0)} onChange={write} onReset={reset} suffix="%" />;
    }
    if (auto) return <div className="auto" title={spec.help}><span>{spec.label}</span><b>{+now.toFixed(3)}</b></div>;
    return <Slider label={spec.label} help={spec.help} min={spec.min!} max={spec.max!} step={spec.step!} value={now} onChange={write} onReset={reset} />;
  }
  const value = resolved[spec.key] ?? spec.default;
  if (spec.type === "toggle") {
    return <Field label={spec.label} help={spec.help}><input type="checkbox" className="switch" disabled={auto} checked={!!value} onChange={(e) => write(e.target.checked)} /></Field>;
  }
  return (
    <Field label={spec.label} help={spec.help}>
      <select value={String(value)} disabled={auto} onChange={(e) => write(e.target.value)}>
        {spec.options!.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
      </select>
    </Field>
  );
}

function StageCard({ stage, index, spec, resolved, count }: { stage: Stage; index: number; spec: StageSpec; resolved: Params; count: number }) {
  const [openCard, setOpen] = useState(index === 0);
  const models = useApp((s) => s.library.models);
  const issues = useApp(activeClip)?.check?.issues.filter((i) => i.stage === index) ?? [];
  const task = spec.engine === "upscale" || spec.engine === "interpolate" ? spec.engine : null;
  const model = models.find((m) => m.id === stage.model);
  const move = (d: number) => edit((p) => { const [s] = p.stages.splice(index, 1); p.stages.splice(index + d, 0, s); });
  // Switching to Manual starts from the automatic values, so it doubles as "Estimate".
  const setMode = (m: Mode) => edit((p) => {
    const s = p.stages[index];
    s.params = m === "manual" ? { ...resolved } : {};
    s.mode = m;
  });
  const usesNoise = model && ["waifu2x", "realcugan"].includes(model.package);
  const params = spec.params.filter((p) => p.key !== "noise_level" || usesNoise);
  return (
    <section className={`card ${stage.enabled ? "" : "off"} ${issues.some((i) => i.level === "error") ? "bad" : ""}`}>
      <header>
        <button className="title" aria-expanded={openCard} onClick={() => setOpen(!openCard)}>
          {openCard ? <ChevronDown size={14} /> : <ChevronRight size={14} />}<span className="n">{index + 1}</span>{spec.label}
        </button>
        <button title="Move earlier" aria-label={`Move ${spec.label} earlier`} disabled={index === 0} onClick={() => move(-1)}><ChevronUp size={13} /></button>
        <button title="Move later" aria-label={`Move ${spec.label} later`} disabled={index === count - 1} onClick={() => move(1)}><ChevronDown size={13} /></button>
        <button title="Remove" aria-label={`Remove ${spec.label}`} onClick={() => edit((p) => { p.stages.splice(index, 1); })}><Trash2 size={13} /></button>
        <input type="checkbox" className="switch" aria-label={`Turn ${spec.label} on or off`} checked={stage.enabled} onChange={(e) => edit((p) => { p.stages[index].enabled = e.target.checked; })} />
      </header>
      {issues.map((i) => <Message key={i.message} level={i.level} text={i.message} />)}
      {openCard && (
        <div className="body">
          <p className="help">{spec.help}</p>
          {task && (
            <>
              <Field label="AI model">
                <select value={stage.model ?? ""} onChange={(e) => edit((p) => { p.stages[index].model = e.target.value || null; })}>
                  {!stage.model && <option value="">Choose a model</option>}
                  {models.filter((m) => m.task === task).map((m) => <option key={m.id} value={m.id}>{m.label}{m.installed ? "" : " (not installed)"}</option>)}
                </select>
              </Field>
              {model && <p className="help">{model.about} For: {model.content.toLowerCase()}. Speed: {model.speed.toLowerCase()}.</p>}
            </>
          )}
          <div className="seg wide" role="group" aria-label="Tuning mode">
            {([["auto", "Auto", "Values from the analysis"], ["relative", "Relative", "Adjust the automatic values up or down"], ["manual", "Manual", "Set every value yourself, starting from the automatic ones"]] as const).map(([m, l, t]) => (
              <button key={m} title={t} aria-pressed={stage.mode === m} className={stage.mode === m ? "on" : ""} onClick={() => stage.mode !== m && setMode(m)}>{l}</button>
            ))}
            <button title="Restore defaults" aria-label="Restore defaults" onClick={() => edit((p) => { p.stages[index].params = {}; p.stages[index].mode = "auto"; })}><RotateCcw size={13} /></button>
          </div>
          {params.map((p) => <Control key={p.key} spec={p} stage={stage} index={index} resolved={resolved} />)}
        </div>
      )}
    </section>
  );
}

export function Message({ level, text }: { level: "error" | "warning"; text: string }) {
  return <div className={`msg ${level}`}>{level === "error" ? <CircleAlert size={14} /> : <TriangleAlert size={14} />}<span>{text}</span></div>;
}

const CODECS: Record<string, string[]> = { mp4: ["hevc", "h264", "av1"], mkv: ["hevc", "h264", "av1", "vp9", "prores", "ffv1"], mov: ["prores", "hevc", "h264"], webm: ["vp9", "av1"] };
export const CODEC_NAME: Record<string, string> = { hevc: "H.265 / HEVC", h264: "H.264", av1: "AV1", vp9: "VP9", prores: "ProRes 422 HQ", ffv1: "FFV1 (lossless)" };
export { CODECS };

function OutputPanel({ o }: { o: Output }) {
  const [openCard, setOpen] = useState(true);
  const clip = useApp(activeClip)!;
  // Select the stored value: a fresh [] on every read would re-render forever.
  const encoders = useApp((s) => s.hardware?.encoders) ?? [];
  const put = (f: (o: Output) => void, key = "") => edit((p) => f(p.output), key);
  const num = (v: number, f: (n: number) => void) => { if (Number.isFinite(v)) f(v); };
  const hw = encoders.some((e) => e.startsWith(`${o.codec}_`));
  const lossless = o.codec === "ffv1" || o.codec === "prores";
  return (
    <section className="card">
      <header><button className="title" aria-expanded={openCard} onClick={() => setOpen(!openCard)}>{openCard ? <ChevronDown size={14} /> : <ChevronRight size={14} />}Output</button></header>
      {openCard && (
        <div className="body">
          <Field label="Resolution">
            <select value={o.size === "height" ? `h${o.height}` : o.size === "scale" ? "scale" : o.size} onChange={(e) => put((x) => {
              const v = e.target.value;
              if (v.startsWith("h")) { x.size = "height"; x.height = +v.slice(1); } else x.size = v;
            })}>
              <option value="source">Same as source</option>
              {[[480, "480p"], [720, "720p"], [1080, "1080p"], [1440, "1440p"], [2160, "4K"], [2880, "5K"], [4320, "8K"]].map(([h, l]) => <option key={h} value={`h${h}`}>{l}</option>)}
              {o.size === "height" && ![480, 720, 1080, 1440, 2160, 2880, 4320].includes(o.height) && <option value={`h${o.height}`}>{o.height}p</option>}
              <option value="scale">Scale factor</option>
              <option value="custom">Custom size</option>
            </select>
          </Field>
          {o.size === "scale" && <Slider label="Scale" min={1} max={8} step={0.25} value={o.scale} suffix="×" onChange={(v) => put((x) => { x.scale = v; }, "scale")} />}
          {o.size === "custom" && (
            <>
              <Field label="Width × height">
                <span className="pair">
                  <input type="number" aria-label="Width" min={32} max={16384} step={2} value={o.custom_width} onChange={(e) => num(e.target.valueAsNumber, (v) => put((x) => { x.custom_width = v; }, "cw"))} />
                  <input type="number" aria-label="Height" min={32} max={16384} step={2} value={o.custom_height} onChange={(e) => num(e.target.valueAsNumber, (v) => put((x) => { x.custom_height = v; }, "ch"))} />
                </span>
              </Field>
              <Field label="Shape">
                <select value={o.fit} onChange={(e) => put((x) => { x.fit = e.target.value; })}>
                  <option value="fit">Keep shape (fit inside)</option><option value="pad">Keep shape, add bars</option><option value="crop">Keep shape, crop edges</option><option value="stretch">Stretch</option>
                </select>
              </Field>
            </>
          )}
          <Field label="File type">
            <select value={o.container} onChange={(e) => put((x) => { x.container = e.target.value; if (!CODECS[x.container].includes(x.codec)) x.codec = CODECS[x.container][0]; })}>
              {Object.keys(CODECS).map((c) => <option key={c} value={c}>{c.toUpperCase()}</option>)}
            </select>
          </Field>
          <Field label="Video codec">
            <select value={o.codec} onChange={(e) => put((x) => { x.codec = e.target.value; })}>{CODECS[o.container].map((c) => <option key={c} value={c}>{CODEC_NAME[c]}</option>)}</select>
          </Field>
          {!lossless && (
            <>
              <Field label="Rate control">
                <select value={o.bitrate_mbps > 0 ? "bitrate" : "quality"} onChange={(e) => put((x) => { x.bitrate_mbps = e.target.value === "bitrate" ? 20 : 0; })}>
                  <option value="quality">Constant quality</option><option value="bitrate">Target bitrate</option>
                </select>
              </Field>
              {o.bitrate_mbps > 0
                ? <Slider label="Bitrate" min={0.5} max={200} step={0.5} value={o.bitrate_mbps} suffix="Mbps" onChange={(v) => put((x) => { x.bitrate_mbps = v; }, "br")} />
                : <Slider label="Quality" help="Lower is better quality and a bigger file. The scale differs between codecs." min={8} max={40} step={1} value={o.quality} onChange={(v) => put((x) => { x.quality = v; }, "q")} />}
              <Field label="Hardware encoding" help={hw ? "Tested on this PC. The software encoder is used for sizes the hardware can't handle." : "No working hardware encoder was found for this codec."}>
                <input type="checkbox" className="switch" disabled={!hw} checked={hw && o.hardware} onChange={(e) => put((x) => { x.hardware = e.target.checked; })} />
              </Field>
              {o.codec !== "h264" && (
                <Field label="10-bit colour" help="Smoother dark gradients. Recommended for dark footage.">
                  <input type="checkbox" className="switch" checked={o.ten_bit} onChange={(e) => put((x) => { x.ten_bit = e.target.checked; })} />
                </Field>
              )}
            </>
          )}
          <Field label="Audio">
            <select value={o.audio} onChange={(e) => put((x) => { x.audio = e.target.value; })}>
              <option value="copy">Keep original</option><option value="aac">Convert to AAC</option><option value="flac">Convert to lossless</option><option value="none">No audio</option>
            </select>
          </Field>
          {clip.media.hdr && <Field label="Convert HDR to SDR" help="HDR output isn't available yet."><input type="checkbox" className="switch" checked={o.tonemap} onChange={(e) => put((x) => { x.tonemap = e.target.checked; })} /></Field>}
        </div>
      )}
    </section>
  );
}

function Report() {
  const clip = useApp(activeClip)!;
  const progress = useApp((s) => s.analysing[clip.media.path]);
  const a = clip.analysis;
  if (progress !== undefined) return <section className="card pad"><b>Analysing the footage</b><progress value={progress} max={1} /></section>;
  if (!a) {
    return (
      <section className="card pad">
        {clip.analysisError && <Message level="error" text={clip.analysisError} />}
        <button onClick={() => analyse(clip.media.path)}>Analyse footage</button>
      </section>
    );
  }
  return (
    <details className="card report" open>
      <summary>What we found</summary>
      {a.problems.length === 0 && <p className="help">No clear problems were found.</p>}
      {a.problems.map((p) => (
        <div key={p.id} className={`found s${p.severity}`}><b>{p.title}</b><p>{p.detail}</p></div>
      ))}
      <p className="help">Measured from sample frames. These are estimates, so check them by eye.</p>
    </details>
  );
}

function Presets() {
  const clip = useApp(activeClip)!;
  const presets = useApp((s) => s.presets);
  const user = useApp((s) => s.userPresets);
  const [name, setName] = useState<string | null>(null);
  const current = presets.find((p) => p.id === clip.preset);
  const mine = user.find((p) => `user:${p.name}` === clip.preset);
  return (
    <section className="card pad">
      <Field label="Preset">
        <select value={clip.preset} disabled={!clip.analysis && !user.length} onChange={(e) => applyPreset(clip.media.path, e.target.value)}>
          {[...new Set(presets.map((p) => p.group))].map((g) => (
            <optgroup key={g} label={g}>{presets.filter((p) => p.group === g).map((p) => <option key={p.id} value={p.id} disabled={!clip.analysis}>{p.label}</option>)}</optgroup>
          ))}
          {user.length > 0 && <optgroup label="My presets">{user.map((p) => <option key={p.name} value={`user:${p.name}`}>{p.name}</option>)}</optgroup>}
          {!current && !mine && <option value={clip.preset}>Custom</option>}
        </select>
      </Field>
      {current && <p className="help">{current.help}</p>}
      {!mine && (
        <div className="seg wide quality" role="group" aria-label="Quality">
          {([["fast", "Fast", "Quicker models and fewer merged frames. Good for trying things out."], ["balanced", "Balanced", "The preset's normal settings."],
            ["best", "Best", "Merges more real frames and cleans noise more carefully. Slower. Doesn't add more AI detail."]] as const).map(([q, l, t]) => (
            <button key={q} title={`${t} Reapplies the preset; you can undo this.`} aria-pressed={clip.quality === q} disabled={!clip.analysis}
              className={clip.quality === q ? "on" : ""} onClick={() => clip.quality !== q && setQuality(clip.media.path, q)}>{l}</button>
          ))}
        </div>
      )}
      <div className="row">
        <button title="Reapply this preset and undo your changes" onClick={() => applyPreset(clip.media.path, clip.preset)}><RotateCcw size={13} /> Restore defaults</button>
        <span className="grow" />
        <button title="Save as a preset" aria-label="Save as a preset" onClick={() => setName(mine?.name ?? "")}><Save size={14} /></button>
        <button title="Import a preset" aria-label="Import a preset" onClick={importPreset}><FileUp size={14} /></button>
        {mine && <button title="Export this preset" aria-label="Export this preset" onClick={() => exportPreset(mine)}><Download size={14} /></button>}
        {mine && <button title="Delete this preset" aria-label="Delete this preset" onClick={() => deletePreset(mine.name)}><Trash2 size={14} /></button>}
      </div>
      {name !== null && (
        <form className="row" onSubmit={(e) => { e.preventDefault(); void savePreset(name); setName(null); }}>
          <input autoFocus aria-label="Preset name" placeholder="Preset name" maxLength={60} value={name} onChange={(e) => setName(e.target.value)} />
          <button className="primary" disabled={!name.trim()}>Save</button>
          <button type="button" onClick={() => setName(null)}>Cancel</button>
        </form>
      )}
    </section>
  );
}

/** Things people may look for that don't exist yet, stated plainly. */
const UNAVAILABLE: Record<string, string> = {
  restoration: "Not available yet: AI motion deblurring and horizontal tape-wobble (time base) correction. Sharpening can't undo heavy motion blur.",
  upscale: "Not available yet: dedicated face restoration, and models that use several frames at once. These models enhance one frame at a time, so check for flicker in a preview.",
  color: "Not available yet: HDR output and colourising black-and-white video.",
  interpolation: "Not available yet: frame rates that aren't a whole multiple of the source, such as 25 to 60 fps.",
};

export function Controls() {
  const clip = useApp(activeClip);
  const view = useApp((s) => s.view);
  const specs = useApp((s) => s.stages);
  if (!clip) return <aside className="controls"><p className="help pad">Open a video to see its settings.</p></aside>;
  const cats = CATEGORY[view];
  const p = clip.pipeline;
  const shown = (s: StageSpec) => !cats || cats.includes(s.category);
  const addable = specs.filter(shown);
  const general = clip.check?.issues.filter((i) => i.stage === null) ?? [];
  const errors = clip.check?.issues.filter((i) => i.level === "error").length ?? 0;
  const visible = p?.stages.map((s, i) => ({ s, i, spec: specs.find((x) => x.id === s.id) })).filter((x) => x.spec && shown(x.spec)) ?? [];
  return (
    <aside className="controls">
      <div className="scroll">
        {!cats && view !== "manual" && <Report />}
        <Presets />
        {p && (
          <>
            <h3>{cats ? "Stages" : "Pipeline"} <span className="dim">runs top to bottom</span></h3>
            {visible.length === 0 && <p className="help pad">No stages here yet. Add one below.</p>}
            {visible.map(({ s, i, spec }) => (
              <StageCard key={`${i}-${s.id}`} stage={s} index={i} spec={spec!} resolved={clip.check?.values[i] ?? {}} count={p.stages.length} />
            ))}
            <label className="add"><Plus size={14} />
              <select value="" aria-label="Add a stage" onChange={(e) => e.target.value && addStage(e.target.value)}>
                <option value="">Add a stage…</option>
                {addable.map((s) => <option key={s.id} value={s.id}>{s.label}</option>)}
              </select>
            </label>
            {view in UNAVAILABLE && <p className="help pad">{UNAVAILABLE[view]}</p>}
            {p.stages.some((s) => s.enabled && s.model) && <p className="help pad">AI creates plausible detail. It can't recover what the camera never recorded. Low-Light Recovery uses only real frames.</p>}
            <OutputPanel o={p.output} />
            {general.map((i) => <Message key={i.message} level={i.level} text={i.message} />)}
          </>
        )}
      </div>
      <footer>
        <div className="summary">
          {clip.check?.size ? <><b>{clip.check.size[0]}×{clip.check.size[1]}</b> {clip.check.fps?.toFixed(3).replace(/\.?0+$/, "")} fps</> : "Waiting for analysis"}
          {errors > 0 && <span className="err">{errors} problem{errors > 1 ? "s" : ""} to fix</span>}
        </div>
        <div className="row">
          <button disabled={!p || errors > 0} onClick={() => exportClips(false, true)}>Export as…</button>
          <button className="primary grow" disabled={!p || errors > 0} onClick={() => exportClips(false)}>Export</button>
        </div>
      </footer>
    </aside>
  );
}
