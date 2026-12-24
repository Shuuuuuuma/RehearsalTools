<#
.SYNOPSIS
  学マス 実機リハーサル観戦トレース収集 ヘッドレス CLI 起動スクリプト．
.DESCRIPTION
  ビルド済みの GakumasDataCollector.exe があれば直接実行し，
  未ビルドの場合は Visual Studio Build Tools 環境を読み込んで cargo run で起動します．
.EXAMPLE
  .\tools\collect-rehearsal-cli.ps1 --list-loadouts
  .\tools\collect-rehearsal-cli.ps1 --probe
  .\tools\collect-rehearsal-cli.ps1 --iterations 0 --watch 1 --loadout current
#>
$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$ReleaseExe = Join-Path $RepoRoot "src-tauri\target\release\GakumasDataCollector.exe"
$DebugExe   = Join-Path $RepoRoot "src-tauri\target\debug\GakumasDataCollector.exe"
$LocalExe   = Join-Path $RepoRoot "GakumasDataCollector.exe"

if (Test-Path $LocalExe) {
    & $LocalExe @args
    exit $LASTEXITCODE
}
if (Test-Path $ReleaseExe) {
    & $ReleaseExe @args
    exit $LASTEXITCODE
}
if (Test-Path $DebugExe) {
    & $DebugExe @args
    exit $LASTEXITCODE
}

$VcVars = @(
    "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
    "${env:ProgramFiles}\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat",
    "${env:ProgramFiles}\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat",
    "${env:ProgramFiles}\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

$Manifest = Join-Path $RepoRoot "src-tauri\Cargo.toml"
$EscArgs = ($args | ForEach-Object { if ($_ -match '\s') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ } }) -join " "

if ($VcVars) {
    cmd /c "`"$VcVars`" >nul && cargo run --manifest-path `"$Manifest`" --bin GakumasDataCollector -- $EscArgs"
    exit $LASTEXITCODE
} else {
    cargo run --manifest-path $Manifest --bin GakumasDataCollector -- @args
    exit $LASTEXITCODE
}
