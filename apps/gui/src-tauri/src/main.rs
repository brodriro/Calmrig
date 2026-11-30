//! GUI de FrameRush: una ventana de 420 px sin bordes y transparente con el frontend de
//! `apps/gui/ui` (diseño final v3). Comandos y eventos del contrato de `design/README.md`:
//!
//! - `snapshot`: el equipo, el plan y la sesión pendiente, leídos de este equipo (R8).
//! - evento `sensors` a 1 Hz con las lecturas de los sensores (`null` = "No disponible").
//! - `elevate`: abre el helper elevado (UAC) y vuelve a abrir los sensores a través de él, para
//!   las fuentes que solo se leen con admin (el EC de Acer).
//! - `apply`, `undo` y `revert`: lo marcado en la UI, con `core::Engine` y el journal de la CLI.
//!   Con el helper abierto, lo que pide admin pasa por él.
//! - Watchdog (It1.4, P5): tras `apply`, con `auto-revert-on-exit`, vigila el juego y al cerrarse
//!   revierte lo de sesión y emite `game-exited` con el informe.
//! - `profiles` y `save_profile`: perfiles por juego (It3.2) en `profiles.json`.
//! - evento `game-launched` cuando arranca un juego de Steam: la UI carga y aplica su perfil si
//!   `profile-auto-apply` está activo (P4).
//! - Turbo (It5.2): `launch_game` pide a Steam que lance el juego; al arrancar, la UI aplica con
//!   `turbo` y el watchdog congela cada `turbo-rescan` las instancias nuevas (evento
//!   `turbo-rescan`) y al salir reanuda siempre lo congelado (P5).
//! - Segundo plano: cerrar la ventana con el watchdog en marcha solo la oculta (evento
//!   `background`) y la app termina al cerrarse el juego. Una sola instancia: abrir la app otra
//!   vez muestra la ventana que vigila.
//! - Overlay (It3.5): atajo global (`set_overlay_hotkey`) que muestra u oculta la ventana e
//!   icono en la bandeja con «Mostrar u ocultar» y «Salir» (deshace antes lo que vigila).
//! - evento `device-changed` (It6.1): cambió la pantalla, la alimentación o los dispositivos; la
//!   UI vuelve a leer el equipo.
//! - `export_diagnostics` (It4.5): informe JSON en Descargas con los logs locales de `tracing`.
//! - `measure_fps` (It3.1, `perf-measure`): FPS del juego con PresentMon (Windows) o el log de MangoHud (Linux); la UI alterna capturas A y B como `framerush bench`, `cancel_measure` corta la captura en curso y `bench_summary` compara cada lado.
//! - evento `fps` (M3): FPS en vivo del juego que sigue la UI (`live_fps`), cada segundo, con
//!   una sesión continua de PresentMon que «Medir» pausa mientras captura (módulo `live`).

// Sin consola en las compilaciones de release de Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod bench;
mod diagnostics;
mod error;
mod launch;
mod live;
mod overlay;
mod profiles;
mod snapshot;

use actions::Elevated;
use framerush_core::Lang;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// Fuentes de sensores abiertas y el hilo que las lee.
struct Sensors(Mutex<SensorState>);

struct SensorState {
    info: snapshot::SensorInfo,
    /// Se sustituye al elevar; al soltarlo se para el hilo.
    _poller: framerush_sensors::Poller,
    /// Helper elevado: vive lo que la app aunque ninguna fuente lo use.
    helper: Option<Elevated>,
}

/// Empieza a leer `sources` y a emitir el evento `sensors`.
fn start(
    app: &AppHandle,
    sources: framerush_sensors::Sources,
    helper: Option<Elevated>,
) -> SensorState {
    let handle = app.clone();
    let poller = framerush_sensors::Poller::spawn(
        sources.providers,
        framerush_sensors::POLL_INTERVAL,
        move |sensors| {
            // Sin ventana que escuche (al cerrar) no hay nada que hacer con el error.
            let _ = handle.emit("sensors", snapshot::sensor_views(&sensors));
        },
    );
    SensorState {
        info: snapshot::SensorInfo {
            checked: sources.checked,
            needs_admin: sources.needs_admin,
            elevated: helper.is_some(),
        },
        _poller: poller,
        helper,
    }
}

