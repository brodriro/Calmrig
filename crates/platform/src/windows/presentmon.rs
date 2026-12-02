//! Tiempos por fotograma con PresentMon (PLAN.md It3.1, V31): la consola de Intel (MIT) va en
//! el instalador junto a FrameRush. Abre una sesión ETW, así que pide admin o el grupo
//! «Performance Log Users»; si no, falla con acceso denegado y el cliente lo reintenta en el
//! helper.
//!
//! El ejecutable es siempre el que está junto al exe de este proceso: el helper elevado nunca
//! lanza una ruta que mande el cliente.

use crate::{FrameSample, PlatformError, Result};
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessesToUpdate, System};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// Nombre con el que lo instala el instalador.
const EXE: &str = "PresentMon.exe";

/// La captura más larga que se acepta (`perf-capture-window` llega a 120 s).
pub(crate) const MAX_SECONDS: u32 = 300;

/// Margen sobre la duración pedida para arrancar y cerrar la sesión ETW antes de darlo por
/// colgado.
pub(crate) const GRACE: Duration = Duration::from_secs(30);

/// `PresentMon.exe` junto al exe de este proceso, si está.
pub(crate) fn locate() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.parent()?.join(EXE);
    exe.is_file().then_some(exe)
}

/// Comprueba la duración antes de lanzar nada.
pub(crate) fn check_seconds(seconds: u32) -> Result<()> {
    if (1..=MAX_SECONDS).contains(&seconds) {
        Ok(())
    } else {
        Err(PlatformError::Os(format!(
            "duración de la medición fuera de 1..={MAX_SECONDS} s: {seconds}"
        )))
    }
}

/// Mide `pid` durante `seconds` y devuelve los fotogramas de su cadena principal.
pub(crate) fn run(exe: &Path, pid: u32, seconds: u32) -> Result<Vec<FrameSample>> {
    check_seconds(seconds)?;
    stop_orphans(exe);
    let session = format!("{SESSION_PREFIX}{}", std::process::id());
    let mut child = Command::new(exe)
        .args(["--process_id", &pid.to_string()])
        .args(["--timed", &seconds.to_string(), "--terminate_after_timed"])
        // Sin `--v2_metrics`: con ella las columnas pasan a `FrameTime`, `CPUBusy`… y desaparece
        // `MsBetweenPresents` (probado con la 2.6.0 el 2026-11-29). Tampoco `--no_track_gpu`,
        // que quita `MsGPUBusy` (README-ConsoleApplication.md de la v2.6.0).
        .args(["--output_stdout", "--no_console_stats"])
        // Nombre propio por proceso de FrameRush; si quedó una sesión colgada, se reemplaza.
        .args(["--session_name", &session])
        .arg("--stop_existing_session")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| PlatformError::Os(format!("lanzar PresentMon: {e}")))?;
    // Las dos salidas se leen en hilos para que ninguna llene su pipe y bloquee al proceso.
    let stdout = child.stdout.take().map(read_all);
    let stderr = child.stderr.take().map(read_all);
    let deadline = Instant::now() + Duration::from_secs(u64::from(seconds)) + GRACE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                stop_session(exe, &session);
                return Err(PlatformError::Os("PresentMon no terminó a tiempo".into()));
            }
            Err(e) => return Err(PlatformError::Os(format!("esperar a PresentMon: {e}"))),
        }
    };
    let join = |h: Option<JoinHandle<String>>| h.and_then(|h| h.join().ok()).unwrap_or_default();
    let (stdout, stderr) = (join(stdout), join(stderr));
    if status.success() {
        Ok(parse(&stdout, pid))
    } else {
        Err(failure(status, &stderr))
    }
}

/// El error de una sesión de PresentMon que terminó mal, con su línea `error:` de `stderr`.
fn failure(status: ExitStatus, stderr: &str) -> PlatformError {
    // Mensaje de PresentMon 2.6.0 sin privilegios (probado el 2026-11-29): «error: failed to
    // start trace session: access denied.»
    let detail = stderr
        .lines()
        .find(|l| l.trim_start().starts_with("error:"))
        .unwrap_or(stderr.trim())
        .trim()
        .to_owned();
    if stderr.to_ascii_lowercase().contains("access denied") {
        PlatformError::AccessDenied(format!("PresentMon: {detail}"))
    } else {
        PlatformError::Os(format!("PresentMon ({status}): {detail}"))
    }
}

