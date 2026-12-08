# Cambios

Los cambios de cada versión de Calmrig. El formato sigue [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/) y las versiones, [SemVer](https://semver.org/lang/es/). Las notas de cada release de GitHub salen de la sección de su versión.

## [Sin publicar]

- Las releases se generan en la CI al subir un tag: instalador NSIS en una release en borrador con las notas de este archivo.
- Tests de las reglas de la interfaz (niveles, candado, alertas térmicas, tope de FPS) en la CI.

## [0.2.0] - 2026-12-02

Pre-release para Windows. FrameRush pasa a llamarse Calmrig. Antes de instalarlo, restaura y desinstala FrameRush; la carpeta de datos se renombra sola.

### Añadido
- Medición de FPS con PresentMon: «Medir» en la interfaz, y `fps` y `bench` (A/B) en la línea de comandos, con veredicto según el ruido.
- FPS en vivo en la cabecera.
- Temperatura de la CPU y ventiladores de placas Nuvoton con el driver opcional PawnIO.
- Diseño Marea, icono nuevo e icono del juego elegido.
- Opción de desactivar el turbo de la CPU y sugerencia de tope de FPS.
- Recomendaciones del software del fabricante del portátil.
- Linux: medición con MangoHud.

### Cambiado
- Ya no se congelan las apps empaquetadas (UWP/MSIX).

### Límites conocidos
- El efecto en los FPS no está demostrado: en la prueba A/B con Counter-Strike 2 quedó dentro del ruido.
- El instalador no está firmado y SmartScreen avisará.
- Linux está probado solo en parte y macOS no se ha probado en un Mac.

## [0.1.0] - 2026-11-26

Primera pre-release, con el nombre FrameRush.

### Añadido
- Windows: niveles Normal, Agresivo y Extremo, journal con revert, helper con UAC, Turbo y watchdog, adaptador de CS2, sensores, GUI e instalador NSIS sin firmar.
- Linux: base completa, probada solo en parte en un equipo real.

[Sin publicar]: https://github.com/brodriro/Calmrig/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/brodriro/Calmrig/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/brodriro/Calmrig/releases/tag/v0.1.0