/// Espera sin avisos nuevos antes de releer el equipo: conectar un dispositivo manda varios.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
const HARDWARE_SETTLE: Duration = Duration::from_millis(1500);

/// Vigila los cambios de hardware y emite `device-changed` con lo que cambió (`display`,
/// `power`, `devices`) cuando paran los avisos. La vigilancia dura lo que el valor devuelto.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn watch_hardware(app: &AppHandle) -> Option<framerush_platform::HardwareWatch> {
    use framerush_platform::HardwareChange;
    let (tx, rx) = mpsc::channel::<HardwareChange>();
    let watch = framerush_platform::watch_hardware(move |change| {
        let _ = tx.send(change);
    })
    .inspect_err(|e| tracing::warn!(error = %e, "sin avisos de cambio de hardware"))
    .ok()?;
    let app = app.clone();
    // Termina cuando se suelta la vigilancia (se cierra el canal).
    std::thread::spawn(move || {
        while let Ok(first) = rx.recv() {
            let mut kinds = vec![first];
            while let Ok(next) = rx.recv_timeout(HARDWARE_SETTLE) {
                if !kinds.contains(&next) {
                    kinds.push(next);
                }
            }
            tracing::info!(?kinds, "cambio de hardware");
            let names: Vec<&str> = kinds
                .iter()
                .map(|k| match k {
                    HardwareChange::Display => "display",
                    HardwareChange::Power => "power",
                    HardwareChange::Devices => "devices",
                })
                .collect();
            let _ = app.emit("device-changed", names);
        }
    });
    Some(watch)
}

