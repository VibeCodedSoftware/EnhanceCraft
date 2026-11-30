// Full test of the real app window, using generated clips only.
// Run scripts/smoke.py first: it creates the clips. Needs target/release/enhancecraft.exe.
// Usage: node scripts/ui_test.mjs
import { spawn, spawnSync } from "node:child_process";
import { cpSync, mkdirSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "output", "ui");
const media = join(root, "output", "ui-media");
rmSync(out, { recursive: true, force: true });
rmSync(media, { recursive: true, force: true });
mkdirSync(media, { recursive: true });
cpSync(join(root, "output/smoke/dark.mkv"), join(media, "generated-dark.mkv"));
cpSync(join(root, "output/smoke/small.mkv"), join(media, "generated-small.mkv"));

// Keep the test's settings, queue and cache separate from the real ones.
const data = join(root, "output", "ui-data");
rmSync(data, { recursive: true, force: true });
mkdirSync(data, { recursive: true });
const app = spawn(join(root, "target/release/enhancecraft.exe"), [], {
  env: { ...process.env, APPDATA: data, LOCALAPPDATA: data, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9333 --remote-allow-origins=*" },
});

const js = JSON.stringify;
const button = (text) => `[...document.querySelectorAll("button")].find((b) => b.textContent.trim().startsWith(${js(text)}) && !b.disabled)`;
const click = (text) => `js:(() => { const b = ${button(text)}; if (!b) throw new Error("no enabled button: " + ${js(text)}); b.click(); return "clicked " + ${js(text)}; })()`;
const drop = (name) => `js:window.__TAURI_INTERNALS__.invoke("plugin:event|emit_to", { target: { kind: "Webview", label: "main" }, event: "tauri://drag-drop", payload: { paths: [${js(join(media, name))}], position: { x: 5, y: 5 } } }).then(() => "dropped " + ${js(name)})`;
const has = (text) => `until:document.body.innerText.includes(${js(text)})`;

const steps = [
  'until:!!document.querySelector(".app")', "wait:1500", "shot:1-start",
  drop("generated-dark.mkv"),
  'until:!!document.querySelector(".card header .n")', 'js:document.querySelector(".card .title").innerText',
  // The exact frame and the viewing copy should look equally bright.
  'until:!!document.querySelector(".pane > img") && !!document.querySelector(".pane > video")', "wait:1500", "shot:2-exact-frame",
  'js:(() => { document.querySelector(".pane > img").style.visibility = "hidden"; return "showing the viewing copy"; })()', "wait:500", "shot:3-viewing-copy",
  'js:(() => { document.querySelector(".pane > img").style.visibility = ""; return "restored"; })()',
  click("Preview"),
  'until:!!document.querySelector(".divider")', "wait:1500", "shot:4-split-preview",
  'js:document.querySelector(".truth").innerText',
  'js:(() => { document.querySelector("[aria-label=\\"Side by side\\"]").click(); return "side by side"; })()', "wait:1000", "shot:5-side-by-side",
  drop("generated-small.mkv"),
  'until:document.querySelectorAll(".navmedia button").length === 2 && !!document.querySelector(".card header .n")',
  'js:[...document.querySelectorAll(".card .title")].map((e) => e.innerText.replace(/\\s+/g, " ")).join(" | ")',
  // Edit, then undo.
  'js:(() => { document.querySelector(".card header .switch").click(); return "switched a stage off"; })()', "wait:600",
  'js:document.querySelectorAll(".card.off").length + " stage off"',
  'js:(() => { document.querySelector("[aria-label=Undo]").click(); return "undo"; })()', "wait:600",
  'js:document.querySelectorAll(".card.off").length + " stages off after undo"',
  `until:!!${button("Export")} && !!document.querySelector(".summary b")`,
  'js:document.querySelector(".summary").innerText',
  'js:(() => { const b = document.querySelector(".controls footer .primary"); if (b.disabled) throw new Error("Export is disabled"); b.click(); return "export started"; })()',
  has("Finished: generated-small.mkv"), "shot:6-exported",
  ...["Media Library", "AI Upscaling", "Video Restoration", "Frame Interpolation", "Color Enhancement", "Manual Processing", "Batch Processing", "Export History", "Model Library", "Settings"]
    .flatMap((t) => [click(t), "wait:700", `js:(() => { const n = document.querySelector("nav button.on").innerText.trim(); if (n !== ${js(t)}) throw new Error("page did not open: " + n); return "opened " + n; })()`,
      ...(["Batch Processing", "Export History", "Model Library", "Settings"].includes(t) ? [`shot:7-${t.replace(" ", "-").toLowerCase()}`] : [])]),
];
const r = spawnSync(process.execPath, [join(root, "scripts/drive.mjs"), out, ...steps], { encoding: "utf8", timeout: 560000 });
console.log(r.stdout);
if (r.stderr) console.log(r.stderr.slice(0, 1500));
console.log("app still running:", app.exitCode === null);
app.kill();
const failed = r.status !== 0 || /PAGE ERROR|CONSOLE ERROR|LOG ERROR/.test(r.stdout);
console.log(failed ? "FAILED" : "PASSED");
process.exit(failed ? 1 : 0);