/// Lee `pipe` entero en otro hilo, para que no se llene y bloquee a PresentMon.
fn read_all(mut pipe: impl Read + Send + 'static) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut out = String::new();
        let _ = pipe.read_to_string(&mut out);
        out
    })
}

/// Sesión continua de PresentMon para el contador de FPS en vivo: sin `--timed`, con la salida
/// CSV por stdout leída línea a línea en otro hilo (PresentMon 2.6.0 hace `fflush` de cada fila
/// cuando escribe en stdout, `PresentMon/CsvOutput.cpp`:
/// <https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentMon/CsvOutput.cpp>).
///
/// Termina sola al cerrarse el juego (`--terminate_on_proc_exit`). Soltarla la para: se mata
/// el proceso y se cierra su sesión ETW con `--terminate_existing_session`, que si no quedaría
/// abierta. Opciones de README-ConsoleApplication.md de la v2.6.0:
/// <https://github.com/GameTechDev/PresentMon/blob/v2.6.0/README-ConsoleApplication.md>.
#[derive(Debug)]
pub(crate) struct Live {
    child: Child,
    exe: PathBuf,
    session: String,
    stream: Arc<Mutex<Stream>>,
    reader: Option<JoinHandle<()>>,
    stderr: Option<JoinHandle<String>>,
    /// PresentMon ya terminó: no hay nada que parar.
    ended: bool,
}

impl Live {
    /// Empieza a medir `pid`. Que no haya permiso para la sesión ETW se sabe después, en
    /// [`Live::take`]: PresentMon arranca y termina con «access denied».
    pub(crate) fn start(exe: &Path, pid: u32) -> Result<Self> {
        // Nombre distinto del de `run` («Medir» y `bench`): el `--stop_existing_session` de una
        // no cierra la otra.
        stop_orphans(exe);
        let session = format!("{LIVE_PREFIX}{}", std::process::id());
        let mut child = Command::new(exe)
            .args(["--process_id", &pid.to_string()])
            .arg("--terminate_on_proc_exit")
            // Las mismas columnas que `run` (ver allí por qué sin `--v2_metrics`).
            .args(["--output_stdout", "--no_console_stats"])
            .args(["--session_name", &session])
            .arg("--stop_existing_session")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| PlatformError::Os(format!("lanzar PresentMon: {e}")))?;
        let stream = Arc::new(Mutex::new(Stream::new(pid)));
        let reader = child.stdout.take().map(|out| {
            let stream = Arc::clone(&stream);
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines() {
                    let Ok(line) = line else { return };
                    match stream.lock() {
                        Ok(mut s) => s.push(&line),
                        Err(_) => return,
                    }
                }
            })
        });
        let stderr = child.stderr.take().map(read_all);
        Ok(Self {
            child,
            exe: exe.to_owned(),
            session,
            stream,
            reader,
            stderr,
            ended: false,
        })
    }

    /// Los fotogramas de la cadena principal desde la última llamada. `None` si PresentMon
    /// terminó bien (el juego se cerró); error si terminó mal (`AccessDenied` sin permiso para
    /// la sesión ETW).
    pub(crate) fn take(&mut self) -> Result<Option<Vec<FrameSample>>> {
        if self.ended {
            return Ok(None);
        }
        let status = self
            .child
            .try_wait()
            .map_err(|e| PlatformError::Os(format!("esperar a PresentMon: {e}")))?;
        let Some(status) = status else {
            return self
                .stream
                .lock()
                .map(|mut s| Some(s.take()))
                .map_err(|_| PlatformError::Os("lectura de PresentMon rota".into()));
        };
        self.ended = true;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let stderr = self
            .stderr
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if status.success() {
            Ok(None)
        } else {
            Err(failure(status, &stderr))
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if self.ended || matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        stop_session(&self.exe, &self.session);
    }
}

/// Nombres de las sesiones ETW de FrameRush, seguidos del PID del proceso que las abre.
const SESSION_PREFIX: &str = "FrameRush-";
const LIVE_PREFIX: &str = "FrameRush-live-";

