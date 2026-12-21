#requires -Version 7.0
param(
    [string]$TargetDir = 'C:\vt-public-build',
    [switch]$CheckOnly,
    [string]$Compiler = 'iscc.exe'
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
        if ($value -match '(?i)[a-z]:[\\/]Users[\\/][^\\/\s]+' -or
            $value -cmatch '(?:sk-|ghp_|github_pat_|hf_)[A-Za-z0-9_-]{24,}|-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----') {
            throw "Possible local path or secret in $Path"
        }
    }
}

$tracked = @(git ls-files)
if ($LASTEXITCODE -ne 0 -or !$tracked.Count) { throw 'No Git index found.' }
git diff --quiet
if ($LASTEXITCODE -ne 0) { throw 'Review and stage source edits before packaging.' }
foreach ($path in $tracked) {
    if ($path -cnotmatch '^(\.gitattributes|SECURITY\.md|THIRD-PARTY-NOTICES|assets/fonts/OFL\.txt|\.gitignore|\.github/workflows/release\.yml|Cargo\.(lock|toml)|build\.rs|LICENSE|README\.md|assets/(fonts/[\w-]+\.ttf|verbatim\.ico)|src/[\w/-]+\.rs|installer/(Verbatim\.iss|release\.ps1)|docs/(logo|screenshots/[\w-]+)\.png)$') {
        throw "Unexpected file in release index: $path"
    }
    if ((Get-Item -Force -LiteralPath $path).Length -gt 1MB) { throw "Oversized source file: $path" }
    Assert-PublicFile $path
}
$payload = @(Get-Content installer\Verbatim.iss | Where-Object { $_ -match '^Source:' })
$expected = @('..\dist\{#MyAppExeName}', '..\dist\DirectML.dll', '..\assets\verbatim.ico', '..\LICENSE', '..\assets\fonts\OFL.txt', '..\THIRD-PARTY-NOTICES')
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
cargo build --release --locked
if ($LASTEXITCODE) { throw 'Release build failed.' }
cargo test --release --locked
if ($LASTEXITCODE) { throw 'Tests failed.' }

$exe = Join-Path $env:CARGO_TARGET_DIR 'release\verbatim.exe'
Assert-PublicFile $exe
New-Item -ItemType Directory -Force -Path dist | Out-Null
Copy-Item -LiteralPath $exe -Destination dist\Verbatim.exe -Force
[IO.File]::Copy((Join-Path $env:CARGO_TARGET_DIR 'release\DirectML.dll'), (Join-Path $PWD 'dist\DirectML.dll'), $true)
Assert-PublicFile 'dist\DirectML.dll'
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
