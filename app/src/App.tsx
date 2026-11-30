import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  BookOpen, Boxes, Clapperboard, Eraser, FilePlus2, FolderOpen, Gauge, History, Layers, ListVideo, Palette, PanelBottomClose, PanelBottomOpen,
  Redo2, Save, Settings, SlidersHorizontal, Sparkles, Tv, Undo2, ArrowUpWideNarrow, Waves,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Controls } from "./Controls";
import { activeClip, boot, importPaths, openProject, pickMedia, saveProject, undo, useApp, type View } from "./store";
import { Viewer } from "./Viewer";
import { Batch, BottomPanel, Help, HistoryView, MediaLibrary, Models, SettingsView } from "./Views";

const NAV: ([View, string, typeof Tv] | null)[] = [
  ["media", "Media Library", Clapperboard], ["enhance", "Video Enhancement", Sparkles], null,
  ["upscale", "AI Upscaling", ArrowUpWideNarrow], ["restoration", "Video Restoration", Tv], ["noise", "Noise Reduction", Eraser],
  ["interpolation", "Frame Interpolation", Waves], ["color", "Color Enhancement", Palette], ["manual", "Manual Processing", SlidersHorizontal], null,
  ["batch", "Batch Processing", Layers], ["history", "Export History", History], ["models", "Model Library", Boxes], ["settings", "Settings", Settings],
];
const PAGES: Partial<Record<View, () => React.ReactNode>> = {
  media: MediaLibrary, batch: Batch, history: HistoryView, models: Models, settings: SettingsView, help: Help,
};

