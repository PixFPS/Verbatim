#requires -Version 7.0
# Runs the tests `cargo test` skips, because they need models, a graphics card, FFmpeg, sound or the internet.
# This is only the list of Verbatim's own ones. speech-core's slow-tests.ps1 runs them, and explains the options:
#   ./slow-tests.ps1, or with -Only <groups>, -Match <name>, -Models <folder>, -ThisPC
param([string[]]$Only, [string]$Match, [string]$Models, [switch]$ThisPC, [int]$Minutes)
$ErrorActionPreference = 'Stop'

$list = {
    # Programs that other tests start and kill. Alone they do nothing.
    @{ Group = 'Helpers'; LeftOut = 'started by other tests'; Tests = '*child', '*child_that_is_closed' }
    @{ Group = 'Helpers'; LeftOut = 'needs a program built from version 0.1.16, see T4_OLD in the test'; Tests = '*::a_project_open_in_0_1_16_and_here_loses_nothing' }
    @{ Group = 'This PC'; Needs = 'thispc'; Tests = '*::loopback_clock_tracks_active_time', '*::a_real_device_opens_again_after_waking', '*::the_real_bin_gets_the_file' }
    @{ Group = 'Alone'; Tests = '*::update_tests::*', '*::setup_does_not_download_ffmpeg_a_second_time', 'an_end_that_only_windows_saw_leaves_a_report', '*::a_redirect_to_a_name_only_the_proxy_knows_is_refused' }
    @{ Group = 'Internet'; Needs = 'internet'; Tests = 'update::downloads_and_verifies_a_published_installer' }
    @{ Group = 'FFmpeg'; Needs = 'ffmpeg'; Tests = '*::an_imported_playlist_cannot_open_other_files', '*::holds_odd_names_reach_ffmpeg_unchanged', '*::every_kind_of_file_the_app_offers_opens' }
    @{ Group = 'Parakeet'; Needs = 'parakeet', 'vad', 'speakers', 'voices', 'ffmpeg'; Tests = '*::every_sentence_is_where_it_was_said', '*::a_late_track_is_answered_after_the_question' }
    @{ Group = 'Parakeet'; Needs = 'parakeet', 'vad', 'speakers', 'ffmpeg'; Tests = '*::an_empty_track_does_not_cost_the_others' }
    @{ Group = 'Parakeet'; Needs = 'parakeet', 'vad', 'speakers', 'voices'; Tests = '*::the_default_model_works_with_gpu_acceleration_off', '*::default_parakeet_and_nemotron_end_to_end', '*::known_voices_get_their_names_in_the_next_transcription' }
    @{ Group = 'Parakeet'; Needs = 'parakeet', 'vad', 'speakers', 'voices'; Tests = '*::word_packs_reach_the_saved_transcript'
        Data = { param($data) New-Links "$work\models" "$data\models"; $null = New-Item -ItemType Directory "$data\wordpacks"; Copy-Item "$sounds\pack.json" "$data\wordpacks" } }
    @{ Group = 'Parakeet'; Needs = 'parakeet', 'vad', 'speakers', 'voices', 'ffmpeg', 'pack'; Tests = '*::two_tracks_at_once_are_faster_and_change_nothing'; Env = @{ VERBATIM_TEST_WAV = "$sounds\two.mp4" } }
    @{ Group = 'Speakers'; Needs = 'speakers', 'voices'; Tests = '*::the_real_model_tells_two_voices_apart' }
    @{ Group = 'Speakers'; Needs = 'speakers'; Tests = '*::regrouping_a_silent_recording_keeps_its_lines_for_review' }
    @{ Group = 'Whisper'; Needs = 'whisper', 'vad', 'speakers', 'voices'; Tests = '*::watched_job_preserves_project_and_numbers_its_exports', '*::unicode_paths_and_device_name_titles_transcribe_and_reopen', '*::tiny_and_silent_recordings_finish_cleanly' }
    @{ Group = 'Pictures'; Tests = '*::every_page', '*::long_texts_in_pictures', '*::scripts_in_pictures', '*::all_texts'
        Env = @{ VERBATIM_LOOK_DIR = (New-Item -ItemType Directory -Force "$work\pictures").FullName } }
    # They print times and fail only if something breaks.
    @{ Group = 'Times'; Tests = '*::time_*', '*::how_long_*', '*::search_speed', '*::ok_five_thousand_projects' }
}

Push-Location $PSScriptRoot
try { $packages = (cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json).packages } finally { Pop-Location }
$runner = Join-Path (Split-Path ($packages | Where-Object name -EQ speech-core).manifest_path) slow-tests.ps1
if (!(Test-Path -LiteralPath $runner)) { throw "The pinned speech-core has no slow-tests.ps1 yet. Move the pin with ./pin.ps1." }
& $runner @PSBoundParameters -Repository $PSScriptRoot -List $list
exit $LASTEXITCODE
