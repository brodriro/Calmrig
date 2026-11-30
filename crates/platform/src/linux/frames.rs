//! Medición de FPS en Linux con los logs de MangoHud (PLAN.md It3.1). FrameRush no inyecta nada
//! en el juego: lee el CSV que MangoHud ya está escribiendo. Las fuentes del formato y de la
//! configuración están en `crate::mangohud`.
//!
//! Carpetas donde se busca el log, todas a la vez porque el orden de prioridad entre ellas no se
//! resuelve aquí:
//! - `output_folder` de `MANGOHUD_CONFIG` y del archivo de `MANGOHUD_CONFIGFILE`, leídos del
//!   entorno del juego (`/proc/<pid>/environ`, proc_pid_environ(5)).
//! - `output_folder` de `~/.config/MangoHud/MangoHud.conf` (README).
//! - `$HOME`, que es lo que usa src/logging.cpp si `output_folder` está vacío.
//!
//! No se leen la configuración junto al ejecutable ni la de cada aplicación
//! (`<application_name>.conf`): el README no define cómo se forma `application_name`.
//!
//! La captura toma el log `.csv` (sin `_summary.csv`) modificado más recientemente, anota su
//! tamaño, espera `seconds` y lee solo las filas añadidas desde entonces. Si no se añadió
//! ninguna, MangoHud no está registrando.

use super::process::LinuxPlatform;
use crate::mangohud::{Log, config_file_values, env_config_values, looks_sampled, parse_log};
use crate::scan::target_of;
use crate::{FrameSample, PlatformError, Result, Target};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// La captura más larga que se acepta (la misma que con PresentMon en Windows).
const MAX_SECONDS: u32 = 300;

/// Medición de FPS con MangoHud.
impl LinuxPlatform {
    /// Fotogramas de `target` durante `seconds` según el log de MangoHud (bloquea ese tiempo).
    /// Solo el frametime: MangoHud no registra los ms ocupados de CPU y GPU.
    pub fn capture_frames(&self, target: &Target, seconds: u32) -> Result<Vec<FrameSample>> {
        capture(target, seconds)
    }

    /// Ms entre fotogramas de `target` durante `seconds` (bloquea ese tiempo): solo el frametime
    /// de [`Self::capture_frames`].
    pub fn capture_frametimes(&self, target: &Target, seconds: u32) -> Result<Vec<f64>> {
        let frames = self.capture_frames(target, seconds)?;
        Ok(frames.iter().map(|f| f.frametime_ms).collect())
    }
}

fn capture(target: &Target, seconds: u32) -> Result<Vec<FrameSample>> {
    if !(1..=MAX_SECONDS).contains(&seconds) {
        return Err(PlatformError::Os(format!(
            "duración de la medición fuera de 1..={MAX_SECONDS} s: {seconds}"
        )));
    }
    revalidate(target)?;
    let folders = log_folders(target.pid);
    let log = newest_log(&folders).ok_or_else(|| not_logging(&folders, None))?;
    let start = std::fs::metadata(&log)
        .map_err(|e| PlatformError::Os(format!("{}: {e}", log.display())))?
        .len();
    std::thread::sleep(Duration::from_secs(u64::from(seconds)));
    revalidate(target)?;
    let parsed = read_since(&log, start)?;
    if parsed.frames.is_empty() {
        return Err(not_logging(&folders, Some(&log)));
    }
    if looks_sampled(&parsed) {
        return Err(PlatformError::Os(format!(
            "{}: MangoHud escribe una fila cada `log_interval` ms y no una por fotograma; \
             pon `log_interval=0` (el valor por defecto) para medir",
            log.display()
        )));
    }
    Ok(parsed.frames)
}

/// El juego tiene que seguir siendo el mismo proceso (los PID se reutilizan).
fn revalidate(target: &Target) -> Result<()> {
    if target_of(target.pid).as_ref() == Some(target) {
        Ok(())
    } else {
        Err(PlatformError::TargetChanged { pid: target.pid })
    }
}

/// Carpetas candidatas, sin repetir, en el orden del comentario del módulo.
fn log_folders(pid: u32) -> Vec<PathBuf> {
    let mut folders: Vec<String> = Vec::new();
    // Del entorno de otro usuario no se puede leer: entonces solo cuentan las del usuario.
    if let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) {
        if let Some(config) = env_var(&environ, "MANGOHUD_CONFIG") {
            folders.extend(env_config_values(&config, "output_folder"));
        }
        if let Some(file) = env_var(&environ, "MANGOHUD_CONFIGFILE")
            && let Ok(text) = std::fs::read_to_string(file)
        {
            folders.extend(config_file_values(&text, "output_folder"));
        }
    }
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
    if let Some(home) = &home {
        let conf = Path::new(home).join(".config/MangoHud/MangoHud.conf");
        if let Ok(text) = std::fs::read_to_string(conf) {
            folders.extend(config_file_values(&text, "output_folder"));
        }
    }
    folders.extend(home);
    let mut unique: Vec<PathBuf> = Vec::new();
    for folder in folders.into_iter().map(PathBuf::from) {
        if !unique.contains(&folder) {
            unique.push(folder);
        }
    }
    unique
}

