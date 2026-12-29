#requires -Version 7
<#
.SYNOPSIS
  一键构建 LinkDrop 链传：Vite 网页端 → Rust 单元测试 → release 可执行文件 → dist 打包（zip）。

.DESCRIPTION
  所有缓存与临时文件都写入项目内的 .runtime/，不向 C 盘用户临时目录写文件。
  产物：
    target\release\linkdrop.exe              桌面端单文件（CPUI 界面 + 内嵌网页端 + 图标）
    target\release\linkdrop-cli.exe          命令行 / 无界面服务
    dist\LinkDrop\                           可分发目录（exe + README.md + LICENSE + docs）
    dist\LinkDrop-<version>-win64.zip        便携压缩包

.PARAMETER SkipFrontend
  跳过 npm run build（复用现有 web\dist；改过前端源码时不要加）。

.PARAMETER SkipTests
  跳过 cargo test --lib。

.PARAMETER SkipPackage
  只构建 exe，不生成 dist 目录与 zip。

.EXAMPLE
  pwsh -File scripts\build.ps1
  pwsh -File scripts\build.ps1 -SkipFrontend -SkipTests
#>
param(
    [switch]$SkipFrontend,
    [switch]$SkipTests,
    [switch]$SkipPackage
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$runtime = Join-Path $root '.runtime'
foreach ($d in @($runtime, (Join-Path $runtime 'tmp'), (Join-Path $runtime 'npm-cache'))) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}

# 全程不写 C 盘临时目录：TEMP/TMP/npm 缓存/Cargo target 全部落在项目内
$env:TEMP = Join-Path $runtime 'tmp'
$env:TMP = $env:TEMP
$env:npm_config_cache = Join-Path $runtime 'npm-cache'
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (-not (($env:PATH -split ';') | Where-Object { $_ -and (Test-Path (Join-Path $_ 'cargo.exe')) })) {
    $env:PATH = "$cargoBin;$env:PATH"
}
$nodeBin = 'C:\Users\huanh\AppData\Roaming\nvm\v22.22.0'
if ((Test-Path $nodeBin) -and -not (($env:PATH -split ';') | Where-Object { $_ -and (Test-Path (Join-Path $_ 'npm.cmd')) })) {
    $env:PATH = "$nodeBin;$env:PATH"
}

$versionLine = Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
$version = if ($versionLine) { $versionLine.Matches[0].Groups[1].Value } else { '0.0.0' }

Push-Location $root
try {
    if (-not $SkipFrontend) {
        Write-Host '[1/4] 构建 Vite 网页端…' -ForegroundColor Cyan
        Push-Location (Join-Path $root 'web')
        try {
            if (-not (Test-Path 'node_modules')) {
                npm install --no-audit --no-fund
                if ($LASTEXITCODE -ne 0) { throw "npm install 失败（exit $LASTEXITCODE）" }
            }
            npm run build
            if ($LASTEXITCODE -ne 0) { throw "网页端构建失败（exit $LASTEXITCODE）" }
        } finally {
            Pop-Location
        }
    } else {
        Write-Host '[1/4] 跳过网页端构建（复用 web\dist）' -ForegroundColor DarkGray
    }

    if (-not $SkipTests) {
        Write-Host '[2/4] 运行 Rust 单元测试…' -ForegroundColor Cyan
        cargo test --lib
        if ($LASTEXITCODE -ne 0) { throw "cargo test 失败（exit $LASTEXITCODE）" }
    } else {
        Write-Host '[2/4] 跳过单元测试' -ForegroundColor DarkGray
    }

    Write-Host '[3/4] 构建 release 可执行文件…' -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release 失败（exit $LASTEXITCODE）" }

    $exe = Join-Path $root 'target\release\linkdrop.exe'
    $cli = Join-Path $root 'target\release\linkdrop-cli.exe'
    if (-not (Test-Path $exe)) { throw "找不到构建产物：$exe" }
    if (-not (Test-Path $cli)) { throw "找不到构建产物：$cli" }

    if (-not $SkipPackage) {
        Write-Host '[4/4] 打包 dist…' -ForegroundColor Cyan
        # 先在 .runtime\pkg 组出干净的发布目录再压缩，避免把运行期 data/logs/tmp 打进 zip
        $pkg = Join-Path $runtime 'pkg\LinkDrop'
        if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
        New-Item -ItemType Directory -Force -Path $pkg | Out-Null
        New-Item -ItemType Directory -Force -Path (Join-Path $pkg 'docs') | Out-Null
        Copy-Item $exe (Join-Path $pkg 'linkdrop.exe')
        Copy-Item $cli (Join-Path $pkg 'linkdrop-cli.exe')
        foreach ($f in @('README.md', 'LICENSE')) {
            $src = Join-Path $root $f
            if (Test-Path $src) { Copy-Item $src (Join-Path $pkg $f) }
        }
        Get-ChildItem (Join-Path $root 'docs') -Filter '*.md' -ErrorAction SilentlyContinue | ForEach-Object {
            Copy-Item $_.FullName (Join-Path $pkg "docs\$($_.Name)")
        }
        $zipDir = Join-Path $root 'dist'
        New-Item -ItemType Directory -Force -Path $zipDir | Out-Null
        $zip = Join-Path $zipDir "LinkDrop-$version-win64.zip"
        if (Test-Path $zip) { Remove-Item -Force $zip }
        Compress-Archive -Path (Join-Path $pkg '*') -DestinationPath $zip -CompressionLevel Optimal

        # 覆盖 dist\LinkDrop 时只替换发布文件，保留同级 data/（内容库、日志、状态）
        $dist = Join-Path $root 'dist\LinkDrop'
        New-Item -ItemType Directory -Force -Path $dist | Out-Null
        foreach ($f in @('linkdrop.exe', 'linkdrop-cli.exe', 'README.md', 'LICENSE')) {
            $src = Join-Path $pkg $f
            if (Test-Path $src) { Copy-Item $src (Join-Path $dist $f) -Force }
        }
        $distDocs = Join-Path $dist 'docs'
        New-Item -ItemType Directory -Force -Path $distDocs | Out-Null
        Get-ChildItem (Join-Path $pkg 'docs') -Filter '*.md' | ForEach-Object {
            Copy-Item $_.FullName (Join-Path $distDocs $_.Name) -Force
        }
        Write-Host '构建完成：' -ForegroundColor Green
        Write-Host "  exe : $exe ($([math]::Round((Get-Item $exe).Length / 1MB, 2)) MB)" -ForegroundColor Green
        Write-Host "  cli : $cli ($([math]::Round((Get-Item $cli).Length / 1MB, 2)) MB)" -ForegroundColor Green
        Write-Host "  dir : $dist" -ForegroundColor Green
        Write-Host "  zip : $zip ($([math]::Round((Get-Item $zip).Length / 1MB, 2)) MB)" -ForegroundColor Green
    } else {
        Write-Host "构建完成：$exe" -ForegroundColor Green
    }
} finally {
    Pop-Location
}