"""End-to-end smoke test: runs every stage and AI model through the real engine.

Usage: py -3 scripts/smoke.py [name-filter]
Generates its own short clips. Never touches user media.
"""
import json
import pathlib
import shutil
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
EC = ROOT / "target/release/ec.exe"
BIN = next((ROOT / "runtime/engines/ffmpeg").rglob("ffmpeg.exe")).parent
OUT = ROOT / "output/smoke"
shutil.rmtree(OUT, ignore_errors=True)
OUT.mkdir(parents=True)


def sh(*a, timeout=600):
    return subprocess.run([str(x) for x in a], capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=timeout)


def clip(name, size="320x240", rate="30000/1001", vf="null", secs=2, v=("-c:v", "ffv1")):
    p = OUT / name
    r = sh(BIN / "ffmpeg.exe", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=s={size}:r={rate}:d={secs}",
           "-f", "lavfi", "-i", f"sine=f=440:d={secs}", "-vf", vf, *v, "-c:a", "pcm_s16le", p)
    assert r.returncode == 0, r.stderr
    return p


def probe(p):
    r = sh(BIN / "ffprobe.exe", "-v", "error", "-count_packets", "-show_entries",
           "stream=codec_type,codec_name,width,height,nb_read_packets,sample_aspect_ratio:format=duration", "-of", "json", p)
    j = json.loads(r.stdout)
    return {s["codec_type"]: s for s in j["streams"]} | {"dur": float(j["format"]["duration"])}


def stage(id, model=None, **params):
    return {"id": id, "enabled": True, "mode": "manual", "model": model, "params": params, "auto": {}}


prog = clip("prog.mkv", vf="noise=alls=8:allf=t,format=yuv420p")
small = clip("small.mkv", size="160x120", vf="format=yuv420p")
inter = clip("inter.mkv", size="720x480", rate="60000/1001", vf="format=yuv420p,interlace=scan=tff,setsar=8/9",
             v=("-c:v", "ffv1", "-flags", "+ildct"))
dark = clip("dark.mkv", secs=3, vf="noise=alls=6:allf=t,colorlevels=romax=0.09:gomax=0.09:bomax=0.09,noise=alls=3:allf=t,format=yuv420p")

T = []


def add(name, src, stages, out, ext="mkv", **expect):
    T.append((name, src, stages, out, ext, expect))


H = dict(hardware=False, codec="h264", quality=20)
X2 = H | dict(size="scale", scale=2)
add("passthrough", prog, [], H, frames=60, size=(320, 240), audio="pcm_s16le")
add("pcm-to-mp4-converts", prog, [], H, "mp4", frames=60, audio="aac")
add("deinterlace-field", inter, [stage("deinterlace")], H, frames=120, size=(640, 480), rate="60000/1001")
add("deinterlace-yadif-frame", inter, [stage("deinterlace", method="yadif", rate="frame")], H, frames=60)
add("deinterlace-w3fdif", inter, [stage("deinterlace", method="w3fdif")], H, frames=120)
add("denoise", prog, [stage("denoise", luma=4, chroma=5, temporal=4, detail=2, grain=.2)], H, frames=60)
add("denoise-twice", prog, [stage("denoise"), stage("denoise")], H, frames=60)
add("decompress", prog, [stage("decompress", deblock=1, dering=8, deband=1)], H, frames=60)
add("analog", prog, [stage("analog", shift_x=-4, shift_y=-2, bleed=40, crop_bottom=8)], H, frames=60)
add("stabilize", prog, [stage("stabilize")], H, frames=60)
add("sharpen", prog, [stage("sharpen", strength=.6, fine=.5, edge=.5)], H, frames=60)
add("color", prog, [stage("color", auto=True, exposure=.3, contrast=1.1, gamma=1.1, blacks=.02, whites=.05, shadows=.05,
                          highlights=-.05, saturation=1.2, vibrance=.2, temperature=5500, tint=.05)], H, frames=60)
add("grain", prog, [stage("grain", amount=8)], H, frames=60)
for look in ("natural", "balanced"):
    add(f"lowlight-{look}", dark, [stage("lowlight", look=look, radius=6)], H, frames=90, size=(320, 240))
add("lowlight-then-ai", dark, [stage("lowlight", radius=4), stage("upscale", "waifu2x-photo")], X2, frames=90, size=(640, 480))
for m in ("realesrgan-x4plus", "realesrgan-anime", "animevideo-v3", "realcugan-se", "realcugan-pro", "waifu2x-photo", "waifu2x-cunet"):
    add(f"upscale-{m}", small, [stage("upscale", m, recover_detail=15)], X2, frames=60, size=(320, 240))