function usePanel(key: string, initial: number, min: number, max: number) {
  const [size, setSize] = useState(() => {
    const v = Number(localStorage.getItem(key));
    return v >= min && v <= max ? v : initial;
  });
  const drag = (e: React.PointerEvent, axis: "x" | "y", sign: number) => {
    const from = axis === "x" ? e.clientX : e.clientY;
    const start = size;
    let now = size;
    const move = (ev: PointerEvent) => {
      now = Math.min(max, Math.max(min, start + sign * ((axis === "x" ? ev.clientX : ev.clientY) - from)));
      setSize(now);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      localStorage.setItem(key, String(now));
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  return [size, drag] as const;
}

export function App() {
  const ready = useApp((s) => s.ready);
  const fatal = useApp((s) => s.fatal);
  const view = useApp((s) => s.view);
  const clip = useApp(activeClip);
  const name = useApp((s) => s.projectName);
  const dirty = useApp((s) => s.dirty);
  const toast = useApp((s) => s.toast);
  const waiting = useApp((s) => s.queue.filter((j) => ["queued", "running", "paused"].includes(j.status)).length);
  const [navW, dragNav] = usePanel("ec.nav", 208, 160, 320);
  const [ctlW, dragCtl] = usePanel("ec.controls", 340, 290, 560);
  const [botH, dragBot] = usePanel("ec.bottom", 200, 120, 460);
  const [bottom, setBottom] = useState(localStorage.getItem("ec.bottomOpen") !== "0");
  const [dropping, setDropping] = useState(false);
  const go = (v: View) => useApp.setState({ view: v });
  const toggleBottom = (v: boolean) => {
    setBottom(v);
    localStorage.setItem("ec.bottomOpen", v ? "1" : "0");
  };

  useEffect(() => { void boot(); }, []);
  useEffect(() => {
    const un = getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type === "enter") setDropping(true);
      if (e.payload.type === "leave") setDropping(false);
      if (e.payload.type === "drop") {
        setDropping(false);
        void importPaths(e.payload.paths);
      }
    });
    return () => { void un.then((f) => f()); };
  }, []);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (!e.ctrlKey || (e.target as HTMLElement).matches("input:not([type=range]):not([type=checkbox]),textarea")) return;
      const k = e.key.toLowerCase();
      const f = k === "z" ? () => undo(e.shiftKey) : k === "y" ? () => undo(true) : k === "s" ? () => void saveProject(e.shiftKey)
        : k === "o" ? () => void openProject() : k === "i" ? () => void pickMedia() : null;
      if (f) {
        e.preventDefault();
        f();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  if (fatal) return <div className="splash"><img src="/logo.png" alt="" width={96} /><h2>EnhanceCraft couldn't start</h2><p>{fatal}</p></div>;
  if (!ready) return <div className="splash"><img src="/logo.png" alt="" width={96} /><p>Starting…</p></div>;
  const Page = PAGES[view];
  return (
    <div className="app" style={{ gridTemplateRows: `44px minmax(0,1fr) ${bottom ? botH : 30}px` }}>
      <header className="top">
        <img src="/logo.png" alt="" width={28} height={28} />
        <b className="brand">EnhanceCraft</b>
        <button title="Open videos (Ctrl+I)" onClick={pickMedia}><FilePlus2 size={15} /> Open video</button>
        <button title="Open project (Ctrl+O)" aria-label="Open project" onClick={() => openProject()}><FolderOpen size={15} /></button>
        <button title="Save project (Ctrl+S)" aria-label="Save project" onClick={() => saveProject()}><Save size={15} /></button>
        <i className="sep" />
        <button title="Undo (Ctrl+Z)" aria-label="Undo" disabled={!clip?.past.length} onClick={() => undo()}><Undo2 size={15} /></button>
        <button title="Redo (Ctrl+Y)" aria-label="Redo" disabled={!clip?.future.length} onClick={() => undo(true)}><Redo2 size={15} /></button>
        <input className="project" aria-label="Project name" value={name} onChange={(e) => useApp.setState({ projectName: e.target.value, dirty: true })} />
        <span className="dim">{dirty ? "Unsaved" : ""}</span>
        <span className="grow" />
        <button title="Processing queue" onClick={() => toggleBottom(true)}><ListVideo size={15} /> Queue{waiting > 0 && <em>{waiting}</em>}</button>
        <button title="Model Library" aria-label="Model Library" onClick={() => go("models")}><Boxes size={15} /></button>
        <button title="Settings" aria-label="Settings" onClick={() => go("settings")}><Settings size={15} /></button>
        <button title="Help" aria-label="Help" onClick={() => go("help")}><BookOpen size={15} /></button>
      </header>

      <main style={{ gridTemplateColumns: Page ? `${navW}px 5px minmax(0,1fr)` : `${navW}px 5px minmax(0,1fr) 5px ${ctlW}px` }}>
        <nav aria-label="Workspace">
          {NAV.map((n, i) => {
            if (!n) return <i key={i} className="sep" />;
            const [id, label, Icon] = n;
            return <button key={id} aria-current={view === id ? "page" : undefined} className={view === id ? "on" : ""} onClick={() => go(id)}><Icon size={15} /> {label}</button>;
          })}
          <span className="grow" />
          <NavMedia />
        </nav>
        <div className="split-x" onPointerDown={(e) => dragNav(e, "x", 1)} />
        {Page ? <div className="page"><Page /></div> : (
          <>
            <Viewer />
            <div className="split-x" onPointerDown={(e) => dragCtl(e, "x", -1)} />
            <Controls />
          </>
        )}
      </main>

      <div className="bottom">
        {bottom && <div className="split-y" onPointerDown={(e) => dragBot(e, "y", -1)} />}
        <BottomPanel open={bottom} toggle={
          <button title={bottom ? "Minimise panel" : "Expand panel"} aria-label={bottom ? "Minimise panel" : "Expand panel"} onClick={() => toggleBottom(!bottom)}>
            {bottom ? <PanelBottomClose size={15} /> : <PanelBottomOpen size={15} />}
          </button>} />
      </div>
      {dropping && <div className="drop"><Gauge size={28} /> Drop videos to import and analyse them</div>}
      {toast && <div className={`toast ${toast.error ? "error" : ""}`} role={toast.error ? "alert" : "status"} onClick={() => useApp.setState({ toast: null })}>{toast.text}</div>}
    </div>
  );
}

function NavMedia() {
  const clips = useApp((s) => s.clips);
  const active = useApp((s) => s.active);
  if (!clips.length) return null;
  return (
    <div className="navmedia">
      <span className="dim">Open videos</span>
      {clips.slice(-6).map((c) => (
        <button key={c.media.path} title={c.media.path} className={c.media.path === active ? "on" : ""}
          onClick={() => useApp.setState((s) => ({ active: c.media.path, view: PAGES[s.view] ? "enhance" : s.view }))}>{c.media.name}</button>
      ))}
    </div>
  );
}
