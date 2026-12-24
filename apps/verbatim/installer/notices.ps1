#requires -Version 7.0
# Rebuilds THIRD-PARTY-NOTICES in the folder above from Cargo.lock and the license files inside
# each package. Run it after the last dependency change of a release, then review the diff.
# An app built on Verbatim lists only what it adds, and its installer ships both files.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new()
Push-Location (Split-Path $PSScriptRoot)
try {
    $app = [regex]::Match([IO.File]::ReadAllText((Join-Path $PWD 'Cargo.toml')), '(?m)^name = "([^"]+)"').Groups[1].Value
    $all = (cargo metadata --format-version 1 --locked | ConvertFrom-Json).packages
    if ($LASTEXITCODE) { throw 'Cargo could not read the dependencies.' }
    $dirs = @{}
    foreach ($p in $all) {
        if ("$($p.source)".StartsWith('registry+')) { $dirs["$($p.name) $($p.version)"] = @{ Dir = Split-Path $p.manifest_path; License = $p.license ?? "see $($p.license_file)" } }
    }

    # Everything linked into the Windows app, and the macros that write code into it.
    function Get-Packages([string]$Package) {
        $lines = cargo tree --locked -p $Package -e normal --target x86_64-pc-windows-msvc --prefix none --format '{p}'
        if ($LASTEXITCODE) { throw "Cargo could not list what $Package uses." }
        $names = foreach ($line in $lines) { if ($line -match '^(\S+) v(\S+)') { "$($Matches[1]) $($Matches[2])" } }
        $names | Where-Object { $dirs.ContainsKey($_) } | Sort-Object -Unique
    }

    function Read-Text([string]$Path) { [IO.File]::ReadAllText($Path).Replace("`r`n", "`n").TrimStart([char]0xFEFF).Trim("`n") }

    function New-Notices([string]$Intro, [string[]]$Packages, [string[]]$Extra) {
        $index = $Packages | ForEach-Object { $n, $v = $_ -split ' '; "$_  |  $($dirs[$_].License)  |  https://crates.io/crates/$n/$v" }
        # The same text is printed once, under every package that has it.
        $texts = [ordered]@{}
        $without = [Collections.Generic.List[string]]::new()
        foreach ($p in $Packages) {
            $files = @(Get-ChildItem -LiteralPath $dirs[$p].Dir -File | Where-Object Name -match '^(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)' | Sort-Object Name)
            if (!$files.Count) {
                # Some packages ship without their license file. Keep the text found for them before.
                $n = ($p -split ' ')[0]
                if (!$known.ContainsKey($n)) { $without.Add($p); continue }
                foreach ($text in $known[$n]) {
                    if (!$texts.Contains($text)) { $texts[$text] = [Collections.Generic.List[string]]::new() }
                    if (!$texts[$text].Contains($p)) { $texts[$text].Add($p) }
                }
            }
            foreach ($f in $files) {
                $text = Read-Text $f.FullName
                if (!$text) { continue }
                if (!$texts.Contains($text)) { $texts[$text] = [Collections.Generic.List[string]]::new() }
                if (!$texts[$text].Contains($p)) { $texts[$text].Add($p) }
            }
        }
        if ($without.Count) { Write-Host "No license text found, add it by hand: $($without -join ', ')" }
        $sections = foreach ($text in $texts.Keys) { "--- $($texts[$text] -join ', ') ---`n`n$text`n" }
        (@($Intro, '') + $index + '' + (@($sections) + $Extra -join "`n")) -join "`n"
    }

    $verbatim = Join-Path (Split-Path ($all | Where-Object name -eq 'verbatim').manifest_path) 'THIRD-PARTY-NOTICES'
    $old = [IO.File]::ReadAllText($verbatim).Replace("`r`n", "`n")
    $known = @{}
    $mine = Join-Path $PWD 'THIRD-PARTY-NOTICES'
    $before = if ($app -ne 'verbatim' -and (Test-Path -LiteralPath $mine)) { [IO.File]::ReadAllText($mine).Replace("`r`n", "`n") }
    foreach ($part in [regex]::Split("$old`n$before", '(?m)^(?=--- [a-zA-Z][\w-]* \d[^/\n]* ---$)')) {
        if ($part -notmatch '^--- ([^\n]+) ---\n') { continue }
        $names = $Matches[1] -split ', ' | ForEach-Object { ($_ -split ' ')[0] }
        $text = $part.Substring($part.IndexOf("`n")).Trim("`n")
        $text = ($text -split '\n--- [^\n]+ ---\n')[0].Trim("`n")
        foreach ($n in $names) { $known[$n] = @($known[$n] | Where-Object { $_ }) + $text }
    }
    if ($app -ne 'verbatim') {
        $base = @([regex]::Matches($old, '(?m)^(\S+ \d\S*)  \|  ') | ForEach-Object { $_.Groups[1].Value })
        $added = @(Get-Packages $app | Where-Object { $base -cnotcontains $_ })
        $name = (Get-Culture).TextInfo.ToTitleCase($app)
        $intro = "${name}: third-party notices for what it adds to Verbatim`n`nVerbatim's own notices, in THIRD-PARTY-NOTICES, apply to $name too. The packages below are used only by $name. Source is available at the versioned links."
        [IO.File]::WriteAllText((Join-Path $PWD 'THIRD-PARTY-NOTICES'), (New-Notices $intro $added @()))
        "$name adds $($added.Count) packages to Verbatim's $($base.Count)."
        return
    }
    $intro = ($old -split "`n`n")[0..1] -join "`n`n"
    # ONNX Runtime's notices come from its own release. Replace them by hand when it changes.
    $onnx = [regex]::Match($old, '(?s)--- ONNX Runtime [\d.]+ ---.*?--- ONNX Runtime [\d.]+ third-party notices ---.*?(?=\n--- \S+ \d[^\n]* ---\n|\z)').Value.TrimEnd("`n")
    if (!$onnx) { throw 'The ONNX Runtime section is missing from the old notices.' }
    $base = @(Get-Packages 'verbatim')
    $fonts = $base | Where-Object { $_ -match '^epaint_default_fonts ' }
    $whisper = $base | Where-Object { $_ -match '^whisper-rs-sys ' }
    $extra = @(Get-ChildItem -LiteralPath (Join-Path $dirs[$fonts].Dir 'fonts') -Filter *.txt | Sort-Object Name | ForEach-Object { "--- $fonts / $($_.Name) ---`n`n$(Read-Text $_.FullName)`n" })
    $extra += "--- whisper.cpp (bundled with $whisper) ---`n`n$(Read-Text (Join-Path $dirs[$whisper].Dir 'whisper.cpp/LICENSE'))`n"
    $extra += "$onnx`n"
    [IO.File]::WriteAllText($verbatim, (New-Notices $intro $base $extra))
    "Verbatim: $($base.Count) packages."
} finally {
    Pop-Location
}