/// El PID que abrió la sesión `name`, si es de FrameRush.
fn session_owner(name: &str) -> Option<u32> {
    name.strip_prefix(LIVE_PREFIX)
        .or_else(|| name.strip_prefix(SESSION_PREFIX))?
        .parse()
        .ok()
}

/// Cierra las sesiones de FrameRush cuyo proceso ya no existe (o su PID es ahora de otro
/// programa): mientras siguen abiertas, PresentMon puede perder eventos y no dar ningún
/// fotograma (visto el 2026-12-02). Sin permiso para cerrarlas no pasa nada: lo hará el helper.
fn stop_orphans(exe: &Path) {
    let sessions: Vec<(String, Pid)> = super::etw::session_names()
        .into_iter()
        .filter_map(|name| session_owner(&name).map(|pid| (name, Pid::from_u32(pid))))
        .collect();
    if sessions.is_empty() {
        return;
    }
    let pids: Vec<Pid> = sessions.iter().map(|(_, pid)| *pid).collect();
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::Some(&pids), true);
    for (name, pid) in sessions {
        let ours = system.process(pid).is_some_and(|p| {
            let exe = p.name().to_string_lossy().to_ascii_lowercase();
            exe.starts_with("framerush")
        });
        if !ours {
            stop_session(exe, &name);
        }
    }
}

/// Cuánto se espera a que `--terminate_existing_session` cierre la sesión.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Cierra la sesión ETW `session` que deja abierta un PresentMon matado.
fn stop_session(exe: &Path, session: &str) {
    let child = Command::new(exe)
        .args(["--session_name", session])
        .arg("--terminate_existing_session")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    let Ok(mut child) = child else {
        return;
    };
    let deadline = Instant::now() + STOP_TIMEOUT;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Columnas del CSV de PresentMon que se leen: `MsBetweenPresents` y, si están, `MsCPUBusy` y
/// `MsGPUBusy` (columnas por defecto de la consola 2.6.0, README-ConsoleApplication.md).
#[derive(Debug, Clone)]
struct Columns {
    len: usize,
    pid: usize,
    chain: usize,
    ms: usize,
    /// Opcionales: sin ellas el fotograma sigue valiendo, sin el dato de CPU o GPU.
    cpu: Option<usize>,
    gpu: Option<usize>,
    app_first: bool,
}

impl Columns {
    /// Las columnas de la cabecera; `None` si falta alguna de las obligatorias.
    fn new(header: &str) -> Option<Self> {
        let cols: Vec<&str> = header.trim().split(',').collect();
        let at = |name: &str| cols.iter().position(|c| *c == name);
        Some(Self {
            len: cols.len(),
            pid: at("ProcessID")?,
            chain: at("SwapChainAddress")?,
            ms: at("MsBetweenPresents")?,
            cpu: at("MsCPUBusy"),
            gpu: at("MsGPUBusy"),
            app_first: cols.first() == Some(&"Application"),
        })
    }

    /// `(PID, cadena de intercambio, fotograma)` de una fila. Las filas sin frametime (`NA`) no
    /// cuentan; un `NA` en CPU o GPU deja solo ese dato en `None`.
    fn row<'a>(&self, line: &'a str) -> Option<(&'a str, &'a str, FrameSample)> {
        let fields: Vec<&str> = line.trim().split(',').collect();
        // PresentMon no entrecomilla: una coma en el nombre del proceso (la primera columna)
        // desplaza el resto.
        let extra = fields.len().checked_sub(self.len)?;
        if extra > 0 && !self.app_first {
            return None;
        }
        let get = |i: usize| fields.get(if i == 0 { 0 } else { i + extra }).copied();
        let number = |col: Option<usize>| {
            col.and_then(get)
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite())
        };
        let ms = number(Some(self.ms)).filter(|v| *v > 0.0)?;
        let frame = FrameSample {
            frametime_ms: ms,
            cpu_busy_ms: number(self.cpu).filter(|v| *v >= 0.0),
            gpu_busy_ms: number(self.gpu).filter(|v| *v >= 0.0),
        };
        Some((get(self.pid)?, get(self.chain).unwrap_or_default(), frame))
    }
}

