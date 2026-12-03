#Requires -Version 5.1

$ErrorActionPreference = 'Stop'
if (!$args.Count -or ($args | Where-Object { $_ -in '-h', '--help', '-Help' })) {
    Write-Output @'
Usage: install-vessel.ps1 --state WSL_DIR --lan-ip IP [--port PORT] [--owner ID]
                          [--vessel-url ORIGIN]
                          [--local-llm-url URL --local-llm-model MODEL]

Set BRIDGE_VESSEL_LINUX_BUNDLE to the absolute WSL path of the extracted
Linux x86_64 release if this script is outside that bundle. Use a state
directory on the WSL Linux filesystem (not /mnt/*) so bridge can enforce 0700/0600.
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
$validFlags = @(
    '--state', '--lan-ip', '--port', '--owner',
    '--vessel-url', '--local-llm-url', '--local-llm-model'
)
$forward = New-Object System.Collections.Generic.List[string]
$statePath = $null
for ($i = 0; $i -lt $args.Count; $i++) {
    $rawFlag = [string]$args[$i]
    $flag = if ($aliases.ContainsKey($rawFlag)) { $aliases[$rawFlag] } else { $rawFlag }
    if ($flag -notin $validFlags) {
        throw "Unknown argument: $rawFlag"
    }
    if ($i + 1 -ge $args.Count) {
        throw "$flag requires a value."
    }
    $val = [string]$args[$i + 1]
    if ([string]::IsNullOrEmpty($val) -or $val.StartsWith('--')) {
        throw "$flag requires a value."
    }
    if ($flag -eq '--state') { $statePath = $val }
    $forward.Add($flag)
    $forward.Add($val)
    $i++
}
if ([string]::IsNullOrEmpty($statePath) -or $statePath -notmatch '^/' -or $statePath -match '^/mnt(?:/|$)') {
    throw 'Specify --state with an absolute path on the WSL Linux filesystem (not /mnt/* DrvFs).'
}

$wsl = (Get-Command wsl.exe -CommandType Application | Select-Object -First 1).Source
$bundle = $env:BRIDGE_VESSEL_LINUX_BUNDLE
if (!$bundle) {
    if (!(Test-Path -LiteralPath (Join-Path $PSScriptRoot 'bridge') -PathType Leaf)) {
        throw 'Extract the Linux x86_64 release in WSL and set BRIDGE_VESSEL_LINUX_BUNDLE to its WSL path.'
    }
    $bundle = (& $wsl --exec wslpath -a -u $PSScriptRoot).Trim()
    if ($LASTEXITCODE -ne 0) { throw 'Could not resolve the bundle path in WSL.' }
}
if ($bundle -notmatch '^/') { throw 'BRIDGE_VESSEL_LINUX_BUNDLE must be an absolute WSL path.' }

$passVars = @(
    'BRIDGE_LAN_IP', 'BRIDGE_PORT', 'BRIDGE_VESSEL_OWNER', 'BRIDGE_VESSEL_OWNER_PASSWORD',
    'BRIDGE_VESSEL_URL', 'BRIDGE_VESSEL_GIT_ROOT', 'BRIDGE_VESSEL_SHARED_ROOT',
    'VESSEL_LOCAL_LLM_URL', 'VESSEL_LOCAL_LLM_MODEL'
)
$prevWslEnv = $env:WSLENV
try {
    $entries = New-Object System.Collections.Generic.List[string]
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    if ($prevWslEnv) {
        foreach ($entry in ($prevWslEnv -split ':')) {
            if ($entry) {
                $entries.Add($entry)
                [void]$seen.Add(($entry -split '/')[0])
            }
        }
    }
    foreach ($name in $passVars) {
        $value = [Environment]::GetEnvironmentVariable($name)
        if (![string]::IsNullOrEmpty($value) -and !$seen.Contains($name)) {
            $entries.Add($name)
            [void]$seen.Add($name)
        }
    }
    if ($entries.Count) { $env:WSLENV = ($entries -join ':') }
    & $wsl --exec bash "${bundle}/install-vessel.sh" @forward
    $code = $LASTEXITCODE
} finally {
    $env:WSLENV = $prevWslEnv
}
exit $code
