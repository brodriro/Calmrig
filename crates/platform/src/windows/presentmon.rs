//! Tiempos por fotograma con PresentMon (PLAN.md It3.1, V31): la consola de Intel (MIT) va en
//! el instalador junto a FrameRush. Abre una sesión ETW, así que pide admin o el grupo
//! «Performance Log Users»; si no, falla con acceso denegado y el cliente lo reintenta en el
//! helper.
//!
//! El ejecutable es siempre el que está junto al exe de este proceso: el helper elevado nunca
//! lanza una ruta que mande el cliente.

use crate::{PlatformError, Result};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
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

/// Mide `pid` durante `seconds` y devuelve los ms entre fotogramas de su cadena principal.
pub(crate) fn run(exe: &Path, pid: u32, seconds: u32) -> Result<Vec<f64>> {
    check_seconds(seconds)?;
    let mut child = Command::new(exe)
        .args(["--process_id", &pid.to_string()])
        .args(["--timed", &seconds.to_string(), "--terminate_after_timed"])
        // Sin `--v2_metrics`: con ella las columnas pasan a `FrameTime`, `CPUBusy`… y desaparece
        // `MsBetweenPresents` (probado con la 2.6.0 el 2026-11-29).
        .args(["--output_stdout", "--no_console_stats"])
        // Nombre propio por proceso de FrameRush; si quedó una sesión colgada, se reemplaza.
        .args([
            "--session_name",
            &format!("FrameRush-{}", std::process::id()),
        ])
        .arg("--stop_existing_session")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| PlatformError::Os(format!("lanzar PresentMon: {e}")))?;
    // Las dos salidas se leen en hilos para que ninguna llene su pipe y bloquee al proceso.
    let read = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut out = String::new();
            let _ = pipe.read_to_string(&mut out);
            out
        })
    };
    let stdout = child.stdout.take().map(|p| read(Box::new(p)));
    let stderr = child.stderr.take().map(|p| read(Box::new(p)));
    let deadline = Instant::now() + Duration::from_secs(u64::from(seconds)) + GRACE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PlatformError::Os("PresentMon no terminó a tiempo".into()));
            }
            Err(e) => return Err(PlatformError::Os(format!("esperar a PresentMon: {e}"))),
        }
    };
    let join = |h: Option<std::thread::JoinHandle<String>>| {
        h.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    let (stdout, stderr) = (join(stdout), join(stderr));
    if status.success() {
        return Ok(parse(&stdout, pid));
    }
    // Mensaje de PresentMon 2.6.0 sin privilegios (probado el 2026-11-29): «error: failed to
    // start trace session: access denied.»
    let detail = stderr
        .lines()
        .find(|l| l.trim_start().starts_with("error:"))
        .unwrap_or(stderr.trim())
        .trim()
        .to_owned();
    if stderr.to_ascii_lowercase().contains("access denied") {
        Err(PlatformError::AccessDenied(format!("PresentMon: {detail}")))
    } else {
        Err(PlatformError::Os(format!(
            "PresentMon ({status}): {detail}"
        )))
    }
}

/// `MsBetweenPresents` de las filas de `pid` en el CSV de PresentMon. Si el proceso tiene varias
/// cadenas de intercambio (`SwapChainAddress`), se queda con la que más fotogramas tiene: la
/// del juego. Las filas sin un número (`NA`) no cuentan.
fn parse(csv: &str, pid: u32) -> Vec<f64> {
    let mut lines = csv.lines();
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let cols: Vec<&str> = header.trim().split(',').collect();
    let at = |name: &str| cols.iter().position(|c| *c == name);
    let (Some(pid_col), Some(chain_col), Some(ms_col)) = (
        at("ProcessID"),
        at("SwapChainAddress"),
        at("MsBetweenPresents"),
    ) else {
        return Vec::new();
    };
    let app_first = cols.first() == Some(&"Application");
    let pid = pid.to_string();
    let mut chains: Vec<(String, Vec<f64>)> = Vec::new();
    for line in lines {
        let fields: Vec<&str> = line.trim().split(',').collect();
        // PresentMon no entrecomilla: una coma en el nombre del proceso (la primera columna)
        // desplaza el resto.
        let Some(extra) = fields.len().checked_sub(cols.len()) else {
            continue;
        };
        if extra > 0 && !app_first {
            continue;
        }
        let get = |i: usize| fields.get(if i == 0 { 0 } else { i + extra }).copied();
        if get(pid_col) != Some(pid.as_str()) {
            continue;
        }
        let Some(ms) = get(ms_col)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
        else {
            continue;
        };
        let chain = get(chain_col).unwrap_or_default();
        match chains.iter_mut().find(|(c, _)| c == chain) {
            Some((_, times)) => times.push(ms),
            None => chains.push((chain.to_owned(), vec![ms])),
        }
    }
    // `max_by_key` se queda con el último empate; `rev` hace que gane la primera cadena vista.
    chains
        .into_iter()
        .rev()
        .max_by_key(|(_, times)| times.len())
        .map(|(_, times)| times)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cabecera real de PresentMon 2.6.0 sin opciones de métricas (probado el 2026-11-29).
    const HEADER: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,AllowsTearing,PresentMode,TimeInMs,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,CPUStartTimeInMs,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsAllInputToPhotonLatency,MsClickToPhotonLatency";

    fn row(app: &str, pid: u32, chain: &str, ms: &str) -> String {
        format!(
            "{app},{pid},{chain},DXGI,0,0,1,Hardware: Independent Flip,1757.3,NA,{ms},6.9,0.1,0.4,2.0,754.3,6.9,6.9,0.0,0.3,6.0,1.1,5.8,NA,754.3,NA,NA,NA"
        )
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
        assert_eq!(parse(&csv, 42), vec![6.9, 7.1, 7.0]);
        assert_eq!(parse(&csv, 7), vec![1.0]);
        assert!(parse(&csv, 99).is_empty());
    }

    #[test]
    fn a_comma_in_the_process_name_does_not_shift_the_columns() {
        let csv = [HEADER.to_owned(), row("my,game.exe", 5, "0x1", "8.5")].join("\n");
        assert_eq!(parse(&csv, 5), vec![8.5]);
    }

    #[test]
    fn without_the_expected_columns_there_is_nothing() {
        assert!(parse("", 1).is_empty());
        assert!(parse("Application,ProcessID\ncs2.exe,1", 1).is_empty());
    }

    #[test]
    fn the_duration_is_bounded() {
        assert!(check_seconds(60).is_ok());
        assert!(check_seconds(0).is_err());
        assert!(check_seconds(MAX_SECONDS + 1).is_err());
    }
}
