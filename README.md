# FrameRush

Herramienta en Rust que prepara el sistema para jugar. Limita los procesos de fondo por niveles (**Normal**, **Agresivo** y **Extremo**), da prioridad al proceso del juego, gestiona el plan de energía y la frecuencia de la pantalla, y muestra la temperatura de la GPU y las RPM de los ventiladores. Detecta los juegos de Steam y tiene ajustes propios para Counter-Strike 2.

**No promete más FPS.** El efecto depende de cada equipo: puede ayudar cuando hay programas de fondo que de verdad compiten con el juego por la CPU o el disco, y no puede arreglar un límite de la GPU ni un procesador que baja de frecuencia por calor. En las pruebas hechas en un portátil con Counter-Strike 2 limitado por la CPU y la CPU limitada por el calor, Agresivo y Extremo quedaron dentro de la variación entre partidas iguales. Con **Medir** puedes comprobar en tu propio PC si te sirve.

> **Estado: pre-release (0.1.0), solo Windows.** El instalador no está firmado, así que Windows SmartScreen mostrará un aviso. Linux y macOS no tienen instalador: en Linux el motor funciona en parte (probado en un Arch real) y en macOS hay detección del equipo y control de procesos sin probar en un Mac.

## Qué hace

- **Niveles acumulativos**: Extremo incluye Agresivo, y Agresivo incluye Normal. El nivel solo propone qué marcar; lo que se aplica lo decides tú en la lista.
- **Procesos**: baja la prioridad, congela o (solo en Extremo) cierra procesos de fondo según reglas en `rules/*.toml`.
- **Juego**: prioridad del proceso, afinidad opcional y preferencia de GPU.
- **Sistema**: plan de energía propio («FrameRush Max»), frecuencia máxima de la pantalla y ajustes del registro con fuente documentada.
- **Turbo** («Jugar ahora»): lanza el juego desde Steam, congela lo marcado y vuelve a escanear mientras juegas.
- **Watchdog**: al cerrar el juego deshace los cambios de la sesión, también con la ventana de FrameRush cerrada.
- **Perfiles por juego**: guarda lo elegido para cada juego y puede aplicarlo solo al abrirlo desde Steam.
- **Sensores**: temperatura de la GPU (NVIDIA) y ventiladores. En Windows, con el driver [PawnIO](https://pawnio.eu/) (el instalador ofrece instalarlo), también la temperatura de la CPU (Intel y AMD) y los ventiladores de placas con chip Nuvoton NCT6779D–NCT6799D. Lo que no se puede leer aparece como «No disponible», nunca como 0.
- **Tarjeta del equipo**: CPU y núcleos, GPU y VRAM, y qué limitó al juego (CPU o GPU) en su último «Medir»; sin medición dice «desconocido», no lo adivina.
- **Medir FPS**: con el juego abierto, «Medir» alterna varias rondas sin cambios (A) y con lo marcado aplicado (B) en la misma partida y, para cada métrica (FPS medio, 1 % y 0,1 % low, tirones, CPU y GPU ocupadas), dice si mejora, empeora o queda dentro del ruido. Al terminar o cancelar restaura el equipo. En Windows usa [PresentMon](https://github.com/GameTechDev/PresentMon) de Intel, que va en el instalador, y el encabezado muestra los FPS en vivo; en Linux lee el registro de [MangoHud](https://github.com/flightlessmango/MangoHud) (`mangohud %command%` con `output_folder` y `autostart_log=1`), también para los FPS en vivo.
- **CLI de medición**: `framerush fps --game <exe o PID>` para una captura y, en Windows, `framerush bench --game <exe>` para la prueba A/B (`--only <ajuste>` mide un solo ajuste y `--hotkey F9` sincroniza cada captura con un recorrido). Mientras miden, el contador de FPS en vivo de la interfaz se pausa para no medir con dos PresentMon a la vez.
- Interfaz en español e inglés, con línea de comandos (`framerush`) para todo.

## Seguridad

- **Todo se puede restaurar.** Antes de cada cambio se guarda el estado anterior en un journal. **Restaurar** lo devuelve todo a como estaba, también después de un fallo o un reinicio. Cerrar procesos (solo en Extremo) es lo único que no se deshace.
- **Nunca toca** los procesos críticos del sistema, el audio, el compositor ni los anticheats. Esa lista no se puede cambiar desde las reglas ni desde la interfaz.
- **No desactiva Microsoft Defender.** Solo ofrece, si tú lo marcas, exclusiones para la carpeta del juego.
- La interfaz corre sin privilegios. Lo que necesita administrador pasa por un proceso auxiliar (`framerush-helper`) que solo acepta una lista cerrada de órdenes y se eleva con UAC cuando hace falta.
- Al desinstalar se ejecuta Restaurar.

## Compilar

Necesita la toolchain de Rust fijada en `rust-toolchain.toml` y las [dependencias de Tauri 2](https://v2.tauri.app/start/prerequisites/).

```powershell
cargo build --workspace
cargo test --workspace --all-features
cargo run -p framerush-gui                              # interfaz
cargo run -p framerush-cli -- plan --level agresivo     # simulación: no toca el sistema
```

Instalador de Windows (NSIS, sin firmar; necesita `tauri-cli`):

```powershell
pwsh -NoProfile -File scripts\package-windows.ps1
```

## Ramas

- `main`: solo releases, cada una con su tag `vX.Y.Z`.
- `develop`: desarrollo del día a día.

## Licencia

Doble licencia, a tu elección: [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE).

El instalador incluye PresentMon 2.6.0 de Intel, con su propia licencia MIT ([PresentMon-LICENSE.txt](apps/gui/src-tauri/licenses/PresentMon-LICENSE.txt)). `scripts\package-windows.ps1` lo descarga de la release oficial y comprueba su SHA-256.
