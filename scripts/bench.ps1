# Startup benchmark: SabiCode vs. VS Code, both measured the same way from outside (Phase 7).
#
#   pwsh scripts/bench.ps1 [-Runs 5] [-Folder <workspace>] [-Code <path to Code.exe>]
#
# For each run: launch with a fresh, empty profile (scratch user-data and extensions dirs), measure the
# time until the main process has a top-level window, wait -Settle seconds, then sum the working set and the
# private bytes of the whole process tree (VS Code = main + GPU + renderer + extension host + utility
# processes; working set double-counts shared DLL pages, private bytes do not). Reports medians.
# `cargo run -p xtask -- bench` measures SabiCode's own first-frame time from inside the process.

param(
    [int]$Runs = 5,
    [string]$Folder = '',
    [string]$Code = "$env:LOCALAPPDATA\Programs\Microsoft VS Code\Code.exe",
    [int]$Settle = 5
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$sabi = Join-Path $root 'target\release\sabicode.exe'
if (-not (Test-Path $sabi)) {
    Write-Host 'Building SabiCode (release)...'
    cargo build --release -p sabicode --manifest-path (Join-Path $root 'Cargo.toml')
}

# Descendants of $rootId. Only processes created after $since count: Windows reuses PIDs, and a stale
# ParentProcessId would otherwise pull unrelated processes into the tree (and into Stop-Process).
function Get-TreeIds([int]$rootId, [datetime]$since) {
    $all = Get-CimInstance Win32_Process | Where-Object { $_.CreationDate -ge $since } | Select-Object ProcessId, ParentProcessId
    $ids = [System.Collections.Generic.List[int]]::new()
    $ids.Add($rootId)
    for ($i = 0; $i -lt $ids.Count; $i++) {
        foreach ($p in $all) { if ($p.ParentProcessId -eq $ids[$i] -and -not $ids.Contains([int]$p.ProcessId)) { $ids.Add([int]$p.ProcessId) } }
    }
    $ids
}

function Measure-App([string]$name, [scriptblock]$launch) {
    $times = @(); $mems = @(); $privs = @(); $counts = @()
    for ($r = 1; $r -le $Runs; $r++) {
        $scratch = Join-Path ([IO.Path]::GetTempPath()) "sabibench-$name-$r"
        Remove-Item -Recurse -Force $scratch -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Force $scratch | Out-Null
        $since = (Get-Date).AddSeconds(-1)
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $p = & $launch $scratch
        # Both apps' main process owns the top-level window (Electron's browser process / SabiCode itself).
        while ($sw.ElapsedMilliseconds -lt 60000) {
            $p.Refresh()
            if ($p.MainWindowHandle -ne 0) { break }
            Start-Sleep -Milliseconds 5
        }
        $ms = $sw.ElapsedMilliseconds
        Start-Sleep -Seconds $Settle
        $tree = Get-Process -Id (Get-TreeIds $p.Id $since) -ErrorAction SilentlyContinue
        $mb = ($tree | Measure-Object WorkingSet64 -Sum).Sum / 1MB
        $priv = ($tree | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB
        $times += $ms; $mems += $mb; $privs += $priv; $counts += $tree.Count
        '{0} run {1}: window {2} ms, working set {3:N1} MB, private {4:N1} MB ({5} processes)' -f $name, $r, $ms, $mb, $priv, $tree.Count | Write-Host
        $tree | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 1
        Remove-Item -Recurse -Force $scratch -ErrorAction SilentlyContinue
    }
    $mid = [math]::Floor($Runs / 2)
    [pscustomobject]@{
        App = $name
        'Window (ms)' = ($times | Sort-Object)[$mid]
        'Working set (MB)' = [math]::Round(($mems | Sort-Object)[$mid], 1)
        'Private (MB)' = [math]::Round(($privs | Sort-Object)[$mid], 1)
        Processes = ($counts | Sort-Object)[$mid]
    }
}

# Default workspace: a small neutral project (no Cargo.toml / tsconfig), so neither editor starts a
# language server and both open the same files.
if (-not $Folder) {
    $Folder = Join-Path ([IO.Path]::GetTempPath()) 'sabibench-workspace'
    New-Item -ItemType Directory -Force (Join-Path $Folder 'src') | Out-Null
    Set-Content (Join-Path $Folder 'README.md') "# Bench`n`nA small workspace for startup measurements.`n"
    Set-Content (Join-Path $Folder 'src\app.js') ((1..200 | ForEach-Object { "function f$_(a, b) { return a + b * $_; }" }) -join "`n")
    Set-Content (Join-Path $Folder 'src\data.json') ('{ "items": [' + ((1..200) -join ', ') + '] }')
}

# This script may run inside VS Code (integrated terminal / extension host): drop the variables that make
# Code.exe behave as plain Node or reattach to the parent instance.
$inherited = Get-ChildItem Env: | Where-Object { $_.Name -match '^(ELECTRON_|VSCODE_)' }
$inherited | ForEach-Object { Remove-Item "Env:$($_.Name)" }

$results = @()
$results += Measure-App 'SabiCode' {
    param($scratch)
    $env:SABICODE_USER_DATA_DIR = Join-Path $scratch 'data'
    $env:SABICODE_EXTENSIONS_DIR = Join-Path $scratch 'extensions'
    try { Start-Process $sabi -ArgumentList "`"$Folder`"" -PassThru }
    finally { Remove-Item Env:SABICODE_USER_DATA_DIR, Env:SABICODE_EXTENSIONS_DIR }
}
if (Test-Path $Code) {
    $results += Measure-App 'VS Code' {
        param($scratch)
        Start-Process $Code -ArgumentList '--new-window', '--disable-workspace-trust', '--skip-welcome', '--skip-release-notes',
            "--user-data-dir=`"$scratch\data`"", "--extensions-dir=`"$scratch\extensions`"", "`"$Folder`"" -PassThru
    }
} else {
    Write-Host "VS Code not found at $Code (pass -Code); skipping the comparison"
}
$inherited | ForEach-Object { Set-Item "Env:$($_.Name)" $_.Value }
"Workspace: $Folder"
$results | Format-Table -AutoSize
