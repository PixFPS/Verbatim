#requires -Version 7.0
param(
    # Short, because Whisper's build makes long paths in it. Never in the root of a drive.
    [string]$TargetDir = "$env:USERPROFILE\Projects\_builds\vt",
    [switch]$CheckOnly,
    # Only where the same commit is tested beside it, as in release.yml.
    [switch]$SkipTests,
    [string]$Compiler = 'iscc.exe',
    [string]$SmokeModel,
    [string]$SmokeWav
)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {

function Assert-PublicFile([string]$Path) {
    $file = Get-Item -Force -LiteralPath $Path
    if (($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $file.Length -eq 0 -or $file.Length -gt 160MB) {
        throw "Unexpected size or link for $Path"
    }
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    $text = [Text.Encoding]::ASCII.GetString($bytes)
    # Check ASCII and unaligned UTF-16LE paths without printing any matched secrets.
    foreach ($value in @($text, $text.Replace([string][char]0, ''))) {
        if ($value -match '(?i)[a-z]:[\\/]+Users[\\/]+[^\\/\s]+' -or
            $value -cmatch '(?:sk-|ghp_|github_pat_|hf_)[A-Za-z0-9_-]{24,}|-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----') {
            throw "Possible local path or secret in $Path"
        }
    }
}

# The whole workspace is published together, so check every tracked file in it,
# not only Verbatim's.
$root = (git rev-parse --show-toplevel)
if ($LASTEXITCODE -ne 0) { throw 'No Git repository found.' }
$tracked = @(git -C $root ls-files)
if ($LASTEXITCODE -ne 0 -or !$tracked.Count) { throw 'No Git index found.' }
git -C $root diff --quiet
if ($LASTEXITCODE -ne 0) { throw 'Review and stage source edits before packaging.' }
$allowed = '^(' + (@(
    '\.cargo/(config\.toml|local\.example\.toml|whisper-vulkan\.cmake)|(check-public|pin|slow-tests)\.ps1'
    '\.gitattributes|\.gitignore|SECURITY\.md|LICENSE|README\.md|Cargo\.(lock|toml)|\.github/workflows/[\w-]+\.yml'
    'apps/verbatim/(THIRD-PARTY-NOTICES|assets/fonts/OFL\.txt|Cargo\.toml|build\.rs|assets/(fonts/[\w-]+\.ttf|logos/[\w-]+\.png|verbatim\.ico)|(src|tests)/[\w/-]+\.rs|installer/(Verbatim\.iss|(notices|release)\.ps1)|docs/(logo|screenshots/[\w-]+)\.png)'
    'build-support/(Cargo\.toml|installer\.iss|(names|windows)\.rs)'
) -join '|') + ')$'
foreach ($path in $tracked) {
    if ($path -cnotmatch $allowed) {
        throw "Not a public file: $path. Releases are built from the public branch."
    }
    $full = Join-Path $root $path
    if ((Get-Item -Force -LiteralPath $full).Length -gt 1MB) { throw "Oversized source file: $path" }
    Assert-PublicFile $full
}
& "$root/check-public.ps1"
# The engine must come from a commit anyone can fetch, never from a local folder.
& "$root/pin.ps1" -Check
$payload = @(Get-Content installer\Verbatim.iss, ..\..\build-support\installer.iss | Where-Object { $_ -match '^\s*Source:' })
$expected = @('..\dist\{#MyAppExeName}', '..\dist\DirectML.dll', '..\assets\verbatim.ico', '..\..\..\LICENSE', '..\assets\fonts\OFL.txt', '..\THIRD-PARTY-NOTICES')
if ($payload.Count -ne $expected.Count) { throw 'Unexpected installer file count.' }
foreach ($entry in $expected) {
    if ($payload -cnotcontains ('Source: "' + $entry + '"; DestDir: "{app}"; Flags: ignoreversion')) {
        throw 'Installer payload has changed. Review before publishing.'
    }
}

if ($CheckOnly) { return }
$env:CARGO_TARGET_DIR = [IO.Path]::GetFullPath($TargetDir)
$env:CMAKE_GENERATOR = 'Ninja'
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$env:USERPROFILE=/build"
    "--remap-path-prefix=$($env:USERPROFILE.Replace('\','/'))=/build"
    '-Clink-arg=/DEBUG:NONE'
) -join [char]31
# The same for C++: Whisper's messages name its source files. The compiler reads this variable.
$env:CL = "`"/d1trimfile:$env:USERPROFILE`" $env:CL"
# Lists the functions of the app, for its crash reports.
$env:LINK_MAP = Join-Path $env:CARGO_TARGET_DIR 'verbatim.map'
cargo build --release --locked
if ($LASTEXITCODE) { throw 'Release build failed.' }
if (!$SkipTests) {
    cargo test --release --locked --no-fail-fast
    if ($LASTEXITCODE) { throw 'Tests failed.' }
}

$exe = Join-Path $env:CARGO_TARGET_DIR 'release\verbatim.exe'
$caches = @(Get-ChildItem (Join-Path $env:CARGO_TARGET_DIR 'release\build') -Filter CMakeCache.txt -Recurse |
    Where-Object { Select-String -Quiet -LiteralPath $_.FullName -Pattern '^CMAKE_PROJECT_NAME:STATIC=whisper' })
if (!$caches.Count -or ($caches | Where-Object {
    !(Select-String -Quiet -LiteralPath $_.FullName -Pattern '^GGML_NATIVE:(BOOL|UNINITIALIZED)=OFF$')
})) { throw 'Whisper CPU portability check failed. Use a fresh release target directory with GGML_NATIVE=OFF.' }
if ($SmokeModel -or $SmokeWav) {
    if (!$SmokeModel -or !$SmokeWav) { throw 'Provide both -SmokeModel and -SmokeWav.' }
    $model = (Resolve-Path -LiteralPath $SmokeModel).Path
    $wav = (Resolve-Path -LiteralPath $SmokeWav).Path
    $smoke = Start-Process -FilePath $exe -ArgumentList @('--smoke-whisper', "`"$model`"", "`"$wav`"") -WindowStyle Hidden -Wait -PassThru
    if ($smoke.ExitCode) { throw ('Packaged executable Whisper smoke failed: 0x{0:X8}' -f $smoke.ExitCode) }
}
Assert-PublicFile $exe
New-Item -ItemType Directory -Force -Path dist | Out-Null
Copy-Item -LiteralPath $exe -Destination dist\Verbatim.exe -Force
[IO.File]::Copy((Join-Path $env:CARGO_TARGET_DIR 'release\DirectML.dll'), (Join-Path $PWD 'dist\DirectML.dll'), $true)
# DirectML.dll is Microsoft's binary, not built here, and its locale table ("hr-HR sk-SK ...")
# looks like an API key to the text scan. Pin the exact runtime that ort 2.0.0-rc.15 ships
# (DirectML 1.15.4, Microsoft-signed). Update the hash only together with ort.
$dml = Get-Item -Force -LiteralPath 'dist\DirectML.dll'
$dmlHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $dml.FullName).Hash
if (($dml.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    $dmlHash -ne '9C9E6D822561C6C41B90E6994B3E8857CF1D66DBFB1E0C4C799C7C89B4E92DA1') {
    $signature = Get-AuthenticodeSignature -LiteralPath $dml.FullName
    throw "dist\DirectML.dll is not the pinned DirectML runtime (SHA-256 $dmlHash, $($dml.Length) bytes, signature $($signature.Status): $($signature.SignerCertificate.Subject))."
}
# The names of its functions go behind the program. Then a crash on purpose has to leave a report with one.
cargo run --release --locked -p verbatim-build --example names -- $env:LINK_MAP dist\Verbatim.exe
if ($LASTEXITCODE) { throw 'The names of the functions could not be added.' }
$dataBefore = $env:VERBATIM_DATA_DIR
$env:VERBATIM_DATA_DIR = Join-Path ([IO.Path]::GetTempPath()) "crash-check-$([guid]::NewGuid().ToString('n'))"
try {
    foreach ($how in 'native', 'look') { Start-Process -FilePath dist\Verbatim.exe -ArgumentList '--smoke-crash', $how -WindowStyle Hidden -Wait }
    $report = "$(Get-Content -Raw (Join-Path $env:VERBATIM_DATA_DIR 'logs\crash-*.txt'))"
    if ($report -cnotmatch '(?m)^  verbatim::crash::crash_on_purpose  \(app\+0x') { throw 'A crash of the packaged executable leaves no readable report.' }
} finally {
    Remove-Item -LiteralPath $env:VERBATIM_DATA_DIR -Recurse -Force -ErrorAction Ignore
    $env:VERBATIM_DATA_DIR = $dataBefore
}
& $Compiler installer\Verbatim.iss
if ($LASTEXITCODE) { throw 'Inno Setup failed.' }
$version = (Select-String -LiteralPath Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$setup = "dist\Verbatim-Setup-$version-x64.exe"
Assert-PublicFile $setup
Get-FileHash -Algorithm SHA256 -LiteralPath 'dist\Verbatim.exe', 'dist\DirectML.dll', $setup
$releaseFiles = @('dist\Verbatim.exe', 'dist\DirectML.dll', $setup)
$releaseFiles | ForEach-Object {
    $digest = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant()
    "$digest  $([IO.Path]::GetFileName($_))"
} | Set-Content -LiteralPath dist\SHA256SUMS -Encoding ascii
} finally {
    Pop-Location
}
