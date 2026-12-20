# Verbatim

Transcribe a recording, label the speakers, and export a transcript or subtitles. Verbatim is an open-source Windows x64 desktop app built with Rust and egui.

## [Download for Windows (64-bit)](https://github.com/PixFPS/Verbatim/releases/download/v0.1.0/Verbatim-Setup-0.1.0-x64.exe)

[Release notes and checksums](https://github.com/PixFPS/Verbatim/releases/tag/v0.1.0) · [Verify the installer](#verify-a-release) · [Build from source](#build-from-source)

**Local transcription is the default.** Choose a model once, then use it with local files offline. You only need an API key if you choose a provider that requires one.

## Get started

1. Run the Windows installer and open **Verbatim** from the Start menu.
2. Open **Models** and download a transcription model. Try Whisper Base for a small first download. For speaker separation, also download the Speaker Diarization Pack.
3. Drop a recording into **Add Audio** or record from your microphone or desktop audio. Choose the language, track, and whether to separate speakers.
4. In **Review**, play a line with Space, move between lines with J and K, and jump to the next flagged line with N. Assign names and correct the text before exporting.
5. Export text, subtitles (SRT or VTT), DOCX, Markdown, CSV, or timestamped JSON.

The installer contains no model weights. The Windows build uses Vulkan and needs the Vulkan loader, DirectML and the Microsoft Visual C++ x64 runtime. A current graphics driver is recommended. Some video formats and multitrack files require FFmpeg and FFprobe. Some URL imports use yt-dlp.

## What happens to your audio?

| Action | Behavior | Source |
| --- | --- | --- |
| Transcribe a local file | Whisper.cpp, Moonshine and Parakeet process samples locally. Speaker separation and voice activity detection also run locally. | [Engine selection](src/engines/mod.rs), [speaker separation](src/diarize/mod.rs), [voice detection](src/audio/vad.rs) |
| Download a model | The app requests the selected model files from Hugging Face or GitHub over HTTPS. Downloads are separate from the app. | [Model URLs](src/models/mod.rs), [downloader](src/models/download.rs) |
| Choose the API backend | Audio chunks, the prompt and transcription options go to the active endpoint. This also applies to live preview and watched folders when the API backend is selected. | [Request construction](src/engines/cloud_api.rs), [job processing](src/worker/mod.rs) |
| Import a URL | The app contacts the supplied URL or invokes yt-dlp. Downloaded files can remain in the temporary folder. | [URL import](src/ui/mod.rs) |
| Save or export | Project data stays on disk. Exports can contain names, timestamps and transcript text. | [Storage](src/storage/mod.rs), [project files](src/project/mod.rs), [exports](src/project/export.rs) |

See [Security and privacy](SECURITY.md) for storage locations, limitations, and how to report a problem.

## Verify a release

The [release workflow](.github/workflows/release.yml) builds from a version tag, runs tests, and publishes SHA-256 checksums and GitHub artifact attestations. These checks identify the build and file contents. They do not establish that the code is free of bugs.

Download `SHA256SUMS` alongside the installer. Run the following in PowerShell in that directory.

```powershell
$file = 'Verbatim-Setup-0.1.0-x64.exe'
$expected = Get-Content SHA256SUMS | Where-Object { $_.EndsWith("  $file") }
if (@($expected).Count -ne 1 -or (Get-FileHash $file).Hash -ne ($expected -split ' ')[0]) {
    throw 'Installer checksum mismatch'
}
```

With the GitHub CLI, verify the attestation against this repository and release tag.

```powershell
gh attestation verify .\Verbatim-Setup-0.1.0-x64.exe --repo PixFPS/Verbatim --source-ref refs/tags/v0.1.0
```

## Build from source

Use PowerShell 7 in an x64 Visual Studio developer shell. Install stable Rust for MSVC, Visual Studio C++ Build Tools, CMake, Ninja, LLVM with libclang, and the Vulkan SDK. The first build fetches Cargo dependencies and native ONNX Runtime components.

```powershell
$env:VULKAN_SDK = "C:\VulkanSDK\1.4.370.0"
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
$env:PATH = "$env:VULKAN_SDK\Bin;$env:PATH"
$env:CMAKE_GENERATOR = "Ninja"
cargo test --release --locked
cargo build --release --locked
```

For a distributable build, use a clean Git checkout and Inno Setup 6. The [packaging script](installer/release.ps1) checks the source file list and [installer inputs](installer/Verbatim.iss), remaps local paths, runs the build and tests, then writes the executables and checksums to `dist`.

```powershell
./installer/release.ps1 -CheckOnly
./installer/release.ps1 -Compiler "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
```

## License

Verbatim's original code is available under [Zero-Clause BSD (0BSD)](LICENSE). You can use, change, share, and sell it without attribution. [Bundled fonts](assets/fonts/OFL.txt) and [third-party components](THIRD-PARTY-NOTICES) have their own terms. Downloaded models are governed by their publishers' licenses.