/// Mantiene viva la vigilancia de hardware mientras dure la app.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
struct HardwareWatch(#[allow(dead_code)] Option<framerush_platform::HardwareWatch>);

/// Cada cuánto mira el watchdog si el juego sigue en marcha.
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// Watchdog en marcha, si lo hay. Soltarlo lo para.
struct Watchdog(Mutex<Option<GameWatch>>);

struct GameWatch {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
    /// Lo que se hará al cerrarse el juego (`auto-revert-on-exit`), también al salir de la app.
    revert_session: bool,
    /// Idioma del Aplicar que puso la vigilancia.
    lang: Lang,
}

impl GameWatch {
    /// El hilo sigue vigilando (termina solo al cerrarse el juego).
    fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for GameWatch {
    fn drop(&mut self) {
        // Soltar el emisor despierta al hilo (Disconnected).
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Informe del evento `game-exited`.
#[derive(Clone, serde::Serialize)]
struct GameExited {
    outcomes: Option<actions::Outcomes>,
    error: Option<String>,
}

/// Vigila el juego y, cuando ya no queda ningún proceso suyo, revierte lo de sesión (o, en Turbo
/// sin `auto-revert-on-exit`, solo reanuda lo congelado, P5). En Turbo congela además las
/// instancias nuevas cada `turbo-rescan`. El hilo no toca el estado de la app: termina solo y
/// el `GameWatch` se suelta en el siguiente `apply` o `revert`.
fn watch(app: AppHandle, plan: actions::WatchPlan, helper: Option<Elevated>) -> GameWatch {
    let (stop, stopped) = mpsc::channel::<()>();
    let (revert_session, lang) = (plan.revert_session, plan.lang);
    let thread = std::thread::spawn(move || {
        let mut last_rescan = Instant::now();
        loop {
            match stopped.recv_timeout(WATCH_INTERVAL) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            }
            // Un escaneo fallido no es un juego cerrado: se vuelve a mirar.
            let Ok(processes) = framerush_platform::scan_processes() else {
                continue;
            };
            if framerush_core::game_running(&plan.game, &processes) {
                if let Some(turbo) = plan
                    .turbo
                    .as_ref()
                    .filter(|t| last_rescan.elapsed() >= t.every)
                {
                    last_rescan = Instant::now();
                    let payload = match logged(
                        "turbo-rescan",
                        actions::turbo_rescan(turbo, helper.clone())
                            .map_err(|e| error::message(&e, lang)),
                    ) {
                        Ok(outcomes) => GameExited {
                            outcomes: Some(outcomes),
                            error: None,
                        },
                        Err(e) => GameExited {
                            outcomes: None,
                            error: Some(e),
                        },
                    };
                    let _ = app.emit("turbo-rescan", payload);
                }
                continue;
            }
            tracing::info!(revert_session = plan.revert_session, "el juego se cerró");
            let result = if plan.revert_session {
                actions::revert_session(helper, plan.lang)
            } else {
                actions::resume_frozen(helper, plan.lang)
            };
            let payload = match logged("game-exited", result.map_err(|e| error::message(&e, lang)))
            {
                Ok(outcomes) => GameExited {
                    outcomes: Some(outcomes),
                    error: None,
                },
                Err(e) => GameExited {
                    outcomes: None,
                    error: Some(e),
                },
            };
            // Sin ventana que escuche (al cerrar) no hay nada que hacer con el error.
            let _ = app.emit("game-exited", payload);
            // La ventana se cerró mientras vigilaba: ya no queda nada que hacer.
            if app.state::<Closed>().0.load(Ordering::Relaxed) {
                tracing::info!("vigilancia en segundo plano terminada: la app se cierra");
                app.exit(0);
            }
            return;
        }
    });
    GameWatch {
        stop: Some(stop),
        thread: Some(thread),
        revert_session,
        lang,
    }
}

/// El usuario cerró la ventana con el juego vigilado: al cerrarse el juego, la app termina.
/// Ocultarla con el atajo o la bandeja no cuenta (la app sigue en la bandeja).
struct Closed(AtomicBool);

/// «Salir» de la bandeja. Si el watchdog vigila, antes hace lo que haría al cerrarse el juego
/// (deshacer lo de sesión o reanudar lo congelado), para no dejar procesos congelados.
fn quit(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let watch = app
            .state::<Watchdog>()
            .0
            .lock()
            .ok()
            .and_then(|mut w| w.take());
        // Soltar el `GameWatch` para su hilo antes de deshacer.
        let pending = watch
            .filter(GameWatch::running)
            .map(|w| (w.revert_session, w.lang));
        if let Some((revert_session, lang)) = pending {
            let helper = helper(&app.state::<Sensors>(), lang).ok().flatten();
            let result = if revert_session {
                actions::revert_session(helper, lang)
            } else {
                actions::resume_frozen(helper, lang)
            };
            let _ = logged("quit", result.map_err(|e| error::message(&e, lang)));
        }
        tracing::info!("salir desde la bandeja");
        app.exit(0);
    });
}

/// Trae al frente la ventana principal (otra instancia de la app pidió abrirse).
fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    app.state::<Closed>().0.store(false, Ordering::Relaxed);
}

/// Al cerrar la ventana con el watchdog vigilando, se oculta en vez de cerrarse: el juego
/// sigue y lo de sesión se deshace cuando termine.
fn on_close(window: &tauri::Window, api: &tauri::CloseRequestApi) {
    let watching = window
        .state::<Watchdog>()
        .0
        .lock()
        .map(|w| w.as_ref().is_some_and(GameWatch::running))
        .unwrap_or(false);
    if watching {
        api.prevent_close();
        window.state::<Closed>().0.store(true, Ordering::Relaxed);
        let _ = window.hide();
        tracing::info!("ventana cerrada con el juego vigilado: sigue en segundo plano");
        let _ = window.emit("background", ());
    }
}

/// Para el watchdog, si lo hay.
fn stop_watch(watchdog: &Watchdog, lang: Lang) -> Result<(), String> {
    let old = watchdog.0.lock().map_err(|_| watchdog_broken(lang))?.take();
    // Se suelta fuera del cerrojo: esperar al hilo con él tomado no hace falta.
    drop(old);
    Ok(())
}

fn watchdog_broken(lang: Lang) -> String {
    lang.pick("estado del watchdog roto", "watchdog state broken")
        .to_owned()
}

fn sensors_broken(lang: Lang) -> String {
    lang.pick("estado de los sensores roto", "sensor state broken")
        .to_owned()
}

