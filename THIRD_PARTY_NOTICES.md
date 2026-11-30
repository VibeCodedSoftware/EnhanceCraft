# Third-party notices

This is a summary to help you find each project's terms. It isn't legal advice. The license texts that come with each project are the ones that apply.

## Downloaded engines

These aren't part of EnhanceCraft's source code. They're downloaded from their publishers, checked against pinned SHA-256 checksums, and run as separate programs.

| Software | Version | License | Source |
|---|---|---|---|
| FFmpeg (gyan.dev full build) | 9.1 | GPL-3.0 | https://www.gyan.dev/ffmpeg/builds/ |
| Real-ESRGAN models | v0.2.5.0 | BSD-3-Clause | https://github.com/xinntao/Real-ESRGAN |
| Real-ESRGAN ncnn Vulkan | 20220424 | MIT, as credited by Video2X. GitHub doesn't detect a license for this repository, so check it before sharing copies. | https://github.com/xinntao/Real-ESRGAN-ncnn-vulkan |
| Real-CUGAN ncnn Vulkan | 20220728 | MIT | https://github.com/nihui/realcugan-ncnn-vulkan |
| Waifu2x ncnn Vulkan | 20250915 | MIT | https://github.com/nihui/waifu2x-ncnn-vulkan |
| RIFE ncnn Vulkan | 20221029 | MIT | https://github.com/nihui/rife-ncnn-vulkan |
| IFRNet ncnn Vulkan | 20220720 | MIT | https://github.com/nihui/ifrnet-ncnn-vulkan |

The licenses listed for the ncnn engines cover those repositories. Model files can come from other projects with their own terms, so check each one before sharing copies or using them commercially.

**If you share EnhanceCraft with the engines included** (for example, a zip containing `runtime`), you're distributing that software too. FFmpeg's GPL then requires you to include its license and make the matching source code available. Sharing only the app, and letting people download the engines in the Model Library, avoids this.

GitHub publishes checksums for the FFmpeg and Waifu2x files, and both matched. It doesn't list any for the other files. For those, the pinned checksum is from the file first downloaded while EnhanceCraft was being built. It shows the file hasn't changed since then, but it doesn't prove who made it.

## Libraries built into the app

Rust: Tauri, tauri-plugin-dialog, serde, serde_json, anyhow, rayon, sha2, sysinfo and windows-sys (mostly MIT or Apache-2.0).
Interface: React and zustand (MIT), Lucide icons (ISC), Tauri API (MIT or Apache-2.0).

These libraries use others. [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) has the full list, along with the license files each one includes. Keep it with the app if you share it.

## Projects studied, with no code or files included

- **FilmCraft** (MIT or Apache-2.0): panel layout and editing conventions. The ArtCraft name and logos are trademarks and aren't used.
- **Video2X** (AGPL-3.0): how its processing is organised.
- **Waifu2x-Extension-GUI** (personal use only): its features.
- **Anime4K** (MIT): reviewed, but not included yet.
- **Topaz Video**: public documentation only. Topaz is a trademark of its owner.

## Logo

The EnhanceCraft name and owl logo identify this project.
