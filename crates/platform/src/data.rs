//! Carpeta de datos de Calmrig (journal, logs, perfiles), la misma para la CLI y la GUI.

use std::path::{Path, PathBuf};

/// Variable que la fija a mano (tests, varias instalaciones).
const OVERRIDE: &str = "CALMRIG_DATA_DIR";

/// `CALMRIG_DATA_DIR` o la del SO, o `None` si no se puede saber:
/// - Windows: `%LOCALAPPDATA%/calmrig`.
/// - Linux: `$XDG_DATA_HOME/calmrig` (`~/.local/share/calmrig` por defecto).
/// - macOS: `~/Library/Application Support/io.github.brodriro.calmrig`: Apple pide una
///   subcarpeta con el identificador del bundle (el `identifier` de `tauri.conf.json`).
pub fn data_dir() -> Option<PathBuf> {
    match std::env::var_os(OVERRIDE).filter(|d| !d.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => native(),
    }
}

/// `base/new`. Hasta la 0.1.0 la app se llamaba FrameRush: si solo está su carpeta, se le cambia el
/// nombre para conservar el journal y los perfiles. Si no se puede (la versión anterior abierta),
/// se sigue usando la antigua: sin el journal no se podría restaurar.
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
fn renamed(base: &Path, old: &str, new: &str) -> PathBuf {
    let (old, new) = (base.join(old), base.join(new));
    if new.exists() || !old.is_dir() || std::fs::rename(&old, &new).is_ok() || new.exists() {
        new
    } else {
        old
    }
}

#[cfg(windows)]
fn native() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty())?;
    Some(renamed(Path::new(&base), "framerush", "calmrig"))
}

#[cfg(target_os = "linux")]
fn native() -> Option<PathBuf> {
    Some(renamed(&crate::linux::data_home()?, "framerush", "calmrig"))
}

#[cfg(target_os = "macos")]
fn native() -> Option<PathBuf> {
    Some(renamed(
        &crate::macos::data_home()?,
        "io.github.brodriro.framerush",
        "io.github.brodriro.calmrig",
    ))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn native() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::renamed;

    #[test]
    fn the_old_folder_is_renamed_once_and_never_overwrites_the_new_one() {
        let base = std::env::temp_dir().join(format!("calmrig-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (old, new) = (base.join("viejo"), base.join("nuevo"));

        assert_eq!(renamed(&base, "viejo", "nuevo"), new, "sin carpeta antigua");
        assert!(!new.exists(), "no crea nada");

        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("session.json"), "a").unwrap();
        assert_eq!(renamed(&base, "viejo", "nuevo"), new);
        assert!(!old.exists());
        assert_eq!(
            std::fs::read_to_string(new.join("session.json")).unwrap(),
            "a"
        );

        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("session.json"), "b").unwrap();
        assert_eq!(renamed(&base, "viejo", "nuevo"), new);
        assert_eq!(
            std::fs::read_to_string(new.join("session.json")).unwrap(),
            "a"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