/// Progreso de una espera (evento `progress`): la carga (`op` = `load`, `what` = la fase
/// terminada) o aplicar, deshacer y restaurar (`what` = el paso terminado, del informe).
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    op: &'static str,
    done: usize,
    total: Option<usize>,
    what: String,
}

/// Emite cada paso del motor como `progress` de `op`.
fn progress_to(app: AppHandle, op: &'static str) -> impl Fn(framerush_core::Progress<'_>) {
    move |p| {
        let _ = app.emit(
            "progress",
            ProgressEvent {
                op,
                done: p.done,
                total: p.total,
                what: p.what.to_owned(),
            },
        );
    }
}

/// Lee el equipo fuera del hilo de la UI: WMI, NVML y el escaneo de procesos tardan.
#[tauri::command]
async fn snapshot(
    app: AppHandle,
    lang: Lang,
    sensors: tauri::State<'_, Sensors>,
) -> Result<snapshot::View, String> {
    let info = sensors
        .0
        .lock()
        .map_err(|_| sensors_broken(lang))?
        .info
        .clone();
    tauri::async_runtime::spawn_blocking(move || {
        let done = std::sync::atomic::AtomicUsize::new(0);
        let phase = |phase: &'static str| {
            let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let _ = app.emit(
                "progress",
                ProgressEvent {
                    op: "load",
                    done: n,
                    total: Some(snapshot::LOAD_PHASES),
                    what: phase.to_owned(),
                },
            );
        };
        snapshot::build(info, &phase, lang)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| error::message(&e, lang))
}

/// Vista Estado: journal y equipo ahora, fuera del hilo de la UI (WMI tarda).
#[tauri::command]
async fn status(lang: Lang) -> Result<snapshot::StatusView, String> {
    blocking(lang, move || snapshot::status(lang)).await
}

/// Planes de energía leídos ahora (el plan activo cambia al aplicar o deshacer).
#[tauri::command]
async fn power(lang: Lang) -> Result<Option<snapshot::Power>, String> {
    blocking(lang, move || snapshot::power(lang)).await
}

/// Helper elevado abierto, si lo hay (se comparte: un solo UAC).
fn helper(sensors: &Sensors, lang: Lang) -> Result<Option<Elevated>, String> {
    Ok(sensors
        .0
        .lock()
        .map_err(|_| sensors_broken(lang))?
        .helper
        .clone())
}

/// Deja `result` en el log de diagnóstico y lo devuelve.
fn logged(
    op: &str,
    result: Result<actions::Outcomes, String>,
) -> Result<actions::Outcomes, String> {
    match &result {
        Ok(out) => out.log(op),
        Err(e) => tracing::error!(op, error = %e, "falló"),
    }
    result
}

/// Corre `op` fuera del hilo de la UI (escanea procesos y toca el sistema).
/// Los errores van en `lang`.
async fn blocking<T: Send + 'static>(
    lang: Lang,
    op: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(op)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| error::message(&e, lang))
}

#[tauri::command]
async fn apply(
    app: AppHandle,
    selection: actions::Selection,
    sensors: tauri::State<'_, Sensors>,
    watchdog: tauri::State<'_, Watchdog>,
) -> Result<actions::Outcomes, String> {
    let lang = selection.lang;
    let helper = helper(&sensors, lang)?;
    let for_apply = helper.clone();
    let mut out = logged(
        "apply",
        blocking(lang, {
            let on = progress_to(app.clone(), "apply");
            move || actions::apply(&selection, for_apply, &on)
        })
        .await,
    )?;
    let plan = out.take_watch();
    stop_watch(&watchdog, lang)?;
    if let Some(plan) = plan {
        let w = watch(app, plan, helper);
        *watchdog.0.lock().map_err(|_| watchdog_broken(lang))? = Some(w);
        out.set_watching(true);
        tracing::info!("watchdog vigilando el juego");
    }
    Ok(out)
}

