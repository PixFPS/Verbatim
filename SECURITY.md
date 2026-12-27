# Security and privacy

## Inspect the application

Start at [main.rs](apps/verbatim/src/main.rs). The [interface](apps/verbatim/src/ui/mod.rs) creates jobs, the [worker](apps/verbatim/src/worker/mod.rs) extracts audio and writes project files, and the [engine selector](https://github.com/PixFPS/speech-core/blob/main/src/engines/mod.rs) decides which transcription backend receives the samples.

- For local processing, download models first, use a local backend and open a file from disk. URL import and model downloads require network access.
- API mode sends audio and the initial prompt to the selected provider. Check the active endpoint before recording, enabling live preview, or enabling Folder Watch. Remote API endpoints require HTTPS. Loopback servers can use HTTP. API redirects are disabled. If the provider in use can't be read from damaged settings, no other one takes its place: the app asks which to use. Other requests follow the proxy set in Windows, HTTP or SOCKS, and a proxy setup script. They don't follow "Automatically detect settings". They trust the certificates that Windows trusts, so a company proxy that inspects traffic can read them.
- The API key field is excluded from saved settings. The base URL, prompts, and job information can be saved. Do not put credentials in URLs or prompts.
- Model downloads use HTTPS, are checked for their size and read back from disk before use. Every model file and FFmpeg must match a pinned SHA-256 digest. A file that does not match is deleted. Models downloaded before 0.2.4 stay as they are and are not checked again. The app does not verify publisher signatures. Only load models and external tools you trust.
- Playlists and scripts are refused as media files, because FFmpeg would open the files and addresses they name.
- The optional `--screenshot` argument saves an image of the app to a specified path. Screenshots may contain private content.

## Local files

| Location | Typical contents |
| --- | --- |
| `%LOCALAPPDATA%\verbatim\Verbatim\data` | Settings, queue and job history, model downloads, project directories and `logs` |
| `logs` in that folder | Up to 5 crash reports, and while the app runs what it is doing. A report has the version, the time, the place in the code, the model in use, Windows and the graphics driver. It has no names of files, no spoken text and no folders, and is never sent |
| `wordpacks` in that folder | Imported word packs, which can contain names |
| `recordings` in that folder | Live recordings while they run, and unfinished ones until you recover or discard them |
| `search` in that folder | A copy of what was said in every searched project, so searching is fast, and the list of folders to search. A project that is deleted leaves it at the next look |
| `voices.json` in that folder | The voices you chose to remember: names and voiceprints, and which speaker model made them. For someone you forgot, only a salted hash of the name stays, so that an old file never brings the voice back. Someone who has this file can still check it against names they guess. Shared by all apps built on Verbatim |
| `voice-places` in that folder | For each of these apps, the folders its projects are in, so that forgetting a voice reaches all of them |
| `forgetting.json` in that folder | Only while something of a forgotten voice may be left: where to look again |
| `folder-watch.json` in that folder | While Folder Watch is on: the folder and the names of the recordings in it, to know what is new after a restart |
| Project folders | Decoded WAV files, transcripts, word pack corrections, word timings, voice embeddings when enabled, and previous versions |
| `%TEMP%\verbatim_url_imports` | Downloaded media, until its transcription is finished or removed from the list |
| Chosen output folders | Manual exports and automatic Folder Watch exports |

If Windows application storage is unavailable, the fallback is `.verbatim_data` in the app's own folder. Local project files and settings are not encrypted by the app. Uninstalling the app or removing a queue entry does not securely erase those files. Review backups and exported copies separately.

## Reporting a security issue

Use **Security → Report a vulnerability** on GitHub if available. If private reporting is unavailable, open an issue asking for a private contact method without posting sensitive details. Include the app version, Windows version, selected backend, and reproduction steps using synthetic audio. Keep real recordings, transcripts, project files, database files, API keys, and unredacted logs out of public issues.