/// Fotogramas de `pid` en el CSV de PresentMon ([`Columns`]). Si el proceso tiene varias
/// cadenas de intercambio (`SwapChainAddress`), se queda con la que más fotogramas tiene: la
/// del juego.
fn parse(csv: &str, pid: u32) -> Vec<FrameSample> {
    let mut stream = Stream::new(pid);
    for line in csv.lines() {
        stream.push(line);
    }
    stream.take()
}

/// El CSV de PresentMon línea a línea (la primera es la cabecera): guarda los fotogramas de
/// `pid` hasta que se piden con [`Stream::take`].
#[derive(Debug)]
struct Stream {
    pid: String,
    /// `None` hasta leer la cabecera, y si a la cabecera le faltan columnas.
    cols: Option<Columns>,
    header_read: bool,
    /// Fotogramas de cada cadena desde que empezó la sesión, en el orden en que aparecen.
    chains: Vec<(String, usize)>,
    /// Fotogramas sin pedir y el índice de su cadena en `chains`.
    pending: Vec<(usize, FrameSample)>,
}

impl Stream {
    fn new(pid: u32) -> Self {
        Self {
            pid: pid.to_string(),
            cols: None,
            header_read: false,
            chains: Vec::new(),
            pending: Vec::new(),
        }
    }

    fn push(&mut self, line: &str) {
        if !self.header_read {
            self.header_read = true;
            self.cols = Columns::new(line);
            return;
        }
        let Some((pid, chain, frame)) = self.cols.as_ref().and_then(|c| c.row(line)) else {
            return;
        };
        if pid != self.pid {
            return;
        }
        let i = match self.chains.iter().position(|(c, _)| c == chain) {
            Some(i) => i,
            None => {
                self.chains.push((chain.to_owned(), 0));
                self.chains.len() - 1
            }
        };
        self.chains[i].1 += 1;
        self.pending.push((i, frame));
    }

