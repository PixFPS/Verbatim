#requires -Version 7.0
# Looks after the pinned commits of github.com/PixFPS repositories in Cargo.toml.
#   ./pin.ps1            move the pin to the newest commit on that repository's public main
#   ./pin.ps1 <commit>   move it to this commit
#   ./pin.ps1 -Check     change nothing, and fail if a release can't be built from this state
#   ./pin.ps1 -Local     build with the repositories' folders beside this one, for daily work
#   ./pin.ps1 -Pinned    build with the pinned commits again
param([string]$Commit, [switch]$Check, [switch]$Local, [switch]$Pinned)
$ErrorActionPreference = 'Stop'
$prefix = 'git+https://github.com/PixFPS/'
Push-Location $PSScriptRoot
try {
    $manifests = @(git ls-files 'Cargo.toml' '*/Cargo.toml')
    $pattern = 'git = "(https://github\.com/PixFPS/[\w-]+)", rev = "([0-9a-f]{40})"'
    $pins = @($manifests | ForEach-Object { [regex]::Matches([IO.File]::ReadAllText((Join-Path $PWD $_)), $pattern) } |
        ForEach-Object { "$($_.Groups[1].Value) $($_.Groups[2].Value)" } | Sort-Object -Unique)
    if ($pins.Count -ne 1) { throw "Expected one pinned commit, found: $($pins -join ', ')" }
    $url, $rev = $pins[0] -split ' '

    $override = '.cargo/local.toml'
    if ($Local) {
        foreach ($m in [regex]::Matches([IO.File]::ReadAllText((Join-Path $PWD '.cargo/local.example.toml')), 'path = "([^"]+)"')) {
            if (!(Test-Path -LiteralPath (Join-Path $PWD $m.Groups[1].Value 'Cargo.toml'))) { throw "Clone the other repository beside this one first: $($m.Groups[1].Value) is missing." }
        }
        if (!(Test-Path -LiteralPath $override)) { Copy-Item -LiteralPath .cargo/local.example.toml $override }
    } elseif ($Pinned) {
        if (Test-Path -LiteralPath $override) {
            if ((Get-FileHash $override).Hash -ne (Get-FileHash .cargo/local.example.toml).Hash) { throw "$override holds settings of your own. Take out its [patch] lines and run this again." }
            Remove-Item -LiteralPath $override
        }
    } elseif (Test-Path -LiteralPath $override) {
        throw "This folder builds with the folders beside it, not with the pinned commit. Run ./pin.ps1 -Pinned first."
    }

    # Runs a block with the public main branch of a repository in a temporary folder.
    function Use-PublicMain([string]$Url, [scriptblock]$Do) {
        $clone = Join-Path ([IO.Path]::GetTempPath()) "pin-$([guid]::NewGuid().ToString('n'))"
        try {
            git clone -q --bare --single-branch --branch main $Url $clone
            if ($LASTEXITCODE) { throw "Could not read $Url" }
            & $Do $clone
        } finally {
            Remove-Item -LiteralPath $clone -Recurse -Force -ErrorAction Ignore
        }
    }
    function Assert-Public([string]$Url, [string]$Rev) {
        Use-PublicMain $Url {
            param($clone)
            git -C $clone merge-base --is-ancestor $Rev main 2>$null
            if ($LASTEXITCODE) { throw "$Rev is not on the public main branch of $Url. Push it there first." }
        }
    }
    function Get-Metadata([string[]]$Options) {
        $json = cargo metadata --format-version 1 @Options
        if ($LASTEXITCODE) { throw 'Cargo could not read the dependencies. If Cargo.lock still points at local folders, run ./pin.ps1 -Pinned.' }
        $json | ConvertFrom-Json
    }
    # The folder where Cargo keeps the pinned repository.
    function Get-PinnedRoot($Metadata) {
        $package = $Metadata.packages | Where-Object { $_.source -and $_.source.StartsWith("git+$url") } | Select-Object -First 1
        if (!$package) { throw "Nothing is built from $url." }
        $folder = Split-Path $package.manifest_path
        while (!(Test-Path -LiteralPath (Join-Path $folder 'Cargo.lock'))) { $folder = Split-Path $folder }
        $folder
    }
    function Get-Locked([string]$Root) {
        [regex]::Matches([IO.File]::ReadAllText((Join-Path $Root 'Cargo.lock')), '(?m)^name = "([^"]+)"\r?\nversion = "([^"]+)"') |
            ForEach-Object { [pscustomobject]@{ Name = $_.Groups[1].Value; Version = $_.Groups[2].Value } }
    }
    # Versions with the same series can replace each other: 1.x, 0.2.x, 0.0.3.
    function Get-Series([string]$Version) {
        $a, $b, $c = ($Version -split '[-+]')[0] -split '\.'
        if ($a -ne '0') { $a } elseif ($b -ne '0') { "0.$b" } else { "0.0.$c" }
    }
    # Libraries that both lockfiles have, where this one chose another version.
    function Get-Drift([string]$Root) {
        $ours = @{}
        foreach ($p in Get-Locked $PWD) { $ours["$($p.Name) $(Get-Series $p.Version)"] = $p.Version }
        foreach ($p in Get-Locked $Root) {
            $mine = $ours["$($p.Name) $(Get-Series $p.Version)"]
            if ($mine -and $mine -cne $p.Version) { [pscustomobject]@{ Name = $p.Name; Mine = $mine; Theirs = $p.Version } }
        }
    }

    if ($Local) {
        $null = Get-Metadata @()
        'Building with the folders beside this one. Before committing Cargo.lock, run ./pin.ps1 -Pinned.'
        return
    }
    if (!$Check) {
        if ($Pinned) { $Commit = $rev } elseif (!$Commit) { $Commit = Use-PublicMain $url { param($clone) git -C $clone rev-parse main } }
        if ($Commit -cnotmatch '^[0-9a-f]{40}$') { throw 'Give the full 40 character commit.' }
        if (!$Pinned) { Assert-Public $url $Commit }
        foreach ($file in $manifests) {
            $path = Join-Path $PWD $file
            $text = [IO.File]::ReadAllText($path)
            $new = $text.Replace("git = `"$url`", rev = `"$rev`"", "git = `"$url`", rev = `"$Commit`"")
            if ($new -cne $text) { [IO.File]::WriteAllText($path, $new) }
        }
        # Then use the library versions that repository was tested with.
        for ($round = 1; $true; $round++) {
            $root = Get-PinnedRoot (Get-Metadata @())
            $drift = @(Get-Drift $root)
            if (!$drift.Count) { break }
            if ($round -gt 5) { throw "These versions can't be matched: $($drift.Name -join ', ')" }
            foreach ($p in $drift) {
                cargo update --quiet -p "$($p.Name)@$($p.Mine)" --precise $p.Theirs
                if ($LASTEXITCODE -and $round -gt 2) { throw "$($p.Name) can't move from $($p.Mine) to $($p.Theirs)." }
            }
        }
        "Pinned $url at $Commit.$(if (!$Pinned) { ' Run the tests, then commit Cargo.toml and Cargo.lock.' })"
        return
    }

    $metadata = Get-Metadata @('--locked')
    foreach ($p in $metadata.packages | Where-Object name -in 'speech-core', 'verbatim', 'verbatim-build') {
        $own = $metadata.workspace_members -ccontains $p.id
        if (!$own -and !("$($p.source)".StartsWith($prefix))) { throw "$($p.name) comes from $($p.manifest_path), not from a pinned commit. Remove the override." }
    }
    $engines = @($metadata.packages | Where-Object name -eq 'speech-core')
    if ($engines.Count -ne 1) { throw "Expected one speech-core, found $($engines.Count)." }
    foreach ($source in $metadata.packages.source | Where-Object { $_ -and $_.StartsWith('git+') } | Sort-Object -Unique) {
        if ($source -cnotmatch '^git\+(https://github\.com/PixFPS/[\w-]+)\?rev=([0-9a-f]{40})#\2$') { throw "Not a pinned commit: $source" }
        Assert-Public $Matches[1] $Matches[2]
    }
    $root = Get-PinnedRoot $metadata
    $drift = @(Get-Drift $root)
    if ($drift.Count) { throw "Other library versions than the pinned repository uses: $(($drift | ForEach-Object { "$($_.Name) $($_.Mine), there $($_.Theirs)" }) -join '; '). Run ./pin.ps1 $rev" }
    function Read-Text([string]$Path) { [IO.File]::ReadAllText($Path).Replace("`r`n", "`n") }
    foreach ($file in '.cargo/config.toml', '.cargo/whisper-vulkan.cmake') {
        if ((Read-Text (Join-Path $PWD $file)) -cne (Read-Text (Join-Path $root $file))) { throw "$file differs from the pinned repository's copy. Copy it over." }
    }
    $profiles = foreach ($folder in "$PWD", $root) {
        [regex]::Match((Read-Text (Join-Path $folder 'Cargo.toml')), '(?ms)^\[profile\.release\]\n.*?(?=^\[|\z)').Value.Trim()
    }
    if (!$profiles[0] -or $profiles[0] -cne $profiles[1]) { throw '[profile.release] differs from the pinned repository.' }
    "Pins are fine: $url at $rev."
} finally {
    Pop-Location
}
