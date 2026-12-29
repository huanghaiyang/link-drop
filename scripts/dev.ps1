#requires -Version 7
<#
.SYNOPSIS
  开发模式：同时启动 Vite 开发服务器（5183）与 Rust 无界面服务（8787），验证网页端热更新。

.DESCRIPTION
  - Vite 把 /api、/d/、/ws 代理到 Rust 后端（LINKDROP_BACKEND 可改，默认 http://127.0.0.1:8787）。
  - 数据目录固定为项目内 .runtime\dev-data，不向 C 盘写临时文件。
  - 浏览器打开 http://127.0.0.1:5183/ 即可；桌面界面请直接 cargo run --release。
#>
param(
    [int]$BackendPort = 8787,
    [int]$WebPort = 5183
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$runtime = Join-Path $root '.runtime'
$data = Join-Path $runtime 'dev-data'
foreach ($d in @($runtime, (Join-Path $runtime 'tmp'), $data)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}
$env:TEMP = Join-Path $runtime 'tmp'
$env:TMP = $env:TEMP
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (-not (($env:PATH -split ';') | Where-Object { $_ -and (Test-Path (Join-Path $_ 'cargo.exe')) })) {
    $env:PATH = "$cargoBin;$env:PATH"
}
$nodeBin = 'C:\Users\huanh\AppData\Roaming\nvm\v22.22.0'
if ((Test-Path $nodeBin) -and -not (($env:PATH -split ';') | Where-Object { $_ -and (Test-Path (Join-Path $_ 'npm.cmd')) })) {
    $env:PATH = "$nodeBin;$env:PATH"
}

Write-Host "[backend] cargo run --bin linkdrop-cli -- --web --port $BackendPort --data-dir $data" -ForegroundColor Cyan
$backend = Start-Process -FilePath 'pwsh' -ArgumentList @(
    '-NoProfile', '-Command',
    "Set-Location '$root'; `$env:TEMP='$(Join-Path $runtime 'tmp')'; `$env:TMP=`$env:TEMP; cargo run --bin linkdrop-cli -- --web --port $BackendPort --data-dir '$data'"
) -PassThru -WindowStyle Hidden

Start-Sleep -Seconds 2
$env:LINKDROP_BACKEND = "http://127.0.0.1:$BackendPort"
Push-Location (Join-Path $root 'web')
try {
    Write-Host "[web] Vite 开发服务器：http://127.0.0.1:$WebPort/  （代理到 $env:LINKDROP_BACKEND）" -ForegroundColor Cyan
    npm run dev -- --port $WebPort
} finally {
    Pop-Location
    if ($backend -and -not $backend.HasExited) { Stop-Process -Id $backend.Id -Force -ErrorAction SilentlyContinue }
    # cargo run 的子进程可能仍在监听端口
    Get-CimInstance Win32_Process -Filter "Name='linkdrop-cli.exe'" | Where-Object { $_.CommandLine -like "*$data*" } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
}