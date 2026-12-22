# Security and privacy

## Inspect the application

Start at [main.rs](apps/verbatim/src/main.rs). The [interface](apps/verbatim/src/ui/mod.rs) creates jobs, the [worker](apps/verbatim/src/worker/mod.rs) extracts audio and writes project files, and the [engine selector](crates/speech-core/src/engines/mod.rs) decides which transcription backend receives the samples.

- For local processing, download models first, use a local backend and open a file from disk. URL import and model downloads require network access.
- API mode sends audio and the initial prompt to the selected provider. Check the active endpoint before recording, enabling live preview, or enabling Folder Watch. Remote API endpoints require HTTPS. Loopback servers can use HTTP. API redirects are disabled.
- The API key field is excluded from saved settings. The base URL, prompts, and job information can be saved. Do not put credentials in URLs or prompts.
- Model downloads use HTTPS and basic size checks. The app does not verify publisher signatures or pin a digest for each model. The FFmpeg download is pinned to one SHA-256 digest and is deleted if it does not match. Only load models and external tools you trust.
- The optional `--screenshot` argument saves an image of the app to a specified path. Screenshots may contain private content.

## Local files

| Location | Typical contents |
| --- | --- |
| `%LOCALAPPDATA%\verbatim\Verbatim\data` | Settings, queue and job history, model downloads, project directories and crash logs |
| `wordpacks` in that folder | Imported word packs, which can contain names |
| Project folders | Decoded WAV files, transcripts, word pack corrections, word timings, voice embeddings when enabled, and previous versions |
| `%TEMP%\verbatim_url_imports` | Downloaded media |
| Chosen output folders | Manual exports and automatic Folder Watch exports |

If Windows application storage is unavailable, the fallback is `.verbatim_data` in the working directory. Local project files and settings are not encrypted by the app. Uninstalling the app or removing a queue entry does not securely erase those files. Review backups and exported copies separately.

## Reporting a security issue

Use **Security → Report a vulnerability** on GitHub if available. If private reporting is unavailable, open an issue asking for a private contact method without posting sensitive details. Include the app version, Windows version, selected backend, and reproduction steps using synthetic audio. Keep real recordings, transcripts, project files, database files, API keys, and unredacted logs out of public issues.
