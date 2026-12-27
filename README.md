<p align="center">
  <img src="apps/verbatim/docs/logo.png" width="128" height="128" alt="Verbatim logo">
</p>

<h1 align="center">Verbatim</h1>

<p align="center">
  Transcribe a recording, label the speakers, and export a transcript or subtitles.<br>
  An open-source Windows x64 desktop app built with Rust and egui.
</p>

<p align="center">
  <a href="https://github.com/PixFPS/Verbatim/releases/latest"><img src="https://img.shields.io/github/v/release/PixFPS/Verbatim?color=8b5cf6" alt="Latest release"></a>
  <a href="https://github.com/PixFPS/Verbatim/releases"><img src="https://img.shields.io/github/downloads/PixFPS/Verbatim/total?color=8b5cf6" alt="Downloads"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20x64-8b5cf6" alt="Platform: Windows x64">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/PixFPS/Verbatim?color=8b5cf6" alt="License"></a>
</p>

## [Download for Windows (64-bit)](https://github.com/PixFPS/Verbatim/releases/download/v0.2.3/Verbatim-Setup-0.2.3-x64.exe)

[Release notes and checksums](https://github.com/PixFPS/Verbatim/releases/tag/v0.2.3) · [Verify the installer](#verify-a-release) · [Build from source](#build-from-source)

![Review: transcript lines with named speakers](apps/verbatim/docs/screenshots/review.png)

**Local transcription is the default.** Choose a model once, then use it with local files offline. You only need an API key if you choose a provider that requires one.

## Get started

1. Run the Windows installer and open **Verbatim** from the Start menu.
2. In **New Project**, choose a transcription model and click **Continue**. Choose **Include FFmpeg** for extra media formats or **Skip FFmpeg** to start without it. Verbatim uses an existing copy if it finds one. Setup also installs Speaker Identification and Voice Activity Detection. They stay installed when you change models.
3. Drop a recording or video into **New Project**, or use **Record** for your microphone or desktop audio. Live recordings are saved to disk as they run. If the PC sleeps meanwhile, the recording goes on afterwards, without the time asleep. If the app closes or the PC loses power, open **Record** to recover the recording. Select the tracks to process, the language and whether to separate speakers. Only installed local models appear in the transcription and settings menus.
4. In **Review**, play a line with Space, move between lines with J and K, and jump to the next flagged line with N. Assign names and correct the text before exporting.
5. Export text, subtitles (SRT or VTT), DOCX, Markdown, CSV, or timestamped JSON. In a CSV file, text that starts with `=`, `+`, `-` or `@` gets an apostrophe in front, so a spreadsheet doesn't run it as a formula.

The installer contains no model weights. When copying the executable manually, keep the matching DirectML.dll beside it. The Windows build uses Vulkan and needs the Vulkan loader, DirectML and the Microsoft Visual C++ x64 runtime. A current graphics driver is recommended. Some URL imports use yt-dlp.

**Search** finds anything said in any project, with the lines before and after it. Case, accents, small typos and the sound-alike spellings in your word packs don't matter. Put words in "quotes" to find them together. Narrow it by speaker, project or recording date. **Open** goes to that line in **Review**, and the play button plays it. **Folders** adds projects kept elsewhere. The first time, reading many projects takes a while. It runs in the background, the page says how far it is, and what is read can already be found.

With **Folder Watch** in Settings, Verbatim transcribes every new recording in a folder once it is complete, with your default choices. If the folder can't be reached, **New Project** and Settings say so, and watching continues when it is back. A recording is transcribed once, also if you rename or move it before its turn. Recordings that arrive while Verbatim is closed don't start by themselves: at the next start, choose **Transcribe** or **Dismiss** in New Project or Projects. Exported transcripts never replace a file. If a name is taken, they get a number, such as `latest (2).txt`.

Known limit: Arabic and Hebrew sentences show their words in the wrong order on the screen. The saved text is right, and so is what you copy or export: Word documents mark these lines as right to left. How a text or subtitle file with them is shown depends on the program that opens it.

## Video and multiple audio tracks

Verbatim transcribes the audio from audio and video files. Its built-in decoder reads WAV, MP3, FLAC, OGG Vorbis and M4A, plus MP4, MKV and WebM videos whose audio is AAC, MP3, FLAC or Vorbis. That covers most phone recordings, screen recordings and everyday MP4s.

You need FFmpeg for Opus audio (used by most WebM and YouTube downloads), AC3, E-AC3 and DTS audio (common in film and TV rips), and other containers such as AVI, WMV and TS. Download it during setup or later from **Models → Add-ons**. Verbatim checks the download against a pinned SHA-256 hash, then keeps only `ffmpeg.exe`, `ffprobe.exe` and the license. You can also point **Settings** to your own copy.

**Audio Tracks** shows one numbered checkbox per audio track. Hover over a number for details. Check only the tracks you want to transcribe. In a batch, use **File** to review each recording. Verbatim starts with the file's default audio track and remembers your last selection for recordings with the same track count and language order.

**Settings** controls GPU acceleration, CPU threads and voice separation. GPU is enabled by default. Whisper uses Vulkan. Parakeet uses CUDA when the optional NVIDIA GPU Pack is installed, and DirectML on any other card. Speaker identification uses CUDA with the pack and the CPU without it. If a card can't run a model, Verbatim uses the CPU, says so in **Models**, and tries the card again after a driver, app or model update. The default CPU budget is half the logical processors, capped at 12. You can raise it to the full processor count.

On a PC with a supported NVIDIA GPU (RTX 20 or GTX 16 series or newer, with a driver that supports CUDA 13), Verbatim asks once at startup whether to install the **NVIDIA GPU Pack**. It is an 840 MB download that takes 1.2 GB on disk. It finds out who speaks faster in recordings over 20 minutes, unless you set the number of speakers: for an hour of speech, 7 seconds instead of 50 to 80 on an RTX 5070 Ti. Transcribing long recordings with Parakeet is faster, too: 24 minutes of speech took 2.3 seconds instead of 8.1, loading the model included. You can also install or delete it at any time from **Models**.

When **Separate Speakers** is selected, **Fast** labels speakers and flags uncertain overlap. **Detailed** also isolates overlapping pairs of voices and transcribes them locally. Choose the mode in the transcription dialog or save a default in Settings. Detailed needs the optional Voice Separation model (SepFormer) from **Models → Add-ons**. It is checked against a pinned SHA-256 digest. Cloud transcription supports Fast only. The mic stays separate. Review the highlighted words because isolation and speaker assignment can be imperfect. If both outputs are identical or one voice is missing, the original transcription is kept.

Use **Mic Track** to label one checked track with your name. Unchecking that track clears the mic assignment. Verbatim transcribes each checked track once, keeps its audio separate, and shows all selected lines in time order in **Review**. If you select several non-mic tracks, speaker identification runs independently on each.

![New Transcription dialog with one checkbox per audio track](apps/verbatim/docs/screenshots/import-video.png)

## Known voices

**Known Voices** remembers a named speaker from the open project. Nobody is remembered by itself. After each transcription with **Identify Speakers** on, Verbatim compares the new voices with the remembered ones. A clear match gets the name, and **Review** marks it as recognized, with **Undo** beside it. If it isn't sure, it only offers **Use Name**. You can turn this off in **Settings**. For older projects, use **Suggest Names** in **Known Voices**. This needs Speaker Identification from **Models**. It only names voices: if two people were taken for one, use **Count** in **Review**.

Voiceprints are made and compared on this PC and never sent anywhere. If a voice was learned with an earlier speaker model, it can't be compared anymore, and **Learn Again** takes a new voiceprint.

Forgetting someone also deletes the voiceprints kept for regrouping in projects where that person may be heard. Whoever was forgotten only comes back when you choose **Remember Voice** again. For that, a salted hash of the name is kept, but not the name. If one is in use or its drive is out of reach, the page says so, and Verbatim deletes it later. Apps built on Verbatim use the same list, so someone learned in one is known in all, and forgotten in all.

## Screenshots

Transcription finds the voices, and you name them once in **Review**. Every line and export then uses those names.

| Before naming | After naming |
| --- | --- |
| ![Review with generic voice labels](apps/verbatim/docs/screenshots/review-unnamed.png) | ![Review with speakers named Asuka, Shinji and Rei](apps/verbatim/docs/screenshots/review.png) |

| Export | Models |
| --- | --- |
| ![Export formats and preview](apps/verbatim/docs/screenshots/export.png) | ![Model downloads](apps/verbatim/docs/screenshots/models.png) |

| New Project | Settings |
| --- | --- |
| ![New Project](apps/verbatim/docs/screenshots/add-audio.png) | ![Settings](apps/verbatim/docs/screenshots/settings.png) |

| Search | Known Voices |
| --- | --- |
| ![Search results for one word, with the lines before and after](apps/verbatim/docs/screenshots/search.png) | ![Known Voices suggesting a name for an unnamed speaker](apps/verbatim/docs/screenshots/known-voices.png) |

<sub>The lines shown are from the English subtitles of Neon Genesis Evangelion, episodes 1, 2 and 11.</sub>

## Word packs

A word pack teaches Verbatim how to spell names and terms it keeps getting wrong. Import packs under **Word Packs** and check any number of them, either for all new transcriptions or for a single one in **New Transcription**. They work with every model and only change the text after recognition.

A pack is a JSON file. Only `name` and each `word` are required.

```json
{
  "name": "Book Club",
  "description": "People and places",
  "words": [
    {
      "word": "Priya",
      "sounds_like": ["pree-yuh"],
      "heard_as": ["Pria"],
      "maybe": ["prayer"],
      "near": ["book", "ask _", "_ said"],
      "context": "Runs the book club"
    }
  ]
}
```

| Field | Use |
| --- | --- |
| `word` | The correct spelling, including capitals. A lowercase phrase still gets a capital at the start of a sentence. |
| `sounds_like` | The pronunciation, spelled the way it sounds in English. Replaces words that sound like it, except everyday English words. |
| `heard_as` | Wrong spellings to replace every time, even everyday words. Can be up to 64 words long. |
| `maybe` | Wrong spellings that can also be right. Replaced only when a clue from `near` is close by, or when the word itself was just said clearly. |
| `near` | Clues for `maybe`. A plain word or phrase counts within four words on either side. With `_` in place of the name, it has to come right before or after: `ask _`, `_ said`. |
| `not_near` | Written like `near`. Any of these close by keeps the text as it is. |
| `context` | What the word is. Shown in the app; it does not affect matching. |

`near` and `not_near` can also be set for the whole pack, next to `name`. They then count for every `maybe` in that pack.

If two checked packs disagree, the one checked first wins. Importing a pack again replaces the earlier version if the file and the pack are called the same. The earlier version goes to the Recycle Bin. Each project folder lists the replacements in `*.corrections.json`.

## What happens to your audio?

| Action | Behavior | Source |
| --- | --- | --- |
| Transcribe a local file | Whisper.cpp, Moonshine and Parakeet process samples locally. Speaker separation and voice activity detection also run locally. | [Engine selection](https://github.com/PixFPS/speech-core/blob/main/src/engines/mod.rs), [speaker separation](https://github.com/PixFPS/speech-core/blob/main/src/diarize/mod.rs), [voice detection](https://github.com/PixFPS/speech-core/blob/main/src/audio/vad.rs) |
| Set up local transcription or download a model | The app requests files from Hugging Face or GitHub over HTTPS. First-time setup includes the speaker identification and voice activity detection models. FFmpeg downloads only if you choose it. Every file must match a pinned SHA-256 hash before it's used. An interrupted download continues where it stopped. **Cancel** deletes the unfinished file. | [Setup](apps/verbatim/src/ui/setup.rs), [model URLs](https://github.com/PixFPS/speech-core/blob/main/src/models/mod.rs), [downloader](https://github.com/PixFPS/speech-core/blob/main/src/models/download.rs) |
| Install the NVIDIA GPU Pack | Nothing downloads until you choose to install it. The app then requests ONNX Runtime's CUDA provider from this project's GitHub releases, and cuBLAS and cuDNN from NVIDIA's download server, over HTTPS. Every file must match a pinned SHA-256 hash. The GPU check itself runs locally. | [GPU pack](https://github.com/PixFPS/speech-core/blob/main/src/models/gpu_pack.rs) |
| Start the app | Unless you turn it off, the app asks GitHub's API for the latest release tag over HTTPS. The request has a `Verbatim/<version>` User-Agent and nothing else about you. A newer version shows a banner; nothing downloads until you click **Update Now**. Turn this off in the installer or in **Settings → Updates**. | [Update check](apps/verbatim/src/update.rs) |
| Click Update Now | The app downloads that release's installer and `SHA256SUMS` from GitHub over HTTPS. The installer runs only if it matches its published hash, then reinstalls in the same folder and reopens Verbatim. Copies not installed with the installer open the release page instead. | [Update](apps/verbatim/src/update.rs) |
| Choose the API backend | Audio chunks, the prompt and transcription options go to the active endpoint. This also applies to live preview and watched folders when the API backend is selected. If the saved endpoint can't be read, nothing is sent until you choose one in **Settings**. | [Request construction](https://github.com/PixFPS/speech-core/blob/main/src/engines/cloud_api.rs), [job processing](apps/verbatim/src/worker/mod.rs) |
| Record live audio | The recording is written to `recordings` in the app's data folder while it runs. Once its project has a complete copy, Verbatim deletes that file. A recording that wasn't transcribed stays there and is listed in **Record** until you recover or discard it. Discarding moves it to the Recycle Bin. | [Recording files](apps/verbatim/src/audio/recording_file.rs) |
| Import a URL | The app contacts the supplied URL or invokes yt-dlp. A public address can't redirect to your own network, or to another site this PC can't look up. Only a "www." in front may differ. Downloaded files stay in the temporary folder until their transcription is finished or removed from the list. | [URL import](apps/verbatim/src/url_import.rs) |
| Search | Projects are read on this PC and never changed, and nothing leaves it. A copy of what was said is kept in `search` in the app's data folder, which makes searching fast. A deleted project leaves that copy at the next look, usually within seconds. The folder can be deleted while the app is closed: the projects are then read again, and only folders you added have to be added again. | [Search](apps/verbatim/src/search/mod.rs), [index](apps/verbatim/src/search/file.rs) |
| The app crashes | A short report is written to `logs` in the app's data folder: what stopped and where, which model was in use, the versions of Windows and the graphics driver. File names, spoken text and folders are left out. The next start offers to show it. It is never sent, and only the newest 5 are kept. | [Crash reports](apps/verbatim/src/crash.rs) |
| Save or export | Project data stays on disk. A project can be open twice, also on two PCs: changes to different lines, names or the title are put together, and if both changed the same thing, you choose and the other version stays in the folder. Each voice has an id in the file, so a line stays with its speaker when both copies merge or add voices. If that can't be told, as after a save by version 0.1.16 or earlier, you choose too. Exports can contain names, timestamps and transcript text. | [Storage](apps/verbatim/src/storage/mod.rs), [project files](apps/verbatim/src/project/mod.rs), [saving](apps/verbatim/src/project/disk.rs), [exports](apps/verbatim/src/project/export.rs) |

The app's own requests use the proxy set in Windows, HTTP or SOCKS, or the proxy setup script. "Automatically detect settings" is not followed: if your network needs it, enter the proxy or the script address in Windows.

See [Security and privacy](SECURITY.md) for storage locations, limitations, and how to report a problem.

## Verify a release

The [release workflow](.github/workflows/release.yml) builds from a version tag, runs tests, and publishes SHA-256 checksums and GitHub artifact attestations. These checks identify the build and file contents. They do not establish that the code is free of bugs.

Download `SHA256SUMS` alongside the installer. Run the following in PowerShell in that directory.

```powershell
$file = 'Verbatim-Setup-0.2.3-x64.exe'
$expected = Get-Content SHA256SUMS | Where-Object { $_.EndsWith("  $file") }
if (@($expected).Count -ne 1 -or (Get-FileHash $file).Hash -ne ($expected -split ' ')[0]) {
    throw 'Installer checksum mismatch'
}
```

With the GitHub CLI, verify the attestation against this repository and release tag.

```powershell
gh attestation verify .\Verbatim-Setup-0.2.3-x64.exe --repo PixFPS/Verbatim --source-ref refs/tags/v0.2.3
```

## Build from source

Use PowerShell 7 in an x64 Visual Studio developer shell. Install stable Rust for MSVC, Visual Studio C++ Build Tools, CMake, Ninja, LLVM with libclang, and the Vulkan SDK. The first build fetches Cargo dependencies and native ONNX Runtime components.

```powershell
$env:VULKAN_SDK = "C:\VulkanSDK\1.4.370.0"
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
$env:PATH = "$env:VULKAN_SDK\Bin;$env:PATH"
$env:CMAKE_GENERATOR = "Ninja"
cargo test --release --locked --workspace
cargo build --release --locked -p verbatim
```

The tests that need models, a graphics card, FFmpeg, sound or the internet are left out. `./slow-tests.ps1` runs them with the models Verbatim installed, and says what could not run and why.

To compare two builds, start each with its own data folder, one at a time. Verbatim then keeps separate settings, queue, projects, models and logs, and names the folder in its window title:

```powershell
$env:VERBATIM_DATA_DIR = "$PWD\test-data"
.\target\release\verbatim.exe
```

For a distributable build, use a clean Git checkout and Inno Setup 6. The [packaging script](apps/verbatim/installer/release.ps1) checks the source file list and [installer inputs](apps/verbatim/installer/Verbatim.iss), remaps local paths, runs the build and tests, then writes the executables and checksums to `apps/verbatim/dist`. It rejects Whisper CMake builds that tune CPU instructions to the build host. Vulkan remains enabled.

```powershell
./apps/verbatim/installer/release.ps1 -CheckOnly
./apps/verbatim/installer/release.ps1 -Compiler "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
```

## License

Verbatim's original code is available under [Zero-Clause BSD (0BSD)](LICENSE). You can use, change, share, and sell it without attribution. [Bundled fonts](apps/verbatim/assets/fonts/OFL.txt) and [third-party components](apps/verbatim/THIRD-PARTY-NOTICES) have their own terms. Downloaded models and FFmpeg are governed by their publishers' licenses.

## Repository layout

| Folder | What it is |
| --- | --- |
| [apps/verbatim](apps/verbatim) | The Verbatim app: interface, projects, exports, recorder, updater and installer. The app itself is a library, and [main.rs](apps/verbatim/src/main.rs) starts it. |
| [build-support](build-support) | Build script helpers and the shared part of the installer. |
| [speech-core](https://github.com/PixFPS/speech-core) | The speech engine: audio decoding, Whisper and ONNX transcription, speaker grouping, voice separation, GPU and CPU settings and model downloads. |

The engine is pinned to one commit in [Cargo.toml](Cargo.toml). `./pin.ps1` moves the pin to the newest commit on its `main` and matches the library versions, and `./pin.ps1 -Check` tells you whether a release can be built. To change both at once, clone speech-core beside this repository and run `./pin.ps1 -Local`. Builds then use that folder. `./pin.ps1 -Pinned` switches back.

For GPU release validation on a Windows machine with a supported GPU, pass an absolute Whisper model path and a short synthetic speech WAV as `-SmokeModel` and `-SmokeWav` to the packaging script. This runs the release executable and checks the process exit code. Keep stderr for evidence of the selected backend when running manually. Repeat on the downloaded release executable with `--smoke-whisper <model> <wav>` to cover the shipped bytes. Pass `--cpu` as a final argument when isolating a backend failure. The smoke command exits before opening settings, projects or the desktop window.