/// Turbo pendiente para el juego que se lanza con «Jugar ahora» (P4, ver `launch`).
#[tauri::command]
fn arm_turbo(appid: Option<u32>, fresh: bool, launch: tauri::State<'_, launch::Launch>) {
    match launch.0.lock() {
        Ok(mut p) => p.arm_turbo(appid, fresh),
        Err(poisoned) => poisoned.into_inner().arm_turbo(appid, fresh),
    }
}

/// `profile-auto-apply` de la UI (P4, ver `launch`).
#[tauri::command]
fn set_auto_apply(on: bool, launch: tauri::State<'_, launch::Launch>) {
    match launch.0.lock() {
        Ok(mut p) => p.set_auto_apply(on),
        Err(poisoned) => poisoned.into_inner().set_auto_apply(on),
    }
}

/// Perfiles guardados por `appid`.
#[tauri::command]
fn profiles(lang: Lang) -> Result<profiles::Profiles, String> {
    profiles::load(lang).map_err(|e| error::message(&e, lang))
}

/// Guarda (o sustituye) el perfil del juego `appid`.
#[tauri::command]
fn save_profile(appid: u32, profile: profiles::Profile, lang: Lang) -> Result<(), String> {
    profiles::save(appid, profile, lang).map_err(|e| error::message(&e, lang))
}

#[tauri::command]
async fn undo(
    app: AppHandle,
    lang: Lang,
    sensors: tauri::State<'_, Sensors>,
) -> Result<actions::Outcomes, String> {
    let helper = helper(&sensors, lang)?;
    let on = progress_to(app, "undo");
    logged(
        "undo",
        blocking(lang, move || actions::undo(helper, &on, lang)).await,
    )
}

/// «Jugar ahora» (Turbo): pide a Steam que lance el juego `appid`, salvo que ya esté en marcha
/// (`true`).
#[tauri::command]
async fn launch_game(appid: u32, lang: Lang) -> Result<bool, String> {
    blocking(lang, move || actions::launch_game(appid, lang)).await
}

/// Filas con algún proceso limitado por la sesión.
#[tauri::command]
async fn limited_rows(lang: Lang) -> Result<Vec<String>, String> {
    blocking(lang, move || actions::limited_rows(lang)).await
}

/// Reanuda una fila sin tocar el resto de la sesión (el watchdog sigue).
#[tauri::command]
async fn release_row(
    id: String,
    lang: Lang,
    sensors: tauri::State<'_, Sensors>,
) -> Result<actions::Outcomes, String> {
    let helper = helper(&sensors, lang)?;
    logged(
        "release_row",
        blocking(lang, move || actions::release_row(&id, helper, lang)).await,
    )
}

/// Vuelve a limitar una fila reanudada con la acción del nivel (sin cerrar procesos).
#[tauri::command]
async fn limit_row(
    id: String,
    level: u8,
    keep_alive: Option<Vec<String>>,
    lang: Lang,
    sensors: tauri::State<'_, Sensors>,
) -> Result<actions::Outcomes, String> {
    let helper = helper(&sensors, lang)?;
    logged(
        "limit_row",
        blocking(lang, move || {
            actions::limit_row(&id, level, keep_alive.as_deref(), helper, lang)
        })
        .await,
    )
}

/// `cancel_measure` marca la captura de «Medir» en curso para que termine sin resultado.
#[derive(Default)]
struct MeasureCancel(Arc<AtomicBool>);

/// «Medir» (`perf-measure`, It3.1): captura los FPS del juego `appid` durante `seconds`.
/// `refresh_hz` (los Hz del monitor del juego, del snapshot) es para la sugerencia de `fps-cap`.
/// `null` si se canceló con `cancel_measure`.
#[tauri::command]
async fn measure_fps(
    appid: u32,
    seconds: u32,
    refresh_hz: Option<u32>,
    lang: Lang,
    sensors: tauri::State<'_, Sensors>,
    cancel: tauri::State<'_, MeasureCancel>,
    live: tauri::State<'_, live::LiveFps>,
) -> Result<Option<actions::Measurement>, String> {
    let helper = helper(&sensors, lang)?;
    let cancel = Arc::clone(&cancel.0);
    cancel.store(false, Ordering::SeqCst);
    let live = live.inner().clone();
    blocking(lang, move || {
        // Una sola sesión de PresentMon sobre el juego: el contador en vivo espera.
        let _pause = live.pause();
        actions::measure_fps(appid, seconds, refresh_hz, &cancel, helper, lang)
    })
    .await
    .inspect_err(|e| tracing::error!(error = %e, "la medición de FPS falló"))
}

