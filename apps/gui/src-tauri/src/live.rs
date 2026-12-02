//! Contador de FPS en vivo del encabezado (evento `fps`, M3). La UI dice qué juego seguir
//! (`live_fps`); un hilo lo busca, mantiene abierta una sesión continua de PresentMon
//! (`WindowsPlatform::live_frames`) mientras el juego está en marcha y cada segundo emite los
//! FPS de la última ventana.
//!
//! - Una sola sesión ETW continua, en vez de capturas cortas encadenadas: cada captura abre y
//!   cierra su sesión y pierde los fotogramas de entre medias.
//! - «Medir» la pausa ([`LiveFps::pause`]) mientras captura, para no tener dos sesiones de
//!   PresentMon sobre el mismo juego (los nombres de sesión ya son distintos).
//! - `framerush bench` y `framerush fps` también: mientras su aviso de la carpeta de datos
//!   (`framerush_platform::BenchMark`) exista y su proceso siga vivo, el contador está en pausa
//!   (`measuring-cli`). Si no, la sesión continua cargaría la CPU solo en las capturas de `bench`
//!   que coincidieran con ella y sesgaría el A/B.
//! - Sin admin ni el grupo «Performance Log Users», PresentMon falla con «access denied»: sin
//!   helper abierto el contador se queda en «No disponible» con su motivo y no se reintenta ni
//!   se pide elevar; al abrir el helper (botón de administrador) la sesión sigue en él.
//!
//! En Linux (2026-11-30) se sigue el log de MangoHud (`LinuxPlatform::live_frames`): sin
//! permisos especiales, y si MangoHud no registra el juego el motivo es `no-mangohud-log`. En
//! macOS no se emite nada y la UI muestra «No disponible».

use framerush_platform::{FrameSample, Lang};
use serde::Serialize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Evento `fps`: los FPS de la última ventana o, si no hay, por qué (`reason`). `null` nunca
/// es 0: es «No disponible».
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FpsEvent {
    fps: Option<u32>,
    /// `no-game`, `no-presentmon`, `needs-admin`, `no-mangohud-log`, `measuring` («Medir»),
    /// `measuring-cli` (`bench` o `fps`), `starting`, `no-frames` o `error`; `null` con `fps`.
    reason: Option<&'static str>,
    /// Detalle de `error`, en el idioma de la UI.
    error: Option<String>,
}

// Sin el hilo de Windows, solo los tests usan lo que sigue.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
impl FpsEvent {
    fn reason(reason: &'static str) -> Self {
        Self {
            fps: None,
            reason: Some(reason),
            error: None,
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn error(error: String) -> Self {
        Self {
            fps: None,
            reason: Some("error"),
            error: Some(error),
        }
    }

    /// Los FPS de una ventana de fotogramas; `no-frames` si el juego no presentó ninguno.
    fn window(frames: &[FrameSample]) -> Self {
        match window_fps(frames) {
            Some(fps) => Self {
                fps: Some(fps),
                reason: None,
                error: None,
            },
            None => Self::reason("no-frames"),
        }
    }
}

/// FPS medios de una ventana (`core::sample_stats`, como «Medir»), redondeados; `None` sin
/// fotogramas válidos.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn window_fps(frames: &[FrameSample]) -> Option<u32> {
    framerush_core::sample_stats(frames).map(|s| s.avg_fps.round() as u32)
}

/// Estado compartido entre los comandos y el hilo del contador.
#[derive(Clone, Default)]
pub struct LiveFps(Arc<Shared>);

#[derive(Default)]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
struct Shared {
    /// Juego que se sigue y el idioma de la UI; `None` = ninguno.
    follow: Mutex<Option<(u32, Lang)>>,
    /// Capturas de «Medir» en curso: mientras haya alguna no hay sesión continua.
    paused: AtomicUsize,
    #[cfg(any(windows, target_os = "linux"))]
    session: Mutex<Option<imp::Session>>,
}

impl LiveFps {
    /// Sigue el juego `appid` (`None` deja de seguir y cierra la sesión).
    pub fn follow(&self, appid: Option<u32>, lang: Lang) {
        if let Ok(mut f) = self.0.follow.lock() {
            *f = appid.map(|a| (a, lang));
        }
        if appid.is_none() {
            self.stop();
        }
    }

    /// Pausa el contador hasta soltar el valor devuelto; la sesión se cierra ya (puede tardar
    /// unos segundos en cerrar la sesión ETW: llamar fuera del hilo de la UI).
    pub fn pause(&self) -> Pause {
        self.0.paused.fetch_add(1, Ordering::SeqCst);
        self.stop();
        Pause(Arc::clone(&self.0))
    }

