//! Implementaciones para macOS.

mod cf;
mod devices;
mod display;
mod foreground;
mod hardware;
mod inventory;
mod process;
mod sysctl;
mod system;

pub use hardware::{HardwareWatch, watch_hardware};
pub use process::MacosPlatform;
use std::path::PathBuf;

/// Carpeta «Descargas» del usuario: `~/Downloads`, o `None` si no hay `HOME`.
///
/// Fuente: Apple, File System Programming Guide («File System Basics»), carpeta personal del
/// usuario: «Downloads—Contains files downloaded from the Internet». Equivale a
/// `FileManager.SearchPathDirectory.downloadsDirectory` en el dominio del usuario; se usa la ruta
/// para no añadir enlaces a Objective-C solo para esto.
pub fn downloads_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join("Downloads"))
}

/// Base de la carpeta de datos: `~/Library/Application Support`. Apple, File System Programming
/// Guide («macOS Library Directory Details»): «Contains all app-specific data and support files».
pub(crate) fn data_home() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join("Library/Application Support"))
}
