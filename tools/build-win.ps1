# v4 Phase 0 Windows 本机构建与基础自检脚本（UTF-8 with BOM）
param(
    [switch]$Release,
    [switch]$Offline,
    [switch]$SkipSelftest,
    [string]$TargetDir = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Manifest = Join-Path $Root "rust\Cargo.toml"

if (-not $TargetDir) {
    $TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "rust\target" }
}
$env:CARGO_TARGET_DIR = $TargetDir

$argsList = @("build", "--manifest-path", $Manifest, "--locked")
if ($Release) { $argsList += "--release" }
if ($Offline) { $argsList += "--offline" }

Write-Host "==> cargo $($argsList -join ' ')"
& cargo @argsList
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$profile = if ($Release) { "release" } else { "debug" }
$exe = Join-Path $TargetDir "$profile\bridge.exe"
if (-not (Test-Path $exe)) {
    throw "未找到产物：$exe"
}
Write-Host "产物就绪：$exe"

if (-not $SkipSelftest) {
    Write-Host "==> 运行 bridge.exe --help 冒烟"
    & $exe --help | Select-Object -First 8
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
