"""Collect the license texts of every library built into the Windows app.

Usage: py -3 scripts/licenses.py
Needs `npm install` to have been run in app/. Writes THIRD_PARTY_LICENSES.txt.
"""
import json
import pathlib
import re
import subprocess
import sys
from collections import defaultdict

ROOT = pathlib.Path(__file__).resolve().parent.parent
NAMES = re.compile(r"^(licen[cs]e|copying|notice|unlicense|copyright)", re.I)
texts, packages, missing = defaultdict(list), [], []


def collect(name, version, spec, source, folder):
    packages.append((name, version, spec, source))
    found = 0
    for f in sorted(folder.iterdir()) if folder.is_dir() else []:
        files = sorted(x for x in f.iterdir() if x.is_file()) if f.is_dir() and f.name.lower() in ("licenses", "license") else [f]
        for x in files:
            if x.is_file() and (NAMES.match(x.name) or f.is_dir()) and x.suffix.lower() not in (".rs", ".js", ".json", ".html"):
                body = x.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
                if body:
                    texts[body].append(f"{name} {version}")
                    found += 1
    if not found:
        missing.append(f"{name} {version} ({spec})")


# Rust: only what the app links on Windows. Build tools and test-only crates are left out.
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"],
    cwd=ROOT, capture_output=True, check=True).stdout)
by_id = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
todo = [p["id"] for p in meta["packages"] if p["name"] == "enhancecraft"]
seen = set()
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
for p in sorted((by_id[i] for i in seen), key=lambda p: (p["name"], p["version"])):
    if p["source"]:
        link = f"https://crates.io/crates/{p['name']}/{p['version']}"
        collect(p["name"], p["version"], p["license"] or "see license file", link, pathlib.Path(p["manifest_path"]).parent)

# Interface: runtime packages only.
lock = json.loads((ROOT / "app/package-lock.json").read_text(encoding="utf-8"))["packages"]
for path, info in sorted(lock.items()):
    if path.startswith("node_modules/") and not (info.get("dev") or info.get("optional") or info.get("peer")):
        name = path.split("node_modules/")[-1]
        collect(name, info["version"], info.get("license", "see license file"),
                f"https://www.npmjs.com/package/{name}/v/{info['version']}", ROOT / "app" / path)

out = ["LICENSES OF THE LIBRARIES BUILT INTO ENHANCECRAFT", "",
       "EnhanceCraft's own code is released under The Unlicense (see LICENSE).",
       "The libraries below keep their own licenses. Where a library offers a choice (\"OR\"), any of the options applies.",
       "MPL-2.0 libraries are used unmodified. Their source code is available from the links below.",
       "The AI engines and FFmpeg aren't included. See THIRD_PARTY_NOTICES.md.", "", "=" * 78, "LIBRARIES", "=" * 78]
out += [f"{n} {v}  |  {s}  |  {u}" for n, v, s, u in packages]
if missing:
    out += ["", "These packages don't include a separate license file. The license they declare applies:"] + [f"  {m}" for m in missing]
for body, users in sorted(texts.items(), key=lambda t: t[1][0]):
    out += ["", "=" * 78, "Applies to: " + ", ".join(sorted(set(users))), "=" * 78, body]
(ROOT / "THIRD_PARTY_LICENSES.txt").write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")

kinds = defaultdict(int)
for _, _, s, _ in packages:
    kinds[s] += 1
print(f"{len(packages)} libraries, {len(texts)} different license texts, {len(missing)} without a license file")
for s, n in sorted(kinds.items(), key=lambda x: -x[1]):
    print(f"  {n:4}  {s}")
# A copyleft license is only a problem if there's no permissive alternative.
bad = [f"{n} {v}: {s}" for n, v, s, _ in packages if re.search(r"\b(A|L)?GPL", s) and not re.search(r"\bOR\b|/", s)]
print("Needs review:", bad or "none")
sys.exit(bool(bad))