add("upscale-focus-fix", prog, [stage("upscale", "animevideo-v3", focus_fix="normal")], X2, frames=60, size=(640, 480))
add("upscale-noise-2-at-3x", small, [stage("upscale", "realcugan-se", noise_level=2)], H | dict(size="scale", scale=3), frames=60, size=(480, 360))
add("upscale-sharpen-grain", small, [stage("upscale", "animevideo-v3"), stage("sharpen"), stage("grain")],
    H | dict(size="height", height=480), frames=60, size=(640, 480))
for m in ("rife-v4.6", "rife-anime", "ifrnet-vimeo"):
    add(f"interp-{m}", prog, [stage("interpolate", m, target="2x")], H, frames=120, rate="60000/1001")
add("interp-rife-to-120", prog, [stage("interpolate", "rife-v4.6", target="120")], H, frames=240, rate="120000/1001")
add("upscale-and-interp", small, [stage("upscale", "animevideo-v3"), stage("interpolate", "rife-v4.6", target="2x")], X2,
    frames=120, size=(320, 240))
for fit in ("pad", "crop"):
    add(f"custom-{fit}", inter, [stage("deinterlace", rate="frame")],
        H | dict(size="custom", custom_width=1280, custom_height=720, fit=fit), frames=60, size=(1280, 720))
for c, ext in (("hevc", "mp4"), ("hevc", "mkv"), ("h264", "mov"), ("av1", "mp4"), ("vp9", "webm"), ("prores", "mov"), ("ffv1", "mkv")):
    base = dict(codec=c, hardware=False, quality=24)
    add(f"codec-{c}-{ext}", prog, [], base, ext, frames=60, vcodec=c)
    add(f"segments-{c}-{ext}", small, [stage("upscale", "animevideo-v3")], base | dict(size="scale", scale=2), ext, frames=60, vcodec=c)
add("nvenc-hevc-10bit", prog, [], dict(codec="hevc", hardware=True, quality=20), "mp4", frames=60, vcodec="hevc")
add("nvenc-segments", small, [stage("upscale", "animevideo-v3")],
    dict(codec="h264", hardware=True, quality=20, size="scale", scale=2), "mp4", frames=60)
add("trim", prog, [], H | dict(start=.5, end=1.5), frames=30)


def check(name, dst, ex):
    p = probe(dst)
    v, a = p["video"], p.get("audio")
    n, bad = int(v["nb_read_packets"]), []
    if abs(n - ex["frames"]) > (1 if name == "trim" else 0):
        bad.append(f"frames {n} != {ex['frames']}")
    if "size" in ex and (v["width"], v["height"]) != ex["size"]:
        bad.append(f"size {v['width']}x{v['height']}")
    if "rate" in ex:
        # MKV stores millisecond timestamps, so derive the rate from count and length.
        num, den = map(int, ex["rate"].split("/"))
        if abs(n / p["dur"] - num / den) / (num / den) > 0.01:
            bad.append(f"rate {n / p['dur']:.3f} != {num / den:.3f}")
    if "vcodec" in ex and v["codec_name"] != ex["vcodec"]:
        bad.append(f"codec {v['codec_name']}")
    if not a:
        bad.append("audio missing")
    elif "audio" in ex and a["codec_name"] != ex["audio"]:
        bad.append(f"audio {a['codec_name']}")
    if v.get("sample_aspect_ratio", "1:1") not in ("1:1", "N/A"):
        bad.append(f"SAR {v['sample_aspect_ratio']}")
    e = sh(BIN / "ffmpeg.exe", "-v", "error", "-i", dst, "-f", "null", "-").stderr.strip()
    if e:
        bad.append("decode: " + e[-200:])
    return bad


fails = 0
for name, src, stages, out, ext, ex in T:
    if len(sys.argv) > 1 and sys.argv[1] not in name:
        continue
    pj, dst, t0 = OUT / f"{name}.json", OUT / f"{name}.{ext}", time.time()
    pj.write_text(json.dumps({"stages": stages, "output": out | {"container": ext}}))
    r = sh(EC, "run", src, pj, dst)
    bad = [r.stderr.strip()[-500:]] if r.returncode else check(name, dst, ex)
    fails += bool(bad)
    print(f"{'FAIL' if bad else 'ok  '} {name:26s} {time.time() - t0:5.1f}s {'; '.join(bad)}", flush=True)
print(f"{fails} failed of {len(T)}")
sys.exit(bool(fails))
