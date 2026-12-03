# 舰桥接入（@BRIDGE@）：下载安装脚本，再在这个窗口里接着做。只有登录账号时要人动手。
& {
  $ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'
  $B = '@BRIDGE@'; $C = '@CODE@'
  $K = Join-Path $env:LOCALAPPDATA 'AgentDockSelf\kit'
  try {
    New-Item -ItemType Directory -Force -Path $K | Out-Null
    $w = New-Object Net.WebClient; $w.Proxy = $null
    $w.DownloadFile("$B/v1/nodes/kit/node_install.ps1", (Join-Path $K 'node_install.ps1'))
  } catch { Write-Host ('连不上舰桥 ' + $B + ' : ' + $_.Exception.Message) -ForegroundColor Red; return }
  $a = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $K 'node_install.ps1'), '-Setup', '-Bridge', $B)
  if ($C) { $a += @('-Code', $C) }
  & powershell.exe @a
}
