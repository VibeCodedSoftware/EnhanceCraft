<p align="center"><img src="assets/logo.png" width="128" alt="EnhanceCraft owl logo"></p>

# EnhanceCraft

A Windows desktop app for restoring and enhancing video. All processing happens on your PC, and videos are never uploaded.

EnhanceCraft is an independent project. It isn't affiliated with Topaz Labs and contains none of its code, models or assets. Topaz's public documentation was used to learn how its workflow is organised. Topaz doesn't publish slider ranges, so every value here is EnhanceCraft's own.

![The EnhanceCraft workspace comparing an original with a real AI-enhanced preview](docs/images/workspace.png)

## Features

- **Automatic enhancement:** measures your footage, explains what it finds, and builds a pipeline you can edit.
- **Low-Light Recovery:** merges dozens of real frames to reveal detail in very dark video, with motion tracking to limit smears and trails. It doesn't use AI.
- **10 AI models:** upscaling and frame interpolation for live action and animation, running on the GPU through Vulkan.
- **Restoration tools:** deinterlacing, noise reduction, compression cleanup, tape colour repair, stabilising, sharpening and colour.
- **20 presets**, including five for VHS, with **Fast, Balanced and Best** quality levels.
- **Auto, Relative and Manual** tuning for every stage, with undo.
- **Real previews:** compare them in split view, side by side, or by holding the mouse button. Nothing is simulated.
- **Batch queue:** pause, resume, retry and crash recovery.
- **Verified downloads:** every engine must match a pinned SHA-256 checksum before it's installed.

| Low-Light Recovery (generated test clip) | Model Library |
|---|---|
| ![Split view of a dark generated clip before and after Low-Light Recovery](docs/images/low-light.png) | ![Model Library listing the AI engines](docs/images/models.png) |

Every picture was made with computer-generated clips. In the Model Library picture, the folder path was replaced for privacy.

## Download

Get the latest version from the [Releases page](../../releases/latest):

- **EnhanceCraft.exe:** the app on its own. Engines are saved in your Windows app data folder, unless there's a `runtime\engines` folder beside the app or in a folder above it.
- **EnhanceCraft-portable.zip:** unzip it anywhere you can save files. Engines stay in its `runtime\engines` folder. Settings, the queue and temporary files are still saved in your Windows app data folders.

You need Windows 10 or 11 (64-bit) and WebView2, which Windows 11 includes. When the app first opens, install **FFmpeg** from the Model Library, then any AI models you want. AI models need a GPU that supports Vulkan.

The app isn't code-signed, so Windows may warn you when you open it. You can compare your download with the SHA-256 checksums on the release page, or build the app yourself.

## Run and build

Requirements: Windows 10 or 11 (64-bit), WebView2, Rust (the MSVC toolchain plus Visual Studio C++ Build Tools) and Node.js. AI models need a GPU that supports Vulkan.

```powershell
cd app
npm install
npx tauri build --no-bundle
```

The app is built to `target\release\enhancecraft.exe`. It looks for engines in this order:

1. the folder named in the `EC_ENGINES` environment variable
2. a `runtime\engines` folder beside the program or in any folder above it, then the same search from the folder it was started in
3. `%LOCALAPPDATA%\EnhanceCraft\engines`

To keep your Windows username out of an app you plan to share, set this before building:

```powershell
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=build"
```

`--no-bundle` skips the installer. Building an installer makes Tauri download NSIS, and hasn't been tested.

Command-line version, which uses the same engine:

```powershell
cargo build --release -p ec-cli
```

```powershell
.\target\release\ec.exe analyze "video.avi"
```

```powershell
.\target\release\ec.exe run "video.avi" night "restored.mkv"
```

## Tests

```powershell
cargo test -p ec-core
```

```powershell
py -3 scripts\smoke.py
```

The smoke test makes its own short clips and runs every stage, AI model and codec through the real engine. It checks frame count, size, frame rate, audio and whether each file decodes cleanly. Build `ec-cli` in release mode first. After building the app and running the smoke test, `node scripts\ui_test.mjs` tests the real app window. It imports clips, makes a preview, exports a video and opens the main pages. It needs Node.js 22 or later. GitHub also runs the core tests and builds the interface after every change.

## How it's organised

| Part | What it does |
|---|---|
| `crates/ec-core` | All processing. Contains no interface code. |
| – `media`, `analysis`, `recommend` | Reads files, measures frames, and builds automatic pipelines and presets |
| – `stages` | Describes every stage and its controls, and turns settings into FFmpeg filters. The interface is generated from this. |
| – `models` | Model catalogue, one `Adapter` interface for all AI engines, verified downloads |
| – `pipeline` | Output size, exact frame rates and compatibility checks |
| – `lowlight` | The built-in multi-frame merge |
| – `engine` | Runs jobs: segments, resume, GPU memory fallback, encoding and final checks |
| `crates/ec-cli` | Command-line version |
| `app/src-tauri` | Desktop commands and the saved job queue |
| `app/src` | Interface (React and TypeScript) |

AI engines run as separate programs, so a GPU crash fails one job rather than closing the app. Frame rates are stored as exact fractions (29.97 is 30000/1001).

### Adding to it

