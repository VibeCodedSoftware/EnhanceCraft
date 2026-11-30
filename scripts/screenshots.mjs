// Takes the README pictures from the real app, using generated clips only.
// The app's folder path and hardware details are kept out of every picture.
// Run scripts/smoke.py first. Usage: node scripts/screenshots.mjs
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, readdirSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const media = join(root, "output", "demo-media");
const data = join(root, "output", "demo-data");
for (const d of [media, data]) {
  rmSync(d, { recursive: true, force: true });
  mkdirSync(d, { recursive: true });
}
const find = (dir) => {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) { const f = find(p); if (f) return f; } else if (e.name === "ffmpeg.exe") return p;
  }
};
const ffmpeg = find(join(root, "runtime", "engines", "ffmpeg"));
const make = (name, source, vf, args) => {
  const r = spawnSync(ffmpeg, ["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", source, "-vf", vf, ...args, "-map_metadata", "-1", join(media, name)], { encoding: "utf8" });
  if (r.status !== 0) throw new Error(r.stderr);
};
// A fractal has fine, natural-looking structure that upscaling can work with.
const fractal = "mandelbrot=s=1280x720:r=24:start_scale=0.012:end_scale=0.009:start_x=-0.7436:start_y=-0.1318:end_pts=200:maxiter=1500";
make("demo-low-resolution.mkv", fractal, "trim=duration=3,scale=480:270:flags=area,format=yuv420p", ["-c:v", "libx264", "-crf", "24"]);
make("demo-dark.mkv", fractal, "trim=duration=4,scale=640:360:flags=area,colorlevels=romin=0.02:gomin=0.02:bomin=0.02:romax=0.10:gomax=0.10:bomax=0.10,noise=alls=5:allf=t,format=yuv420p", ["-c:v", "ffv1"]);

const app = spawn(join(root, "target/release/enhancecraft.exe"), [], {
  env: { ...process.env, APPDATA: data, LOCALAPPDATA: data, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9333 --remote-allow-origins=*" },
});
const js = JSON.stringify;
const click = (text) => `js:(() => { const b = [...document.querySelectorAll("button")].find((b) => b.textContent.trim().startsWith(${js(text)}) && !b.disabled); if (!b) throw new Error("no button: " + ${js(text)}); b.click(); return ${js(text)}; })()`;
const drop = (name) => `js:window.__TAURI_INTERNALS__.invoke("plugin:event|emit_to", { target: { kind: "Webview", label: "main" }, event: "tauri://drag-drop", payload: { paths: [${js(join(media, name))}], position: { x: 5, y: 5 } } }).then(() => ${js(name)})`;
const ready = (n) => `until:document.querySelectorAll(".navmedia button").length === ${n} && !!document.querySelector(".card header .n")`;
// Fail rather than save a picture that shows a user folder.
const safe = 'js:(() => { const t = document.body.innerText + [...document.querySelectorAll("input")].map((i) => i.value).join(" "); if (/[A-Z]:[\\\\/]+Users/i.test(t)) throw new Error("a personal folder path is visible"); return "no personal path visible"; })()';
const steps = [
  'until:!!document.querySelector(".app")', "wait:1500",
  drop("demo-low-resolution.mkv"), ready(1), "wait:1500",
  click("Preview"), 'until:!!document.querySelector(".divider")', "wait:2500", safe, "shot:workspace",
  drop("demo-dark.mkv"), ready(2),
  'until:document.querySelector(".card .title")?.innerText.includes("Low-Light")', "wait:1500",
  click("Preview"), 'until:!!document.querySelector(".divider")', "wait:2500", safe, "shot:low-light",
  click("Model Library"), "wait:1000",
  'js:(() => { const p = document.querySelector(".page > .help"); p.textContent = p.textContent.replace(/Stored in .*/, "Stored in the EnhanceCraft engines folder"); return "path replaced"; })()',
  safe, "shot:models",
];
const r = spawnSync(process.execPath, [join(root, "scripts/drive.mjs"), join(root, "docs", "images"), ...steps], { encoding: "utf8", timeout: 560000 });
console.log(r.stdout, r.stderr?.slice(0, 1500) ?? "");
app.kill();
process.exit(r.status ?? 1);
