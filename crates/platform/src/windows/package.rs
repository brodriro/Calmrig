//! Identidad de paquete de un proceso (apps UWP/MSIX).
//!
//! `GetPackageFullName` sobre un handle con `PROCESS_QUERY_LIMITED_INFORMATION` devuelve
//! `APPMODEL_ERROR_NO_PACKAGE` si el proceso no tiene identidad de paquete y, con longitud 0,
//! `ERROR_INSUFFICIENT_BUFFER` si la tiene (pide sitio para el nombre). Microsoft Learn,
//! «GetPackageFullName function (appmodel.h)»:
//! <https://learn.microsoft.com/en-us/windows/win32/api/appmodel/nf-appmodel-getpackagefullname>.
//!
//! Windows suspende por su cuenta las apps UWP que pasan a segundo plano y las reanuda al
//! volver («UWP application lifecycle»:
//! <https://learn.microsoft.com/en-us/windows/uwp/launch-resume/app-lifecycle>); por eso
//! FrameRush no las congela.
#![allow(unsafe_code)]

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_INSUFFICIENT_BUFFER};
use windows_sys::Win32::Storage::Packaging::Appx::GetPackageFullName;
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

/// `Some(true)` si el proceso tiene identidad de paquete, `Some(false)` si el SO confirma que
/// no, y `None` si no se puede abrir o la respuesta es otra.
pub(crate) fn has_package(pid: u32) -> Option<bool> {
    // SAFETY: OpenProcess no toma punteros; devuelve null si falla.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` es un handle recién abierto y solo lo cierra este `OwnedHandle`.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut len = 0u32;
    // SAFETY: con longitud 0 y búfer null solo pregunta; `len` es local.
    let code =
        unsafe { GetPackageFullName(process.as_raw_handle(), &mut len, std::ptr::null_mut()) };
    match code {
        APPMODEL_ERROR_NO_PACKAGE => Some(false),
        ERROR_INSUFFICIENT_BUFFER => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_no_package() {
        assert_eq!(has_package(std::process::id()), Some(false));
    }
}