/// Valor de `key` en un `/proc/<pid>/environ` (entradas `CLAVE=VALOR` separadas por NUL).
fn env_var(environ: &[u8], key: &str) -> Option<String> {
    environ
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.strip_prefix(key.as_bytes())?.strip_prefix(b"="))
        .find_map(|value| String::from_utf8(value.to_vec()).ok())
}

/// El log de MangoHud (`*.csv` que no es `*_summary.csv`) modificado más recientemente.
fn newest_log(folders: &[PathBuf]) -> Option<PathBuf> {
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".csv") || name.ends_with("_summary.csv") {
                continue;
            }
            let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
                newest = Some((modified, path));
            }
        }
    }
    newest.map(|(_, path)| path)
}

/// Filas que se añadieron a `log` desde que medía `start` bytes, con la cabecera de columnas del
/// principio del archivo.
fn read_since(log: &Path, start: u64) -> Result<Log> {
    let os = |e: std::io::Error| PlatformError::Os(format!("{}: {e}", log.display()));
    let mut file = File::open(log).map_err(os)?;
    // La cabecera: las líneas hasta la que tiene `frametime` (unas pocas al principio).
    let mut head = String::new();
    let mut head_len = 0u64;
    let mut reader = BufReader::new(&mut file);
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(os)?;
        if n == 0 {
            break;
        }
        head_len += n as u64;
        let found = line.trim_end().split(',').any(|f| f.trim() == "frametime");
        head.push_str(&line);
        if found {
            break;
        }
    }
    drop(reader);
    if start <= head_len {
        // El registro empezó durante la captura: vale todo el archivo.
        let mut text = String::new();
        file.seek(SeekFrom::Start(0)).map_err(os)?;
        file.read_to_string(&mut text).map_err(os)?;
        return parse_log(&text);
    }
    // Una fila que se estaba escribiendo al empezar no cuenta: se empieza tras su salto de línea.
    file.seek(SeekFrom::Start(start - 1)).map_err(os)?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).map_err(os)?;
    let rows = match tail.iter().position(|b| *b == b'\n') {
        Some(i) => &tail[i + 1..],
        None => &[][..],
    };
    head.push_str(&String::from_utf8_lossy(rows));
    parse_log(&head)
}

/// MangoHud no está escribiendo el log del juego: cómo activarlo (README de MangoHud).
fn not_logging(folders: &[PathBuf], log: Option<&Path>) -> PlatformError {
    let searched: Vec<String> = folders.iter().map(|f| f.display().to_string()).collect();
    let found = match log {
        Some(log) => format!("el log más reciente ({}) no creció", log.display()),
        None => format!("no hay logs .csv en {}", searched.join(", ")),
    };
    PlatformError::NotFound(format!(
        "medir FPS: MangoHud no está registrando el juego ({found}). Lanza el juego con la \
             opción de lanzamiento de Steam `mangohud %command%`, pon `output_folder=<carpeta>` \
             y `autostart_log=1` en ~/.config/MangoHud/MangoHud.conf (o pulsa Shift_L+F2 en el \
             juego para empezar a registrar) y vuelve a medir"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_variable_from_environ() {
        let environ = b"HOME=/home/ana\0MANGOHUD_CONFIGX=no\0MANGOHUD_CONFIG=output_folder=/l\0";
        assert_eq!(
            env_var(environ, "MANGOHUD_CONFIG").as_deref(),
            Some("output_folder=/l")
        );
        assert_eq!(env_var(environ, "MANGOHUD_CONFIGFILE"), None);
    }

    #[test]
    fn reads_only_the_rows_added_after_the_start() {
        let dir = std::env::temp_dir().join(format!("framerush-mangohud-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("game_2026-11-30_10-00-00.csv");
        let before = "os,cpu\nLinux,x\nfps,frametime,elapsed\n100,10,10000000\n50,2";
        std::fs::write(&path, format!("{before}0,30000000\n100,10,40000000\n")).unwrap();
        let parsed = read_since(&path, before.len() as u64).unwrap();
        // La fila a medio escribir al empezar (`50,20,…`) no cuenta.
        assert_eq!(parsed.frames, [FrameSample::frametime(10.0)]);
        // Si se empezó antes de la cabecera, cuenta todo.
        assert_eq!(read_since(&path, 3).unwrap().frames.len(), 3);
        assert_eq!(newest_log(std::slice::from_ref(&dir)), Some(path));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
