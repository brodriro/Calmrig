//! Aviso de que la CLI está midiendo (`framerush bench` o `framerush fps`), en la carpeta de
//! datos ([`crate::data_dir`]): la GUI pausa su contador de FPS en vivo mientras lo ve, como hace
//! con «Medir». Si no, su sesión continua de PresentMon (otro consumidor ETW con su propio
//! proceso) carga la CPU solo en las capturas que coincidan con ella y sesga la comparación A/B.
//!
//! El aviso guarda el `Target` del proceso de `bench` (PID, arranque y ruta): si `bench` muere
//! sin borrarlo, el PID ya no es ese proceso y el aviso no cuenta, así que la GUI no se queda en
//! pausa para siempre.

use crate::{PlatformError, Result, StartTime, Target};
use std::path::{Path, PathBuf};

/// Nombre del aviso dentro de la carpeta de datos.
const FILE: &str = "bench.lock";

/// Mientras vive, el aviso existe; al soltarlo se borra.
#[derive(Debug)]
pub struct BenchMark(PathBuf);

impl BenchMark {
    /// Escribe el aviso de que `me` (el proceso de `bench`) mide. Reemplaza uno anterior: si
    /// quedó de un `bench` muerto, ya no contaba.
    pub fn create(dir: &Path, me: &Target) -> Result<Self> {
        let path = dir.join(FILE);
        std::fs::create_dir_all(dir)
            .and_then(|()| std::fs::write(&path, format(me)))
            .map_err(|e| PlatformError::Os(format!("escribir {}: {e}", path.display())))?;
        Ok(Self(path))
    }
}

impl Drop for BenchMark {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// El proceso que dice el aviso de `dir`, si lo hay y se entiende. Quien lo lee comprueba que
/// sigue vivo (`ProcessControl::is_same_process`).
pub fn bench_owner(dir: &Path) -> Option<Target> {
    parse(&std::fs::read_to_string(dir.join(FILE)).ok()?)
}

/// Tres líneas: PID, arranque y ruta del ejecutable (la ruta, al final, puede tener espacios).
fn format(t: &Target) -> String {
    format!("{}\n{}\n{}\n", t.pid, t.start_time.0, t.exe_path.display())
}

fn parse(text: &str) -> Option<Target> {
    let mut lines = text.lines();
    let pid = lines.next()?.trim().parse().ok()?;
    let start_time = StartTime(lines.next()?.trim().parse().ok()?);
    let exe_path = PathBuf::from(lines.next()?);
    Some(Target {
        pid,
        start_time,
        exe_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Target {
        Target {
            pid: 4242,
            start_time: StartTime(1_700_000_000),
            exe_path: PathBuf::from(r"C:\Program Files\FrameRush\framerush.exe"),
        }
    }

    #[test]
    fn the_mark_round_trips_the_target() {
        assert_eq!(parse(&format(&me())), Some(me()));
    }

    #[test]
    fn a_broken_mark_is_no_mark() {
        for bad in ["", "4242", "4242\nx\nC:/a.exe", "x\n1\nC:/a.exe", "4242\n1"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_mark_lasts_until_it_is_dropped() {
        let dir = std::env::temp_dir().join(format!("framerush-bench-mark-{}", std::process::id()));
        assert_eq!(bench_owner(&dir), None);
        let mark = BenchMark::create(&dir, &me()).unwrap();
        assert_eq!(bench_owner(&dir), Some(me()));
        drop(mark);
        assert_eq!(bench_owner(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