/// Contador de FPS en vivo (evento `fps`): sigue el juego `appid` (`null` = ninguno, p. ej.
/// mientras «Medir» alterna capturas). Cerrar la sesión de PresentMon puede tardar: fuera del
/// hilo de la UI.
#[tauri::command]
async fn live_fps(
    appid: Option<u32>,
    lang: Lang,
    live: tauri::State<'_, live::LiveFps>,
) -> Result<(), String> {
    let live = live.inner().clone();
    blocking(lang, move || {
        live.follow(appid, lang);
        Ok(())
    })
    .await
}

/// Corta la captura de «Medir» en curso (la UI restaura el equipo después).
#[tauri::command]
fn cancel_measure(cancel: tauri::State<'_, MeasureCancel>) {
    cancel.0.store(true, Ordering::SeqCst);
}

/// Compara las capturas A (restaurado) y B (aplicado) de «Medir», métrica a métrica.
#[tauri::command]
fn bench_summary(a: Vec<bench::Sample>, b: Vec<bench::Sample>) -> Vec<bench::Row> {
    bench::summary(&a, &b)
}

/// Procesos congelados por otro programa (`foreign-frozen`).
#[tauri::command]
async fn frozen_processes(lang: Lang) -> Result<Vec<actions::Frozen>, String> {
    blocking(lang, move || actions::frozen(lang)).await
}

/// Reanuda los congelados por otro programa de `pids` (todos si está vacío). No pasa por el
/// journal: no es un cambio de FrameRush.
#[tauri::command]
async fn resume_foreign(
    pids: Vec<u32>,
    lang: Lang,
    sensors: tauri::State<'_, Sensors>,
) -> Result<actions::Outcomes, String> {
    let helper = helper(&sensors, lang)?;
    logged(
        "resume_foreign",
        blocking(lang, move || actions::resume_foreign(&pids, helper, lang)).await,
    )
}

/// Restaurar: deshace toda la sesión y para el watchdog (ya no queda nada que revertir).
#[tauri::command]
async fn revert(
    app: AppHandle,
    lang: Lang,
    sensors: tauri::State<'_, Sensors>,
    watchdog: tauri::State<'_, Watchdog>,
) -> Result<actions::Outcomes, String> {
    stop_watch(&watchdog, lang)?;
    let helper = helper(&sensors, lang)?;
    let on = progress_to(app, "revert");
    logged(
        "revert",
        blocking(lang, move || actions::revert(helper, &on, lang)).await,
    )
}

/// Abre el helper elevado (UAC) y vuelve a abrir los sensores a través de él.
#[tauri::command]
async fn elevate(app: AppHandle, lang: Lang) -> Result<(), String> {
    let (sources, helper) = tauri::async_runtime::spawn_blocking(move || elevated_sources(lang))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| error::message(&e, lang))
        .inspect_err(|e| tracing::error!(error = %e, "no se pudo abrir el helper"))?;
    tracing::info!("helper elevado abierto");
    let state = start(&app, sources, Some(helper));
    let sensors = app.state::<Sensors>();
    let mut current = sensors.0.lock().map_err(|_| sensors_broken(lang))?;
    // El hilo anterior se para al soltar su `Poller`.
    *current = state;
    Ok(())
}

