#Requires -Version 5.1

$ErrorActionPreference = 'Stop'
if (!$args.Count -or ($args.Count -eq 1 -and $args[0] -in '-h', '--help', '-Help')) {
    Write-Output @'
Usage: install-vessel.ps1 --state WSL_DIR --lan-ip IP [--port PORT] [--owner ID]
                          [--vessel-url ORIGIN]
                          [--local-llm-url URL --local-llm-model MODEL]

Set BRIDGE_VESSEL_LINUX_BUNDLE to the absolute WSL path of the extracted
Linux x86_64 release if this script is outside that bundle. Use a state
directory on the WSL Linux filesystem so bridge can enforce 0700/0600.
'@
    exit 0
}

$aliases = @{
    '-State' = '--state'
    '-LanIp' = '--lan-ip'
    '-Port' = '--port'
    '-Owner' = '--owner'
    '-VesselUrl' = '--vessel-url'
    '-LocalLlmUrl' = '--local-llm-url'
    '-LocalLlmModel' = '--local-llm-model'
}
$forward = @(for ($i = 0; $i -lt $args.Count; $i += 2) {
    $flag = $args[$i]
    if ($aliases.ContainsKey($flag)) { $flag = $aliases[$flag] }
    $flag
    if ($i + 1 -lt $args.Count) { $args[$i + 1] }
})
$stateIndex = [array]::IndexOf($forward, '--state')
if ($stateIndex -lt 0 -or $forward[$stateIndex + 1] -notmatch '^/') {
    throw 'Specify --state with an absolute path on the WSL Linux filesystem.'
}

$wsl = (Get-Command wsl.exe -CommandType Application | Select-Object -First 1).Source
$bundle = $env:BRIDGE_VESSEL_LINUX_BUNDLE
if (!$bundle) {
    if (!(Test-Path -LiteralPath (Join-Path $PSScriptRoot 'bridge') -PathType Leaf)) {
        throw 'Extract the Linux x86_64 release in WSL and set BRIDGE_VESSEL_LINUX_BUNDLE to its WSL path.'
    }
    $bundle = & $wsl --exec wslpath -a -u $PSScriptRoot
    if ($LASTEXITCODE -ne 0) { throw 'Could not resolve the bundle path in WSL.' }
}
if ($bundle -notmatch '^/') { throw 'BRIDGE_VESSEL_LINUX_BUNDLE must be an absolute WSL path.' }

& $wsl --exec bash "${bundle}/install-vessel.sh" @forward
exit $LASTEXITCODE
