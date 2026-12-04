# Сборка AuraDock и AuraGallery на своём ПК — без GitHub CI.
#
#   build-local.cmd              exe в target\release
#   build-local.cmd -Package     + набор в releases\, zip и установщик (если есть Inno Setup)
#   build-local.cmd -Fences      ещё и Fences.exe (отдельный установщик: scripts/package-fences.ps1)
param([switch]$Package, [switch]$Fences)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

if ($Fences) {
    cargo build --locked --release -p aura-fences --bin Fences
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}

if ($Package) {
    # Упаковщик сам соберает всё, что описано в packaging/bundle.json
    # (AuraDock.exe, widgets.exe, AuraGallery.exe), разложит набор и сделает zip.
    $runner = if (Get-Command pwsh -ErrorAction SilentlyContinue) { 'pwsh' } else { 'powershell' }
    & $runner -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'scripts\package.ps1')
    exit $LASTEXITCODE
}

cargo build --locked --release -p aura-dock --bins
if ($LASTEXITCODE) { exit $LASTEXITCODE }
cargo build --locked --release -p aura-gallery --bin AuraGallery
if ($LASTEXITCODE) { exit $LASTEXITCODE }

Write-Host ''
Write-Host 'Готово:' -ForegroundColor Green
Write-Host '  target\release\AuraDock.exe    панель и лаунчпад'
Write-Host '  target\release\widgets.exe     виджеты'
Write-Host '  target\release\AuraGallery.exe галерея обоев (её же открывает меню дока)'
if ($Fences) { Write-Host '  target\release\Fences.exe      ограждения' }
Write-Host ''
Write-Host 'zip и установщик: build-local.cmd -Package'