    /// Los fotogramas sin pedir de la cadena principal: la que más fotogramas lleva desde el
    /// principio (en un empate, la primera vista). Los de las otras cadenas se descartan.
    fn take(&mut self) -> Vec<FrameSample> {
        // `max_by_key` se queda con el último empate; `rev` hace que gane la primera cadena vista.
        let main = self
            .chains
            .iter()
            .enumerate()
            .rev()
            .max_by_key(|(_, (_, n))| *n)
            .map(|(i, _)| i);
        std::mem::take(&mut self.pending)
            .into_iter()
            .filter(|(i, _)| Some(*i) == main)
            .map(|(_, f)| f)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cabecera real de PresentMon 2.6.0 sin opciones de métricas (probado el 2026-11-29).
    const HEADER: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,AllowsTearing,PresentMode,TimeInMs,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,CPUStartTimeInMs,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsAllInputToPhotonLatency,MsClickToPhotonLatency";

    /// Fila con `MsBetweenPresents`, `MsCPUBusy` y `MsGPUBusy` dados.
    fn row_with(app: &str, pid: u32, chain: &str, ms: &str, cpu: &str, gpu: &str) -> String {
        format!(
            "{app},{pid},{chain},DXGI,0,0,1,Hardware: Independent Flip,1757.3,NA,{ms},6.9,0.1,0.4,2.0,754.3,6.9,{cpu},0.0,0.3,6.0,{gpu},5.8,NA,754.3,NA,NA,NA"
        )
    }

    fn row(app: &str, pid: u32, chain: &str, ms: &str) -> String {
        row_with(app, pid, chain, ms, "6.9", "1.1")
    }

    fn frametimes(frames: &[FrameSample]) -> Vec<f64> {
        frames.iter().map(|f| f.frametime_ms).collect()
    }

    #[test]
    fn reads_the_frametimes_of_the_main_swap_chain() {
        let csv = [
            HEADER.to_owned(),
            row("cs2.exe", 42, "0x1", "6.9"),
            row("cs2.exe", 42, "0x2", "16.6"),
            row("cs2.exe", 42, "0x1", "7.1"),
            row("other.exe", 7, "0x1", "1.0"),
            row("cs2.exe", 42, "0x1", "NA"),
            row("cs2.exe", 42, "0x1", "7.0"),
        ]
        .join("\r\n");
        assert_eq!(frametimes(&parse(&csv, 42)), vec![6.9, 7.1, 7.0]);
        assert_eq!(frametimes(&parse(&csv, 7)), vec![1.0]);
        assert!(parse(&csv, 99).is_empty());
    }

    #[test]
    fn reads_cpu_and_gpu_busy_and_na_leaves_only_that_value_out() {
        let csv = [
            HEADER.to_owned(),
            row_with("cs2.exe", 42, "0x1", "7.0", "6.5", "3.2"),
            row_with("cs2.exe", 42, "0x1", "7.2", "NA", "3.0"),
            row_with("cs2.exe", 42, "0x1", "7.1", "6.4", "NA"),
        ]
        .join("\n");
        assert_eq!(
            parse(&csv, 42),
            vec![
                FrameSample {
                    frametime_ms: 7.0,
                    cpu_busy_ms: Some(6.5),
                    gpu_busy_ms: Some(3.2),
                },
                FrameSample {
                    frametime_ms: 7.2,
                    cpu_busy_ms: None,
                    gpu_busy_ms: Some(3.0),
                },
                FrameSample {
                    frametime_ms: 7.1,
                    cpu_busy_ms: Some(6.4),
                    gpu_busy_ms: None,
                },
            ]
        );
    }

    #[test]
    fn without_the_busy_columns_the_frametimes_still_count() {
        let csv = "Application,ProcessID,SwapChainAddress,MsBetweenPresents\ncs2.exe,42,0x1,7.0";
        assert_eq!(parse(csv, 42), vec![FrameSample::frametime(7.0)]);
    }

    #[test]
    fn a_comma_in_the_process_name_does_not_shift_the_columns() {
        let csv = [
            HEADER.to_owned(),
            row_with("my,game.exe", 5, "0x1", "8.5", "4.0", "8.0"),
        ]
        .join("\n");
        assert_eq!(
            parse(&csv, 5),
            vec![FrameSample {
                frametime_ms: 8.5,
                cpu_busy_ms: Some(4.0),
                gpu_busy_ms: Some(8.0),
            }]
        );
    }

    #[test]
    fn without_the_expected_columns_there_is_nothing() {
        assert!(parse("", 1).is_empty());
        assert!(parse("Application,ProcessID\ncs2.exe,1", 1).is_empty());
    }

    #[test]
    fn the_stream_hands_out_each_frame_once_and_only_from_the_main_chain() {
        let mut stream = Stream::new(42);
        assert!(stream.take().is_empty());
        stream.push(HEADER);
        stream.push(&row("cs2.exe", 42, "0x1", "7.0"));
        stream.push(&row("cs2.exe", 42, "0x2", "16.6"));
        stream.push(&row("other.exe", 7, "0x1", "1.0"));
        stream.push(&row("cs2.exe", 42, "0x1", "7.2"));
        assert_eq!(frametimes(&stream.take()), vec![7.0, 7.2]);
        assert!(stream.take().is_empty());
        // La cadena principal cuenta desde el principio: 0x2 empata con 0x1 (3 y 3) y no le
        // quita el sitio hasta que la supera.
        for _ in 0..2 {
            stream.push(&row("cs2.exe", 42, "0x2", "16.6"));
        }
        stream.push(&row("cs2.exe", 42, "0x1", "7.1"));
        assert_eq!(frametimes(&stream.take()), vec![7.1]);
        stream.push(&row("cs2.exe", 42, "0x2", "16.0"));
        assert_eq!(frametimes(&stream.take()), vec![16.0]);
    }

    #[test]
    fn a_stream_without_the_expected_columns_gives_nothing() {
        let mut stream = Stream::new(1);
        stream.push("Application,ProcessID");
        stream.push("cs2.exe,1");
        assert!(stream.take().is_empty());
    }

    #[test]
    fn only_framerush_sessions_have_an_owner() {
        assert_eq!(session_owner("FrameRush-live-3056"), Some(3056));
        assert_eq!(session_owner("FrameRush-14640"), Some(14640));
        assert_eq!(session_owner("FrameRush-diag"), None);
        assert_eq!(session_owner("FrameRush-live-"), None);
        assert_eq!(session_owner("PresentMon"), None);
    }

    #[test]
    fn the_duration_is_bounded() {
        assert!(check_seconds(60).is_ok());
        assert!(check_seconds(0).is_err());
        assert!(check_seconds(MAX_SECONDS + 1).is_err());
    }
}
