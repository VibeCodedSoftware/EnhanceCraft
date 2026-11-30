// Drives the real EnhanceCraft window through WebView2's local debugging port.
// Start the app with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333
// Usage: node scripts/drive.mjs <output-folder> <step> [step...]
//   step: "js:<expression>" | "shot:<name>" | "wait:<ms>" | "until:<expression>" (up to 10 minutes)
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [out, ...steps] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let page;
for (let i = 0; i < 40 && !page; i++) {
  try {
    const list = await (await fetch("http://127.0.0.1:9333/json")).json();
    page = list.find((t) => t.type === "page");
  } catch { /* the app is still starting */ }
  if (!page) await sleep(500);
}
if (!page) throw new Error("The app's debugging port never opened");

const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
let id = 0;
const pending = new Map();
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  if (m.id) { pending.get(m.id)?.(m); pending.delete(m.id); }
  if (m.method === "Runtime.exceptionThrown") console.log("PAGE ERROR:", m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text);
  if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") console.log("CONSOLE ERROR:", m.params.args.map((a) => a.value ?? a.description).join(" "));
  if (m.method === "Log.entryAdded" && m.params.entry.level === "error") console.log("LOG ERROR:", m.params.entry.text, m.params.entry.url ?? "");
};
const send = (method, params = {}) => new Promise((r) => { pending.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
const run = async (expression) => {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description ?? "script error");
  return r.result?.result?.value;
};
await send("Runtime.enable");
await send("Log.enable");

for (const s of steps) {
  const at = s.indexOf(":");
  const [kind, arg] = [s.slice(0, at), s.slice(at + 1)];
  if (kind === "wait") await sleep(Number(arg));
  else if (kind === "js") console.log("js ->", JSON.stringify(await run(arg)));
  else if (kind === "shot") {
    const r = await send("Page.captureScreenshot", { format: "png" });
    writeFileSync(join(out, `${arg}.png`), Buffer.from(r.result.data, "base64"));
    console.log("saved", `${arg}.png`);
  } else if (kind === "until") {
    const t0 = Date.now();
    while (!(await run(arg))) {
      if (Date.now() - t0 > 600000) throw new Error(`timed out waiting for: ${arg}`);
      await sleep(500);
    }
    console.log("ok after", ((Date.now() - t0) / 1000).toFixed(1), "s");
  } else throw new Error(`unknown step ${s}`);
}
ws.close();
