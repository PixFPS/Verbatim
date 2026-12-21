# speech-core

The speech engine shared by the apps in this workspace. It contains no app names, folders or interface wording. Each app sets those at startup.

| Module | Contents |
|---|---|
| `pipeline` | `process_track` transcribes one track, groups its voices and, in Detailed mode, separates overlap. `regroup_track` rebuilds the groups for a new speaker count from the saved words and embeddings, without transcribing again. |
| `engines` | Whisper (whisper.cpp, Vulkan), Moonshine and Parakeet (ONNX), and OpenAI-compatible APIs, behind `transcribe_audio`. |
| `diarize` | Pyannote segmentation, WeSpeaker embeddings, clustering and the speaker cache. |
| `separation` | SepFormer separation of two-voice overlap and the word merge. |
| `profiles` | `VoiceEncoder`, `best_match` and `voice_sample` for enrolled voice profiles. |
| `audio` | Decoding to 16 kHz mono through Symphonia or FFmpeg, WAV output and voice activity detection. |
| `compute` | GPU and CPU settings, thread budget and ONNX sessions that fall back from DirectML to CPU. |
| `features` | Mel filter banks and speaker embedding features. |
| `models` | The model catalog, model folder, hash-checked downloads and install hints. |
| `types` | `TranscriptRow`, `WordTiming` and `ApiProfile`. |

## Files written per track

`process_track` writes three files to the output folder, named after the track's source name: `<source>.words.json`, `<source>.diarize_cache.json` and `<source>.overlap.json`. `regroup_track` reads the first two. Keep them with the session to regroup later.

## Features

`vulkan` (default) builds Whisper with Vulkan. Apps forward it as `vulkan = ["speech-core/vulkan"]`. On Windows, ONNX models use DirectML when available.

## Comparing results across changes

An ignored test writes Fast and Detailed results for a local recording, so an engine change can be compared with the rows from before it. It uses Distil-Whisper Large v3 and the speaker models from `SPEECH_MODELS_DIR`.

~~~powershell
$env:SPEECH_MODELS_DIR = "$env:LOCALAPPDATA\verbatim\Verbatim\data\models"
$env:VERBATIM_TEST_WAV = 'D:\clip.wav'
$env:VERBATIM_BASELINE_OUT = 'D:\baseline\after'
cargo test --release -p speech-core pipeline_baseline -- --ignored
~~~
