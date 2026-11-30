# Genera el instalador NSIS de FrameRush (GUI, CLI, helper, PresentMon y PawnIO), sin firmar.
#
# Compila en release la CLI y el helper, los copia como sidecars de Tauri
# (`binaries/<nombre>-<triple>.exe`, que el instalador deja junto a la GUI), descarga
# PresentMon de su release oficial y comprueba su SHA-256 (PLAN.md It3.1, V31), y ejecuta
# `cargo tauri build` con `tauri.bundle.json` encima de la configuración normal. La carpeta
# de compilación sale de `cargo metadata`, así que respeta CARGO_TARGET_DIR.
#
# Uso (PowerShell 7): pwsh -NoProfile -File scripts\package-windows.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$tauri = Join-Path $root 'apps\gui\src-tauri'

# PresentMon (consola, MIT de Intel): versión y hash fijos; su licencia va en
# `licenses/PresentMon-LICENSE.txt`. Para cambiar de versión hay que cambiar los tres.
$presentMonVersion = '2.6.0'
$presentMonUrl = "https://github.com/GameTechDev/PresentMon/releases/download/v$presentMonVersion/PresentMon-$presentMonVersion-x64.exe"
$presentMonSha256 = 'b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af'

# PawnIO (PLAN.md V2): instalador del driver 2.2.0 sin modificar (permiso del autor,
# PawnIO.Setup#13) y módulos firmados 0.2.12 (LGPL-2.1, su COPYING va al lado). Hashes de los
# releases oficiales. Se dejan en `pawnio/`, que el instalador copia a `<instalación>\pawnio`.
$pawnIoSetupUrl = 'https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe'
$pawnIoSetupSha256 = '1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032'
$pawnIoModulesUrl = 'https://github.com/namazso/PawnIO.Modules/releases/download/0.2.12/release_0_2_12.zip'
$pawnIoModulesSha256 = '09698897ce19b92f1043a2e322cfcf0b1fe823e0b576971b178a65244fb0af9d'
$pawnIoCopyingUrl = 'https://raw.githubusercontent.com/namazso/PawnIO.Modules/0.2.12/COPYING'
$pawnIoCopyingSha256 = 'dc626520dcd53a22f727af3ee42c770e56c97a64fe3adb063799d8ab032fe551'
$pawnIoModules = 'IntelMSR.bin', 'AMDFamily17.bin', 'LpcIO.bin'

function Invoke-Checked {
    & $args[0] $args[1..($args.Length - 1)]
    if ($LASTEXITCODE -ne 0) { throw "falló: $($args -join ' ')" }
}

# Descarga `$Url` a `$Path` (si no está ya con ese hash) y falla si el SHA-256 no coincide.
function Get-Verified([string]$Url, [string]$Path, [string]$Sha256) {
    if (-not (Test-Path $Path) -or (Get-FileHash $Path -Algorithm SHA256).Hash -ne $Sha256) {
        Invoke-WebRequest -Uri $Url -OutFile $Path
    }
    $hash = (Get-FileHash $Path -Algorithm SHA256).Hash
    if ($hash -ne $Sha256) {
        Remove-Item $Path -Force
        throw "$Url no tiene el SHA-256 esperado ($hash)"
    }
}

Push-Location $root
try {
    $triple = (rustc --print host-tuple).Trim()
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory

    Invoke-Checked cargo build --release --locked -p framerush-cli -p framerush-helper

    $bins = Join-Path $tauri 'binaries'
    New-Item -ItemType Directory -Force $bins | Out-Null
    foreach ($name in 'framerush', 'framerush-helper') {
        Copy-Item (Join-Path $target "release\$name.exe") (Join-Path $bins "$name-$triple.exe") -Force
    }

    # Se descarga a un archivo aparte y solo se copia como sidecar si el hash coincide.
    $presentMon = Join-Path $target "PresentMon-$presentMonVersion-x64.exe"
    Get-Verified $presentMonUrl $presentMon $presentMonSha256
    Copy-Item $presentMon (Join-Path $bins "PresentMon-$triple.exe") -Force

    $pawnIo = Join-Path $tauri 'pawnio'
    New-Item -ItemType Directory -Force $pawnIo | Out-Null
    $setup = Join-Path $target 'PawnIO_setup-2.2.0.exe'
    Get-Verified $pawnIoSetupUrl $setup $pawnIoSetupSha256
    Copy-Item $setup (Join-Path $pawnIo 'PawnIO_setup.exe') -Force
    $copying = Join-Path $target 'PawnIO.Modules-0.2.12-COPYING'
    Get-Verified $pawnIoCopyingUrl $copying $pawnIoCopyingSha256
    Copy-Item $copying (Join-Path $pawnIo 'COPYING.txt') -Force
    $zip = Join-Path $target 'PawnIO.Modules-0.2.12.zip'
    Get-Verified $pawnIoModulesUrl $zip $pawnIoModulesSha256
    $unzipped = Join-Path $target 'PawnIO.Modules-0.2.12'
    Expand-Archive $zip $unzipped -Force
    foreach ($module in $pawnIoModules) {
        $found = @(Get-ChildItem $unzipped -Recurse -File -Filter $module)
        if ($found.Count -ne 1) { throw "$module aparece $($found.Count) veces en $zip" }
        Copy-Item $found[0].FullName (Join-Path $pawnIo $module) -Force
    }

    Set-Location $tauri
    Invoke-Checked cargo tauri build --config (Join-Path $tauri 'tauri.bundle.json')

    Get-ChildItem (Join-Path $target 'release\bundle\nsis\*-setup.exe') |
        ForEach-Object { "Instalador: $($_.FullName)" }
}
finally {
    Pop-Location
}
