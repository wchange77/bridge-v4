[CmdletBinding(DefaultParameterSetName = 'Build')]
param(
  [Parameter(ParameterSetName = 'Build')]
  [string]$OutputDirectory,
  [Parameter(ParameterSetName = 'Build')]
  [switch]$Offline,
  [Parameter(Mandatory = $true, ParameterSetName = 'Verify')]
  [string]$VerifyDirectory
)

$ErrorActionPreference = 'Stop'
$Node = Get-Command node -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if (!$Node) {
  [Console]::Error.WriteLine('Release launcher could not find node.exe. Install the project Node version and add it to PATH.')
  exit 127
}
$Arguments = @((Join-Path $PSScriptRoot 'release-artifacts.mjs'))
if ($PSCmdlet.ParameterSetName -eq 'Verify') {
  $Arguments += @('--verify', $VerifyDirectory)
} else {
  if ($OutputDirectory) { $Arguments += @('--output', $OutputDirectory) }
  if ($Offline) { $Arguments += '--offline' }
}
# Windows PowerShell 5.1 treats native command stderr output (such as Tauri CLI Info logs)
# as a terminating error under $ErrorActionPreference='Stop'. Rely on $LASTEXITCODE instead.
$prevErrorAction = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
try {
  & $Node.Source @Arguments
  $exitCode = $LASTEXITCODE
} finally {
  $ErrorActionPreference = $prevErrorAction
}
exit $exitCode
