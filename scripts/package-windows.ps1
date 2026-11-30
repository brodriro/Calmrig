# Genera el instalador NSIS de FrameRush (GUI, CLI, helper y PresentMon), sin firmar.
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

function Invoke-Checked {
    & $args[0] $args[1..($args.Length - 1)]
    if ($LASTEXITCODE -ne 0) { throw "falló: $($args -join ' ')" }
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
    if (-not (Test-Path $presentMon) -or (Get-FileHash $presentMon -Algorithm SHA256).Hash -ne $presentMonSha256) {
        Invoke-WebRequest -Uri $presentMonUrl -OutFile $presentMon
    }
    $hash = (Get-FileHash $presentMon -Algorithm SHA256).Hash
    if ($hash -ne $presentMonSha256) {
        Remove-Item $presentMon -Force
        throw "PresentMon $presentMonVersion no tiene el SHA-256 esperado ($hash)"
    }
    Copy-Item $presentMon (Join-Path $bins "PresentMon-$triple.exe") -Force

    Set-Location $tauri
    Invoke-Checked cargo tauri build --config (Join-Path $tauri 'tauri.bundle.json')

    Get-ChildItem (Join-Path $target 'release\bundle\nsis\*-setup.exe') |
        ForEach-Object { "Instalador: $($_.FullName)" }
}
finally {
    Pop-Location
}