/// El helper va junto al ejecutable de la app (`cargo build --workspace` lo compila). En Linux
/// lo abre `pkexec` y los sensores no cambian: hwmon se lee sin privilegios.
#[cfg(any(windows, target_os = "linux"))]
fn elevated_sources(lang: Lang) -> anyhow::Result<(framerush_sensors::Sources, Elevated)> {
    use anyhow::Context;
    let exe = std::env::current_exe()
        .context(lang.pick(
            "no se encontró el ejecutable de la app",
            "the app executable was not found",
        ))?
        .with_file_name(format!("framerush-helper{}", std::env::consts::EXE_SUFFIX));
    anyhow::ensure!(
        exe.is_file(),
        lang.pick(
            format!(
                "falta {} (compílalo con `cargo build --workspace`)",
                exe.display()
            ),
            format!(
                "{} is missing (build it with `cargo build --workspace`)",
                exe.display()
            ),
        )
    );
    let helper = framerush_platform::Helper::launch(&exe)
        .context(lang.pick("no se pudo abrir el helper", "could not open the helper"))?;
    #[cfg(windows)]
    let sources = framerush_sensors::detect_elevated(helper.clone());
    #[cfg(target_os = "linux")]
    let sources = framerush_sensors::detect();
    Ok((sources, helper))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn elevated_sources(lang: Lang) -> anyhow::Result<(framerush_sensors::Sources, Elevated)> {
    anyhow::bail!(lang.pick(
        "en este sistema todavía no hay helper elevado",
        "there is no elevated helper on this system yet",
    ))
}

/// Alerta térmica o de ventilador parado (It3.6): notificación del sistema, que se ve también
/// con el juego a pantalla completa. Se llama desde Rust para no dar permisos del plugin a la UI.
#[tauri::command]
fn notify(app: tauri::AppHandle, title: String, body: String) -> Result<(), String> {
    use tauri_plugin_notification::NotificationExt;
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|e| e.to_string())
}

/// Atajo global del overlay (`overlay-hotkey`); vacío lo quita.
#[tauri::command]
fn set_overlay_hotkey(app: AppHandle, accel: String) -> Result<(), String> {
    overlay::set_hotkey(&app, &accel)
}

/// Textos del menú de la bandeja en el idioma de la UI.
#[tauri::command]
fn tray_labels(app: AppHandle, toggle: String, quit: String) -> Result<(), String> {
    overlay::set_labels(&app, &toggle, &quit)
}

/// Informe de diagnóstico (It4.5): devuelve la ruta del archivo guardado.
#[tauri::command]
async fn export_diagnostics(lang: Lang) -> Result<String, String> {
    blocking(lang, move || {
        diagnostics::export(lang).map(|p| p.display().to_string())
    })
    .await
}

fn main() -> anyhow::Result<()> {
    tauri::Builder::default()
        // Debe ser el primer plugin (documentación de Tauri).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app)
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                on_close(window, api);
            }
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            status,
            power,
            elevate,
            apply,
            undo,
            revert,
            release_row,
            launch_game,
            limited_rows,
            frozen_processes,
            resume_foreign,
            limit_row,
            profiles,
            save_profile,
            notify,
            export_diagnostics,
            set_overlay_hotkey,
            tray_labels,
            arm_turbo,
            set_auto_apply,
            measure_fps,
            cancel_measure,
            bench_summary,
            live_fps
        ])
        .setup(|app| {
            // Aquí y no antes: una segunda instancia ya ha salido (single-instance) y no pisa el
            // log de la que está abierta.
            if let Some(log) = diagnostics::init_logs() {
                tracing::info!(version = env!("CARGO_PKG_VERSION"), log = %log.display(), "FrameRush arranca");
            }
            let state = start(app.handle(), framerush_sensors::detect(), None);
            app.manage(Sensors(Mutex::new(state)));
            app.manage(Watchdog(Mutex::new(None)));
            app.manage(Closed(AtomicBool::new(false)));
            app.manage(MeasureCancel::default());
            let live = live::LiveFps::default();
            live::spawn(app.handle().clone(), live.clone());
            app.manage(live);
            app.manage(launch::Launch::default());
            launch::spawn(app.handle().clone());
            overlay::tray(app)?;
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            app.manage(HardwareWatch(watch_hardware(app.handle())));
            Ok(())
        })
        .build(tauri::generate_context!())?
        .run(|app, event| {
            // Un PresentMon del contador en vivo no termina con la app: se para aquí.
            if let tauri::RunEvent::Exit = event {
                app.state::<live::LiveFps>().stop();
            }
        });
    Ok(())
}
