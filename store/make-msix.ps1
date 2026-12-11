# Сборка пакета MSIX для Microsoft Store из готовой программы (после `npx tauri build --no-bundle` и `npm run icon`).
# Удостоверение — переменные репозитория GitHub (Settings → Secrets and variables → Actions → Variables):
#   MSIX_NAME            — «Package/Identity/Name» из Partner Center
#   MSIX_PUBLISHER       — «Package/Identity/Publisher» (начинается с CN=)
#   MSIX_PUBLISHER_NAME  — «Package/Properties/PublisherDisplayName»
# Без них берутся данные программы «3D SCAN · Окно врача» (Store ID 9NCRR0KJWS8V, 25.11) — это не секрет.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$conf = Get-Content "$root/src-tauri/tauri.conf.json" -Raw | ConvertFrom-Json
$version = "$($conf.version).0"   # Store: четыре числа, последнее 0

$name = if ($env:MSIX_NAME) { $env:MSIX_NAME } else { '3DSCAN.3DSCAN' }
$publisher = if ($env:MSIX_PUBLISHER) { $env:MSIX_PUBLISHER } else { 'CN=2FBA5A3C-DE11-4799-9436-530BC534BB10' }
$publisherName = if ($env:MSIX_PUBLISHER_NAME) { $env:MSIX_PUBLISHER_NAME } else { '3D SCAN' }

$exe = Join-Path $root 'src-tauri/target/release/okno-3dscan.exe'
if (-not (Test-Path $exe)) {
    Get-ChildItem (Join-Path $root 'src-tauri/target/release') -File | Format-Table Name
    throw "Нет $exe"
}

$layout = Join-Path $PSScriptRoot 'layout'
$out = Join-Path $PSScriptRoot 'out'
Remove-Item $layout, $out -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$layout/Assets", $out | Out-Null

Copy-Item $exe $layout
foreach ($f in 'StoreLogo.png', 'Square44x44Logo.png', 'Square71x71Logo.png', 'Square150x150Logo.png', 'Square310x310Logo.png') {
    Copy-Item (Join-Path $root "src-tauri/icons/$f") "$layout/Assets/$f"
}

function XmlText([string]$s) { [System.Security.SecurityElement]::Escape($s) }
$manifest = Get-Content "$PSScriptRoot/AppxManifest.xml" -Raw -Encoding UTF8
$manifest = $manifest.Replace('__NAME__', (XmlText $name)).Replace('__PUBLISHER__', (XmlText $publisher)).Replace('__PUBLISHER_NAME__', (XmlText $publisherName)).Replace('__VERSION__', $version)
[System.IO.File]::WriteAllText("$layout/AppxManifest.xml", $manifest, (New-Object System.Text.UTF8Encoding $false))

$makeappx = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\makeappx.exe' | Sort-Object FullName -Descending | Select-Object -First 1
if (-not $makeappx) { throw 'Не найден makeappx.exe (Windows SDK)' }
$msix = Join-Path $out "3DSCAN-Okno_$($conf.version)_x64.msix"
& $makeappx.FullName pack /d $layout /p $msix /o
if ($LASTEXITCODE -ne 0) { throw "makeappx: код $LASTEXITCODE" }
Write-Host "Готово: $msix ($name, $version)"