    /// Cierra la sesión continua, si la hay (al pausar, al dejar de seguir y al salir).
    pub fn stop(&self) {
        #[cfg(any(windows, target_os = "linux"))]
        if let Ok(mut s) = self.0.session.lock() {
            s.take();
        }
    }
}

/// Mientras vive, el contador está en pausa.
pub struct Pause(Arc<Shared>);

impl Drop for Pause {
    fn drop(&mut self) {
        self.0.paused.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Arranca el hilo del contador, que dura lo que la app.
#[cfg(any(windows, target_os = "linux"))]
pub fn spawn(app: tauri::AppHandle, live: LiveFps) {
    use tauri::Emitter;
    std::thread::spawn(move || {
        let mut idle = imp::Idle::default();
        let mut last: Option<FpsEvent> = None;
        loop {
            std::thread::sleep(imp::TICK);
            let event = imp::tick(&app, &live.0, &mut idle);
            // Al log, solo los cambios de motivo: sin ellos no se sabe por qué no hubo FPS.
            if last.as_ref().map(|l| l.reason) != Some(event.reason) {
                tracing::info!(
                    reason = event.reason.unwrap_or("fps"),
                    "FPS en vivo: estado"
                );
            }
            // Los motivos solo se emiten al cambiar; los FPS, siempre.
            if event.fps.is_some() || last.as_ref() != Some(&event) {
                let _ = app.emit("fps", &event);
            }
            last = Some(event);
        }
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn spawn(_app: tauri::AppHandle, _live: LiveFps) {}

/// El proceso del juego `appid` que se mide: como en «Medir», el que más memoria usa de los de
/// su carpeta.
#[cfg(any(windows, target_os = "linux"))]
fn game_process(appid: u32, lang: Lang) -> Option<framerush_platform::Target> {
    let processes = framerush_platform::scan_processes().ok()?;
    let targets = crate::snapshot::game_targets(appid, &processes, lang).ok()?;
    processes
        .iter()
        .filter(|p| targets.contains(&p.target))
        .max_by_key(|p| p.memory_bytes)
        .map(|p| p.target.clone())
}

#[cfg(windows)]
mod imp {
    use super::{FpsEvent, Shared, game_process};
    use framerush_platform::{LiveFrames, PlatformError, ProcessControl, Target, WindowsPlatform};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use tauri::{AppHandle, Manager};

    /// Cada cuánto se emiten los FPS: la ventana es lo que pasó entre dos ticks.
    pub(super) const TICK: Duration = Duration::from_secs(1);
    /// Cada cuánto se busca el juego sin sesión y se comprueba con sesión que sigue vivo.
    const CHECK_EVERY: Duration = Duration::from_secs(3);
    /// Espera tras un fallo que no es de permisos antes de volver a abrir una sesión.
    const RETRY_AFTER: Duration = Duration::from_secs(15);

    pub(super) struct Session {
        appid: u32,
        target: Target,
        frames: LiveFrames,
        /// Ya llegó algún fotograma: una ventana vacía es `no-frames` y no `starting`.
        got_frames: bool,
        checked: Instant,
    }

    /// Lo que recuerda el hilo sin sesión.
    #[derive(Default)]
    pub(super) struct Idle {
        /// Próxima búsqueda del juego; `None` = ya.
        next: Option<Instant>,
        last: Option<FpsEvent>,
        /// El proceso del juego en el que PresentMon no tuvo permiso: no se reintenta en este
        /// proceso hasta que haya helper.
        denied: Option<Target>,
    }

    pub(super) fn tick(app: &AppHandle, shared: &Shared, idle: &mut Idle) -> FpsEvent {
        let follow = shared.follow.lock().ok().and_then(|f| *f);
        let Ok(mut session) = shared.session.lock() else {
            return FpsEvent::reason("no-game");
        };
        if shared.paused.load(Ordering::SeqCst) > 0 {
            session.take();
            return FpsEvent::reason("measuring");
        }
        if cli_measuring() {
            session.take();
            return FpsEvent::reason("measuring-cli");
        }
        let Some((appid, lang)) = follow else {
            session.take();
            return FpsEvent::reason("no-game");
        };
        if !WindowsPlatform::new().frame_capture_available() {
            session.take();
            return FpsEvent::reason("no-presentmon");
        }
        if session.as_ref().is_some_and(|s| s.appid != appid) {
            session.take();
            idle.next = None;
        }
        let helper = crate::helper(&app.state::<crate::Sensors>(), lang)
            .ok()
            .flatten();
        if let Some(s) = session.as_mut() {
            let (event, keep) = read(s, idle, lang);
            if !keep {
                session.take();
                idle.last = Some(event.clone());
            }
            return event;
        }
        if idle.next.is_some_and(|n| Instant::now() < n) {
            return idle.last.clone().unwrap_or(FpsEvent::reason("no-game"));
        }
        idle.next = Some(Instant::now() + CHECK_EVERY);
        let event = match game_process(appid, lang) {
            None => FpsEvent::reason("no-game"),
            Some(target) if helper.is_none() && idle.denied.as_ref() == Some(&target) => {
                FpsEvent::reason("needs-admin")
            }
            Some(target) => {
                let platform = match helper {
                    Some(h) => WindowsPlatform::with_helper(h),
                    None => WindowsPlatform::new(),
                };
                match platform.live_frames(&target) {
                    Ok(frames) => {
                        tracing::info!(pid = target.pid, "FPS en vivo: sesión abierta");
                        *session = Some(Session {
                            appid,
                            target,
                            frames,
                            got_frames: false,
                            checked: Instant::now(),
                        });
                        FpsEvent::reason("starting")
                    }
                    Err(e) => failed(e, target, idle, lang),
                }
            }
        };
        idle.last = Some(event.clone());
        event
    }

    /// `framerush bench` o `framerush fps` están midiendo: su aviso existe y su proceso sigue vivo.
    /// Si murió sin borrarlo, o no se puede comprobar, no cuenta (la GUI no se queda en pausa).
    fn cli_measuring() -> bool {
        framerush_platform::data_dir()
            .and_then(|dir| framerush_platform::bench_owner(&dir))
            .is_some_and(|bench| matches!(WindowsPlatform::new().is_same_process(&bench), Ok(true)))
    }

    /// Los FPS de la última ventana de la sesión y si sigue abierta.
    fn read(s: &mut Session, idle: &mut Idle, lang: framerush_platform::Lang) -> (FpsEvent, bool) {
        if s.checked.elapsed() >= CHECK_EVERY {
            s.checked = Instant::now();
            // Sin admin, `--terminate_on_proc_exit` puede no ver salir al proceso (aviso de
            // PresentMon 2.6.0): se comprueba aquí también. Si la comprobación falla, sigue.
            if matches!(WindowsPlatform::new().is_same_process(&s.target), Ok(false)) {
                idle.next = None;
                return (FpsEvent::reason("no-game"), false);
            }
        }
        match s.frames.take() {
            Ok(Some(frames)) if frames.is_empty() && !s.got_frames => {
                (FpsEvent::reason("starting"), true)
            }
            Ok(Some(frames)) => {
                s.got_frames |= !frames.is_empty();
                (FpsEvent::window(&frames), true)
            }
            // PresentMon terminó: el juego se cerró.
            Ok(None) => {
                tracing::info!(pid = s.target.pid, "FPS en vivo: el juego se cerró");
                idle.next = None;
                (FpsEvent::reason("no-game"), false)
            }
            Err(e) => (failed(e, s.target.clone(), idle, lang), false),
        }
    }

    /// Un fallo al abrir o leer la sesión. Sin permiso se recuerda el proceso; lo demás se
    /// reintenta pasado un rato.
    fn failed(
        e: PlatformError,
        target: Target,
        idle: &mut Idle,
        lang: framerush_platform::Lang,
    ) -> FpsEvent {
        if let PlatformError::AccessDenied(_) = e {
            tracing::info!(pid = target.pid, "FPS en vivo: sin permiso para PresentMon");
            idle.denied = Some(target);
            return FpsEvent::reason("needs-admin");
        }
        tracing::warn!(error = %e, "FPS en vivo: falló PresentMon");
        idle.next = Some(Instant::now() + RETRY_AFTER);
        FpsEvent::error(e.message(lang))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{FpsEvent, Shared, game_process};
    use framerush_platform::{LinuxPlatform, LiveLog, PlatformError, Target};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use tauri::AppHandle;

    /// Cada cuánto se emiten los FPS: la ventana es lo que pasó entre dos ticks.
    pub(super) const TICK: Duration = Duration::from_secs(1);
    /// Cada cuánto se busca el juego (o un log nuevo de MangoHud) sin sesión.
    const CHECK_EVERY: Duration = Duration::from_secs(3);
    /// Ticks seguidos sin filas nuevas, sin haber recibido nunca ninguna, para dar por hecho
    /// que MangoHud no registra este juego (puede ser un log viejo).
    const NOT_LOGGING_TICKS: u32 = 5;
    /// Espera tras un fallo antes de volver a abrir el log.
    const RETRY_AFTER: Duration = Duration::from_secs(15);

    pub(super) struct Session {
        appid: u32,
        log: LiveLog,
        got_frames: bool,
        empty_ticks: u32,
    }

    /// Lo que recuerda el hilo sin sesión.
    #[derive(Default)]
    pub(super) struct Idle {
        next: Option<Instant>,
        last: Option<FpsEvent>,
    }

    pub(super) fn tick(_app: &AppHandle, shared: &Shared, idle: &mut Idle) -> FpsEvent {
        let follow = shared.follow.lock().ok().and_then(|f| *f);
        let Ok(mut session) = shared.session.lock() else {
            return FpsEvent::reason("no-game");
        };
        if shared.paused.load(Ordering::SeqCst) > 0 {
            session.take();
            return FpsEvent::reason("measuring");
        }
        let Some((appid, lang)) = follow else {
            session.take();
            return FpsEvent::reason("no-game");
        };
        if session.as_ref().is_some_and(|s| s.appid != appid) {
            session.take();
            idle.next = None;
        }
        if let Some(s) = session.as_mut() {
            let (event, keep) = read(s, idle, lang);
            if !keep {
                session.take();
                idle.last = Some(event.clone());
            }
            return event;
        }
        if idle.next.is_some_and(|n| Instant::now() < n) {
            return idle.last.clone().unwrap_or(FpsEvent::reason("no-game"));
        }
        idle.next = Some(Instant::now() + CHECK_EVERY);
        let event = match game_process(appid, lang) {
            None => FpsEvent::reason("no-game"),
            Some(target) => open(appid, &target, &mut session, idle, lang),
        };
        idle.last = Some(event.clone());
        event
    }

    fn open(
        appid: u32,
        target: &Target,
        session: &mut Option<Session>,
        idle: &mut Idle,
        lang: framerush_platform::Lang,
    ) -> FpsEvent {
        match LinuxPlatform::new().live_frames(target) {
            Ok(log) => {
                tracing::info!(
                    pid = target.pid,
                    "FPS en vivo: siguiendo el log de MangoHud"
                );
                *session = Some(Session {
                    appid,
                    log,
                    got_frames: false,
                    empty_ticks: 0,
                });
                FpsEvent::reason("starting")
            }
            // Sin ningún log: MangoHud no registra; se vuelve a buscar en `CHECK_EVERY`.
            Err(PlatformError::NotFound(_)) => FpsEvent::reason("no-mangohud-log"),
            Err(e) => failed(e, idle, lang),
        }
    }

    /// Los FPS de la última ventana del log y si se sigue leyendo.
    fn read(s: &mut Session, idle: &mut Idle, lang: framerush_platform::Lang) -> (FpsEvent, bool) {
        match s.log.take() {
            Ok(Some(frames)) if frames.is_empty() && !s.got_frames => {
                s.empty_ticks += 1;
                if s.empty_ticks >= NOT_LOGGING_TICKS {
                    // Quizá un log viejo: se vuelve a buscar el más reciente.
                    tracing::info!(error = %s.log.not_logging(), "FPS en vivo: el log no crece");
                    idle.next = Some(Instant::now() + CHECK_EVERY);
                    return (FpsEvent::reason("no-mangohud-log"), false);
                }
                (FpsEvent::reason("starting"), true)
            }
            Ok(Some(frames)) => {
                s.got_frames |= !frames.is_empty();
                (FpsEvent::window(&frames), true)
            }
            Ok(None) => {
                tracing::info!("FPS en vivo: el juego se cerró");
                idle.next = None;
                (FpsEvent::reason("no-game"), false)
            }
            Err(e) => (failed(e, idle, lang), false),
        }
    }

    fn failed(e: PlatformError, idle: &mut Idle, lang: framerush_platform::Lang) -> FpsEvent {
        tracing::warn!(error = %e, "FPS en vivo: no se pudo leer el log de MangoHud");
        idle.next = Some(Instant::now() + RETRY_AFTER);
        FpsEvent::error(e.message(lang))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_gives_its_mean_fps_rounded() {
        let frames = [10.0, 10.0, 10.0, 11.0].map(FrameSample::frametime);
        // 4 fotogramas en 41 ms: 97,56 FPS.
        assert_eq!(window_fps(&frames), Some(98));
        assert_eq!(
            FpsEvent::window(&frames),
            FpsEvent {
                fps: Some(98),
                reason: None,
                error: None
            }
        );
    }

    #[test]
    fn an_empty_window_is_not_zero_fps() {
        assert_eq!(window_fps(&[]), None);
        assert_eq!(window_fps(&[FrameSample::frametime(f64::NAN)]), None);
        assert_eq!(FpsEvent::window(&[]), FpsEvent::reason("no-frames"));
    }

    #[test]
    fn a_pause_lasts_until_it_is_dropped() {
        let live = LiveFps::default();
        let a = live.pause();
        let b = live.pause();
        drop(a);
        assert_eq!(live.0.paused.load(Ordering::SeqCst), 1);
        drop(b);
        assert_eq!(live.0.paused.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_event_uses_camel_case_and_null_for_unavailable() {
        let json = serde_json::to_string(&FpsEvent::reason("needs-admin")).unwrap();
        assert_eq!(json, r#"{"fps":null,"reason":"needs-admin","error":null}"#);
    }
}