- **A model for an existing engine:** add an entry to `MODELS` in `models.rs`.
- **A new engine:** add a `Package` with a pinned SHA-256 checksum, an `Adapter`, and its models.
- **A new filter stage:** describe it in `stages::all()` and turn its settings into filters in `stages::filters()`. Its controls appear automatically.

## Low-Light Recovery

This is for footage so dark that brightening it mostly reveals noise. It uses **only real frames and no AI**:

1. Splits the clip where the lighting changes, such as a switch out of infrared. Frames are never merged across a split.
2. Measures and subtracts the sensor's fixed stripe pattern, for sections with at least 60 different frames.
3. Lines up neighbouring frames to correct for camera movement.
4. Checks every area for change, in brightness (squares and thin lines) and colour. Each check is scaled to the noise measured between those two frames.
5. Follows things that move on their own, for up to 8 frames each way.
6. Trusts frames less once an area has changed, which prevents trails. Blurry frames also count for less.
7. Cleans up more where fewer frames could be merged.
8. Brightens at high precision, then puts burned-in date and time text back as recorded.

**Natural Night** keeps the recorded colour and deep blacks. **Balanced** neutralises colour casts and lifts shadows.

Limits:

- Fast-moving things have fewer matching frames, so they stay softer or grainier than the rest of the picture.
- Blur that was recorded in a frame stays in it.
- Coarse colour from camera compression, and uneven shading from the lens or camera, can remain as faint patches or rings.
- A frame with no matching neighbours, such as the moment a camera switches mode, gets only single-frame cleanup.
- It's slow: expect roughly 1.5 to 2 seconds per 1080p frame on an 8-core laptop CPU. It doesn't use the GPU.

## Models

VRAM figures are estimates, not measured limits. If an upscaler runs out of GPU memory, EnhanceCraft retries with smaller tiles. Frame interpolation can't use tiles, so it stops with an explanation.

| Model | Best for | Scale | Estimated VRAM | License |
|---|---|---|---|---|
| Real-ESRGAN x4plus | Live action | 4× | 4 GB | BSD-3-Clause models, MIT engine |
| Real-ESRGAN x4plus Anime | Anime and cartoons | 4× | 3 GB | same |
| Real-ESRGAN AnimeVideo v3 | Anime and cartoons | 2×, 3×, 4× | 1.5 GB | same |
| Real-CUGAN SE / Pro | Anime and cartoons | 2–4× / 2–3× | 2.5 GB | MIT |
| Waifu2x Photo / CUNet | Live action / anime | 2× | 1.5 / 2.5 GB | MIT |
| RIFE v4.6 / Anime | Frame interpolation | Any whole multiple / 2× | 2.5 GB | MIT |
| IFRNet Vimeo90K | Frame interpolation | 2× | 2.5 GB | MIT |

Outputs between a model's scales are made at the next scale up, then resized down with Lanczos. Larger outputs use the model's highest scale and are then resized up.

## Not available yet

These features aren't in the app. The main ones are also listed in the interface, next to the related controls or settings.

- AI motion deblurring, time base correction for tape wobble, and face restoration
- AI upscaling that uses several frames at once. Current models work on one frame at a time, so fine texture can flicker.
- Anime4K, SRMD and RealSR
- HDR output (HDR can be converted to SDR) and colourising black-and-white video
- Frame rates that aren't a whole multiple of the source, such as 25 to 60 fps
- Running several jobs at once, and CUDA, DirectML or ONNX Runtime engines. AI uses Vulkan.
- Automatic model updates. Versions are pinned and change with the app.
- Themes, other languages, notifications, start-up options and panels you can dock elsewhere. Panels can be resized, and the bottom one can be minimised.

## Reliability

- Jobs with AI stages save each finished segment and can resume. The low-light merge and filter-only exports restart from the beginning if interrupted. A finished low-light merge is kept if a later step fails.
- A resume only reuses saved work if the source file and every setting are unchanged.
- Finished files are checked for size, length and whether they can be read. With AI stages, the exact frame count is checked too. The source file is never overwritten, and existing files are never replaced.
- Variable-frame-rate video is converted to a constant rate to keep audio in sync, with a warning. This can repeat or skip frames.
- Pausing a running job keeps its memory, including GPU memory, in use.
- Audio is copied unchanged when the file type allows it. Otherwise it's converted, and you're warned first. MP4 can't hold the PCM audio many old cameras record, so use MKV or MOV to keep it.

## What has been tested

Tested on one Windows 11 PC with an NVIDIA GPU (8 GB). Automated tests use generated clips, and Low-Light Recovery was also checked on real low-light footage. **Not yet tested:** real VHS, DVD or anime footage, AMD or Intel GPUs for AI, running out of GPU memory, long videos, or damaged files. The analysis uses estimates, and its limits haven't been tuned against a large set of real footage.

## Licenses

EnhanceCraft's own code is released into the public domain under [The Unlicense](LICENSE). You can use, change, share or sell it for any purpose, and **no credit is needed**.

That doesn't cover other people's work:

- Libraries built into the app keep their own licenses, and most require you to include their notices if you share the app. See [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt). To update that file, run `py -3 scripts\licenses.py`.
- FFmpeg and the AI engines are downloaded separately and have their own terms. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
