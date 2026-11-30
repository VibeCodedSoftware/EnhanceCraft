import {
  Camera, ChevronFirst, ChevronLast, Columns2, Maximize, Pause, Play, Scan, SplitSquareHorizontal, Square, StepBack, StepForward, Upload, X, ZoomIn, ZoomOut,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  activeClip, cancelPreview, closePreview, edit, exactFrame, fpsOf, makePreview, pickMedia, saveSnapshot, showPreview, timecode, useApp,
} from "./store";

type Layout = "single" | "split" | "side";

export function Viewer() {
  const clip = useApp(activeClip);
  const settings = useApp((s) => s.settings);
  const previewing = useApp((s) => s.previewing);
  const half = useApp((s) => s.half);
  const [layout, setLayout] = useState<Layout>("split");
  const [time, setTime] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [divider, setDivider] = useState(0.5);
  const [zoom, setZoom] = useState(0); // 0 = fit
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [hold, setHold] = useState(false);
  const [exact, setExact] = useState<string | null>(null);
  const [box, setBox] = useState({ w: 1, h: 1 });
  const stage = useRef<HTMLDivElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const a = useRef<HTMLVideoElement>(null);
  const b = useRef<HTMLVideoElement>(null);

  const pv = clip && clip.shown >= 0 ? clip.previews[clip.shown] : null;
  const path = clip?.media.path;
  const fps = clip ? fpsOf(clip.media.rate) : 30;
  const total = clip?.media.duration ?? 0;
  // Preview clips start at zero; the timeline always shows source time.
  const base = pv?.start ?? 0;
  const lo = pv ? pv.start : 0;
  const hi = pv ? pv.end : total;
  const start = clip?.pipeline?.output.start ?? null;
  const end = clip?.pipeline?.output.end ?? null;

  const seek = useCallback((t: number) => {
    const v = Math.min(Math.max(t, lo), Math.max(lo, hi - 1 / fps));
    setTime(v);
    // Aim for the middle of a frame, so rounding never lands on the one before it.
    const local = v - base + 0.5 / fps;
    for (const r of [a, b]) if (r.current) r.current.currentTime = local;
  }, [lo, hi, fps, base]);
  const stop = useCallback(() => {
    a.current?.pause();
    b.current?.pause();
    setPlaying(false);
  }, []);
  const step = useCallback((n: number) => {
    stop();
    seek((Math.round(time * fps) + n) / fps);
  }, [stop, seek, time, fps]);
  const toggle = useCallback(async () => {
    const v = a.current;
    if (!v) return;
    if (!v.paused) return stop();
    if (v.currentTime >= v.duration - 1 / fps) seek(lo);
    if (b.current) b.current.currentTime = v.currentTime;
    try {
      await Promise.all([v.play(), b.current?.play()]);
      setPlaying(true);
    } catch {
      stop();
    }
  }, [stop, seek, lo, fps]);

  useEffect(() => { stop(); setTime(0); setZoom(0); setPan({ x: 0, y: 0 }); }, [path, stop]);
  useEffect(() => { stop(); if (pv) setTime(pv.start); }, [pv?.enhanced, stop]);

  // Follow playback, keeping both players within half a frame of each other.
  useEffect(() => {
    if (!playing) return;
    let id = 0;
    const tick = () => {
      const v = a.current;
      const o = b.current;
      if (v) {
        setTime(base + v.currentTime);
        if (o && Math.abs(o.currentTime - v.currentTime) > 0.5 / fps) o.currentTime = v.currentTime;
        if (v.ended) {
          if (pv) {
            v.currentTime = 0;
            if (o) o.currentTime = 0;
            void v.play();
            void o?.play();
          } else setPlaying(false);
        }
      }
      id = requestAnimationFrame(tick);
    };
    id = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(id);
  }, [playing, base, fps, pv]);

  // When paused on the source, replace the viewing copy with the exact original frame.
  useEffect(() => {
    setExact(null);
    if (!path || playing || pv) return;
    let url = "";
    let live = true;
    const id = window.setTimeout(() => {
      exactFrame(path, time).then((d) => {
        if (!live) return;
        url = URL.createObjectURL(new Blob([d], { type: "image/png" }));
        setExact(url);
      }).catch(() => undefined);
    }, 250);
    return () => {
      live = false;
      clearTimeout(id);
      if (url) URL.revokeObjectURL(url);
    };
  }, [path, time, playing, pv]);

  useEffect(() => {
    const el = stage.current;
    if (!el) return;
    const o = new ResizeObserver(() => setBox({ w: el.clientWidth, h: el.clientHeight }));
    o.observe(el);
    return () => o.disconnect();
  }, [!!clip]);

  const mark = (k: "start" | "end") => edit((p) => {
    const t = k === "start" ? time : Math.min(time + 1 / fps, total);
    p.output[k] = t;
    if (p.output.start != null && p.output.end != null && p.output.end <= p.output.start) p.output[k === "start" ? "end" : "start"] = null;
  });

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if ((e.target as HTMLElement).closest("input,select,textarea,button") || e.ctrlKey || e.metaKey || e.altKey) return;
      const act: Record<string, () => void> = {
        " ": () => void toggle(), ArrowLeft: () => step(e.shiftKey ? -10 : -1), ArrowRight: () => step(e.shiftKey ? 10 : 1),
        Home: () => seek(lo), End: () => seek(hi), i: () => mark("start"), o: () => mark("end"), f: () => setZoom(0),
      };
      const f = act[e.key];
      if (f) {
        e.preventDefault();
        f();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });

  if (!clip) {
    return (
      <div className="viewer empty">
        <img src="/logo.png" alt="" width={120} height={120} />
        <h2>Restore a video</h2>
        <p>Drop videos here, or choose a file. They're analysed on this PC and never uploaded.</p>
        <button className="primary" onClick={pickMedia}><Upload size={15} /> Open video</button>
      </div>
    );
  }

  const side = layout === "side" && !!pv;
  const vw = pv ? pv.width : Math.round(clip.media.width * clip.media.sar);
  const vh = pv ? pv.height : clip.media.height;
  const pane = { w: side ? box.w / 2 : box.w, h: box.h };
  const fit = Math.min(pane.w / vw, pane.h / vh);
  const scale = zoom || fit;
  const size = {
    width: vw * scale, height: vh * scale,
    transform: `translate(calc(-50% + ${pan.x}px), calc(-50% + ${pan.y}px))`,
    imageRendering: (scale >= 2 ? "pixelated" : "auto") as "pixelated" | "auto",
  };
  // The divider follows the pane, so it stays under the pointer at any zoom.
  const left = (pane.w - vw * scale) / 2 + pan.x;
  const cut = Math.min(Math.max((divider * pane.w - left) / (vw * scale), 0), 1);
  const clipPath = pv && layout === "split" && !hold ? `inset(0 0 0 ${cut * 100}%)` : undefined;

  const drag = (e: React.PointerEvent, move: (dx: number, dy: number, ev: PointerEvent) => void, done?: () => void) => {
    const x0 = e.clientX;
    const y0 = e.clientY;
    const m = (ev: PointerEvent) => move(ev.clientX - x0, ev.clientY - y0, ev);
    const u = () => {
      window.removeEventListener("pointermove", m);
      window.removeEventListener("pointerup", u);
      done?.();
    };
    window.addEventListener("pointermove", m);
    window.addEventListener("pointerup", u);
  };
  const onStage = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    if (pv && layout === "single") setHold(true);
    const p0 = pan;
    drag(e, (dx, dy) => { if (scale > fit * 1.01) setPan({ x: p0.x + dx, y: p0.y + dy }); }, () => setHold(false));
  };
  const setZoomTo = (z: number) => {
    const v = Math.min(Math.max(z, fit * 0.5), 8);
    setZoom(v);
    if (v <= fit) setPan({ x: 0, y: 0 });
  };
  const scrub = (e: React.PointerEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    const go = (x: number) => seek(((x - r.left) / r.width) * total);
    stop();
    go(e.clientX);
    drag(e, (_dx, _dy, ev) => go(ev.clientX));
  };
  const pct = (t: number) => `${(Math.min(Math.max(t, 0), total) / Math.max(total, 1e-6)) * 100}%`;
  const len = settings?.preview_seconds ?? 2;
  const from = start ?? time;
  const to = Math.min(start != null && end != null ? end : from + len, from + 10, total);
  const blocked = clip.check?.issues.some((i) => i.level === "error") ?? true;
  const media = (src: string, ref: React.RefObject<HTMLVideoElement | null>, style?: React.CSSProperties, muted = true) => (
    <video key={src} ref={ref} src={src} style={{ ...size, ...style }} muted={muted} playsInline preload="auto"
      onLoadedMetadata={(e) => { e.currentTarget.currentTime = Math.max(0, time - base) + 0.5 / fps; }} />
  );

  return (
    <div className="viewer" ref={root}>
      <div className="tabs">
        <button className={clip.shown < 0 ? "tab on" : "tab"} onClick={() => showPreview(clip.media.path, -1)}>Source</button>
        {clip.previews.map((p, i) => (
          <span key={p.enhanced} className={clip.shown === i ? "tab on" : "tab"}>
            <button onClick={() => showPreview(clip.media.path, i)}>{p.label}{p.full ? "" : " (half size)"}</button>
            <button aria-label={`Close ${p.label}`} onClick={() => closePreview(clip.media.path, i)}><X size={12} /></button>
          </span>
        ))}
        <span className="grow" />
        <span className="seg" role="group" aria-label="Comparison view">
          {([["single", "Single (hold the mouse to see the original)", Square], ["split", "Split view", SplitSquareHorizontal], ["side", "Side by side", Columns2]] as const).map(([id, t, I]) => (
            <button key={id} title={t} aria-label={t} aria-pressed={layout === id} className={layout === id ? "on" : ""} onClick={() => setLayout(id)}><I size={14} /></button>
          ))}
        </span>
      </div>

      <div className="stage" ref={stage} onPointerDown={onStage} onWheel={(e) => setZoomTo(scale * (e.deltaY < 0 ? 1.15 : 1 / 1.15))}>
        {pv ? (
          <>
            <div className="pane" style={{ width: pane.w }}>
              {media(pv.original, a)}
              {!side && media(pv.enhanced, b, { clipPath, visibility: hold ? "hidden" : "visible" })}
              {(side || layout === "split" || hold) && <span className="badge l">Original</span>}
              {!side && !hold && <span className="badge r">Enhanced</span>}
              {!side && layout === "split" && (
                <div className="divider" style={{ left: divider * pane.w }} onPointerDown={(e) => {
                  e.stopPropagation();
                  const d0 = divider;
                  drag(e, (dx) => setDivider(Math.min(Math.max(d0 + dx / pane.w, 0.02), 0.98)));
                }}><i /></div>
              )}
            </div>
            {side && <div className="pane" style={{ width: pane.w }}>{media(pv.enhanced, b)}<span className="badge r">Enhanced</span></div>}
          </>
        ) : (
          <div className="pane" style={{ width: pane.w }}>
            {clip.src ? media(clip.src, a, undefined, false) : !exact && <div className="note">Preparing a viewing copy…</div>}
            {exact && !playing && <img src={exact} alt="Current frame" style={size} draggable={false} />}
          </div>
        )}
        {previewing && (
          <div className="working">
            <b>{previewing.phase}</b> <span>{previewing.model}</span>
            <progress value={previewing.total ? previewing.done : undefined} max={previewing.total || undefined} />
            <span>{previewing.total ? `${Math.floor(previewing.done)} of ${Math.round(previewing.total)} frames` : "Working…"}</span>
            <button onClick={cancelPreview}>Cancel</button>
          </div>
        )}
      </div>

      <div className="truth">
        {pv
          ? `Real render, ${pv.width}×${pv.height}${pv.full ? " (full export size)" : " (half-size approximation; fine detail will differ)"}. Shown as 8-bit H.264. Light and noise are measured near this range, so a full export can differ slightly.`
          : playing
            ? "Playing a viewing copy (up to 1280 px). Exports always use the original file."
            : exact ? "Exact frame decoded from the original file." : "Loading the exact frame…"}
      </div>

      <div className="timeline" role="slider" tabIndex={0} aria-label="Position" aria-valuemin={0} aria-valuemax={total} aria-valuenow={time}
        aria-valuetext={timecode(time, fps)} onPointerDown={scrub}>
        <div className="range" style={{ left: pct(start ?? 0), width: `calc(${pct(end ?? total)} - ${pct(start ?? 0)})` }} />
        {clip.previews.map((p, i) => (
          <div key={p.enhanced} className={i === clip.shown ? "rendered on" : "rendered"} style={{ left: pct(p.start), width: `calc(${pct(p.end)} - ${pct(p.start)})` }} />
        ))}
        <div className="head" style={{ left: pct(time) }} />
      </div>

      <div className="transport">
        <span className="tc" title="Position">{timecode(time, fps)}</span>
        <span className="dim">frame {Math.round(time * fps)}</span>
        <span className="grow" />
        <button title="Mark In (I)" onClick={() => mark("start")}>[ In</button>
        <button title="Go to start (Home)" aria-label="Go to start" onClick={() => seek(lo)}><ChevronFirst size={16} /></button>
        <button title="Previous frame (Left arrow)" aria-label="Previous frame" onClick={() => step(-1)}><StepBack size={16} /></button>
        <button className="play" title="Play or pause (Space)" aria-label={playing ? "Pause" : "Play"} onClick={toggle}>{playing ? <Pause size={18} /> : <Play size={18} />}</button>
        <button title="Next frame (Right arrow)" aria-label="Next frame" onClick={() => step(1)}><StepForward size={16} /></button>
        <button title="Go to end (End)" aria-label="Go to end" onClick={() => seek(hi)}><ChevronLast size={16} /></button>
        <button title="Mark Out (O)" onClick={() => mark("end")}>Out ]</button>
        {(start != null || end != null) && (
          <button title="Clear In and Out points" aria-label="Clear In and Out points" onClick={() => edit((p) => { p.output.start = null; p.output.end = null; })}><X size={14} /></button>
        )}
        <span className="grow" />
        <button title="Zoom out" aria-label="Zoom out" onClick={() => setZoomTo(scale / 1.25)}><ZoomOut size={15} /></button>
        <button title="Show at 100%" className="num" onClick={() => setZoomTo(1)}>{Math.round(scale * 100)}%</button>
        <button title="Zoom in" aria-label="Zoom in" onClick={() => setZoomTo(scale * 1.25)}><ZoomIn size={15} /></button>
        <button title="Fit to window (F)" aria-label="Fit to window" onClick={() => { setZoom(0); setPan({ x: 0, y: 0 }); }}><Scan size={15} /></button>
        <button title="Save this original frame as a PNG" aria-label="Save snapshot" onClick={() => saveSnapshot(clip.media.path, time, `${clip.media.name}_${Math.round(time * fps)}`)}><Camera size={15} /></button>
        <button title="Full screen" aria-label="Full screen" onClick={() => (document.fullscreenElement ? document.exitFullscreen() : root.current?.requestFullscreen())}><Maximize size={15} /></button>
        <select value={half ? "half" : "full"} title="Preview resolution" aria-label="Preview resolution" onChange={(e) => useApp.setState({ half: e.target.value === "half" })}>
          <option value="full">Full size</option>
          <option value="half">Half size (faster)</option>
        </select>
        <button className="primary" disabled={!!previewing || blocked || to <= from} title={blocked ? "Fix the problems in the pipeline first" : "Render this range with the real engine"}
          onClick={() => makePreview(from, to)}>Preview {(to - from).toFixed(1)} s</button>
      </div>
    </div>
  );
}
