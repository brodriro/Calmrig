<div align="center">

<img src="apps/gui/src-tauri/icons/128x128.png" width="96" alt="Icono de Calmrig">

# Calmrig

**Calma los programas de fondo mientras juegas. Mide si te sirve y deshazlo cuando quieras.**

[![CI](https://github.com/brodriro/Calmrig/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/brodriro/Calmrig/actions/workflows/ci.yml)
![Estado: pre-release](https://img.shields.io/badge/estado-pre--release%200.2.0-e0a64b)
![Windows](https://img.shields.io/badge/Windows-disponible-7cc4b8)
![Linux](https://img.shields.io/badge/Linux-parcial-8a8f98)
![Rust](https://img.shields.io/badge/Rust-1.100-b7410e?logo=rust)
![Licencia](https://img.shields.io/badge/licencia-MIT%20o%20Apache--2.0-4b8bbe)

<img src="assets/captura.png" width="860" alt="Ventana de Calmrig: a la izquierda, niveles, temperaturas y procesos; a la derecha, los ajustes de Windows">

[Qué hace](#qué-hace) · [Niveles](#niveles) · [Seguridad](#seguridad) · [Línea de comandos](#línea-de-comandos) · [Compilar](#compilar) · [Viniendo de FrameRush](#viniendo-de-framerush)

</div>

Calmrig prepara el sistema para jugar: limita los procesos de fondo, da prioridad al juego, gestiona el plan de energía y la frecuencia de la pantalla, y muestra temperaturas y ventiladores. Detecta los juegos de Steam y tiene ajustes propios para Counter-Strike 2.

> [!IMPORTANT]
> **No promete más FPS.** Puede ayudar cuando hay programas que de verdad compiten con el juego por la CPU o el disco. No arregla un límite de la GPU ni un procesador que baja de frecuencia por calor. En un portátil con Counter-Strike 2 limitado por la CPU y por el calor, Agresivo y Extremo quedaron dentro de la variación entre partidas iguales. Con **Medir** lo compruebas en tu PC.

> [!NOTE]
> **Pre-release (0.2.0), solo Windows.** El instalador no está firmado, así que SmartScreen mostrará un aviso. Linux y macOS no tienen instalador publicado: en Linux el motor funciona en parte (probado en un Arch real) y en macOS hay detección del equipo y control de procesos sin probar en un Mac.

## Qué hace

| | |
|---|---|
| 🎚️ **Procesos** | Baja la prioridad, congela o (solo en Extremo) cierra procesos de fondo según las reglas de `rules/*.toml`. El nivel propone; decides tú en la lista. |
| 🎮 **Juego** | Prioridad, afinidad opcional y preferencia de GPU. Perfiles por juego que se pueden aplicar solos al abrirlo desde Steam. |
| ⚡ **Sistema** | Plan de energía propio («Calmrig Max»), frecuencia máxima de la pantalla y ajustes del registro con fuente documentada. |
| ▶️ **Turbo** | «Jugar ahora» lanza el juego desde Steam, congela lo marcado y vuelve a escanear mientras juegas. |
| ↺ **Watchdog** | Al cerrar el juego deshace los cambios de la sesión, también con la ventana de Calmrig cerrada. |
| 🌡️ **Sensores** | GPU NVIDIA y ventiladores. Con el driver opcional [PawnIO](https://pawnio.eu/), también la CPU (Intel y AMD) y los ventiladores de placas con chip Nuvoton NCT6779D–NCT6799D. Lo que no se puede leer sale como «No disponible», nunca como 0. |
| 📊 **Medir** | Alterna rondas sin cambios (A) y con lo marcado (B) en la misma partida, y dice si cada métrica mejora, empeora o queda dentro del ruido. Al terminar restaura el equipo. |

La medición usa [PresentMon](https://github.com/GameTechDev/PresentMon) de Intel en Windows (va en el instalador) y el registro de [MangoHud](https://github.com/flightlessmango/MangoHud) en Linux (`mangohud %command%` con `output_folder` y `autostart_log=1`). La interfaz está en español e inglés.

## Niveles

Son acumulativos: Extremo incluye Agresivo, y Agresivo incluye Normal. En Windows:

| Nivel | Necesita | Qué añade |
|---|---|---|
| **Normal** | Nada | Baja la prioridad de lo que no hace falta, pausa actualizadores y telemetría, y aplica ajustes de tu usuario (Game DVR, notificaciones, efectos visuales). |
| **Agresivo** | Administrador | Pausa sincronización, lanzadores y periféricos; detiene servicios del grupo A; prioridad Alta, plan «Calmrig Max» y pantalla a su frecuencia máxima. |
| **Extremo** | Administrador y reiniciar | Cierra procesos de riesgo bajo, detiene servicios del grupo B y desactiva VBS/HVCI y C-states. |

## Seguridad

- **Todo se puede restaurar.** Antes de cada cambio se guarda el estado anterior en un journal. **Restaurar** lo devuelve, también después de un fallo o un reinicio. Cerrar procesos (solo en Extremo) es lo único que no se deshace.
- **Nunca toca** los procesos críticos del sistema, el audio, el compositor ni los anticheats. Esa lista no se puede cambiar desde las reglas ni desde la interfaz.
- **No desactiva Microsoft Defender.** Solo ofrece, si tú lo marcas, exclusiones para la carpeta y el ejecutable del juego.
- **La interfaz corre sin privilegios.** Lo que necesita administrador pasa por `calmrig-helper`, que solo acepta una lista cerrada de órdenes y se eleva con UAC cuando hace falta.
- **Al desinstalar** se ejecuta Restaurar.

## Línea de comandos

```powershell
calmrig plan --level agresivo     # muestra el plan, sin tocar el sistema
calmrig apply --level agresivo    # solo lo muestra; con --yes lo aplica
calmrig status                    # qué está aplicado y cómo está el equipo
calmrig revert                    # deshace toda la sesión
calmrig fps --game cs2.exe        # mide los FPS del juego abierto
calmrig bench --game cs2.exe      # prueba A/B; con --yes la ejecuta
```

En `bench`, `--only <ajuste>` mide un solo ajuste y `--hotkey F9` sincroniza cada captura con un recorrido. Mientras se mide, el contador de FPS en vivo de la interfaz se pausa.

## Compilar

Necesita la toolchain de Rust fijada en `rust-toolchain.toml` y las [dependencias de Tauri 2](https://v2.tauri.app/start/prerequisites/).

```powershell
cargo build --workspace
cargo test --workspace --all-features
cargo run -p calmrig-gui
```

Las reglas de la interfaz (`apps/gui/ui/logic.js`) se prueban con Node, sin dependencias:

```powershell
node --test apps/gui/tests/logic.test.js
```

Instalador de Windows (NSIS, sin firmar; necesita `tauri-cli`):

```powershell
pwsh -NoProfile -File scripts\package-windows.ps1
```

<details>
<summary><b>Estructura del repositorio</b></summary>

| Carpeta | Contenido |
|---|---|
| `crates/core` | Plan por niveles, journal, aplicar y restaurar. No llama al sistema operativo |
| `crates/platform` | Implementaciones de Windows, Linux y macOS, y `MockPlatform` para los tests |
| `crates/device`, `crates/sensors` | Detección del equipo, temperaturas y ventiladores |
| `crates/steam`, `crates/games` | Juegos de Steam y adaptadores por juego |
| `crates/rules`, `rules/` | Reglas de procesos y servicios en TOML |
| `apps/gui`, `apps/cli`, `apps/helper` | Interfaz (Tauri 2), línea de comandos y proceso elevado |

Ramas: `main` es solo para releases, cada una con su tag `vX.Y.Z`; el día a día va en `develop`.

</details>

## Viniendo de FrameRush

Calmrig se llamaba FrameRush. Si lo tenías instalado:

1. Pulsa **Restaurar** en FrameRush y desinstálalo.
2. Instala Calmrig. La carpeta de datos (journal y perfiles) se renombra sola.
3. En Steam, cambia `+exec framerush` por `+exec calmrig` en las opciones de lanzamiento de CS2.

## Cambios

Lo que cambia en cada versión está en [CHANGELOG.md](CHANGELOG.md).

## Licencia

Doble licencia, a tu elección: [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE).

El instalador incluye PresentMon 2.6.0 de Intel, con licencia MIT ([texto](apps/gui/src-tauri/licenses/PresentMon-LICENSE.txt)), y PawnIO con sus módulos, con licencia propia ([aviso](apps/gui/src-tauri/licenses/PawnIO-NOTICE.txt)). `scripts\package-windows.ps1` los descarga de sus releases oficiales y comprueba su SHA-256.
