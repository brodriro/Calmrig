//! Monitores y sus modos con Quartz Display Services (CoreGraphics).
//!
//! Fuentes (documentación de CoreGraphics, developer.apple.com):
//! - `CGGetActiveDisplayList`
//!   (<https://developer.apple.com/documentation/coregraphics/cggetactivedisplaylist(_:_:_:)>):
//!   con el array nulo da cuántos monitores activos hay.
//! - `CGMainDisplayID`: el monitor principal (`Display::primary`).
//! - `CGDisplayCopyDisplayMode` (modo actual; se suelta con `CGDisplayModeRelease`) y
//!   `CGDisplayCopyAllDisplayModes` (modos que admite; «The caller is responsible for releasing
//!   the array», y `options` está «Reserved for future expansion. Pass NULL for now»).
//! - `CGDisplayModeGetPixelWidth`/`GetPixelHeight` (resolución en píxeles, no en puntos: en una
//!   pantalla Retina el modo «1440 × 900» HiDPI son 2880 × 1800 píxeles, como los da Windows),
//!   `CGDisplayModeGetRefreshRate` (Hz; 0 si la pantalla no tiene barrido convencional) y
//!   `CGDisplayModeIsUsableForDesktopGUI`.
//!
//! El id es el `CGDirectDisplayID` en decimal. Cambiar la frecuencia aún no está.

#![allow(unsafe_code)]

use super::cf::{self, CFTypeRef, Owned};
use crate::{Display, Mode, PlatformError, Result, apple};

type DisplayId = u32;
type CgError = i32;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetActiveDisplayList(max: u32, displays: *mut DisplayId, count: *mut u32) -> CgError;
    fn CGMainDisplayID() -> DisplayId;
    fn CGDisplayCopyDisplayMode(display: DisplayId) -> CFTypeRef;
    fn CGDisplayCopyAllDisplayModes(display: DisplayId, options: CFTypeRef) -> CFTypeRef;
    fn CGDisplayModeRelease(mode: CFTypeRef);
    fn CGDisplayModeGetPixelWidth(mode: CFTypeRef) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: CFTypeRef) -> usize;
    fn CGDisplayModeGetRefreshRate(mode: CFTypeRef) -> f64;
    fn CGDisplayModeIsUsableForDesktopGUI(mode: CFTypeRef) -> bool;
}

/// Monitores activos con su modo actual y los modos que admiten.
pub(super) fn displays() -> Result<Vec<Display>> {
    let main = {
        // SAFETY: no recibe argumentos.
        unsafe { CGMainDisplayID() }
    };
    let mut out = vec![];
    for id in active()? {
        let Some(current) = current_mode(id) else {
            // Se desconectó entre la lista y la consulta.
            continue;
        };
        out.push(Display {
            id: id.to_string(),
            current,
            modes: apple::modes(all_modes(id), current),
            primary: id == main,
        });
    }
    Ok(out)
}

/// `CGDirectDisplayID` de los monitores activos. Entre las dos llamadas puede conectarse otro:
/// se piden unos cuantos de más y se usa lo que devuelva la segunda.
fn active() -> Result<Vec<DisplayId>> {
    let mut count = 0u32;
    // SAFETY: con el array nulo solo escribe en `count`, que es una variable local viva.
    let err = unsafe { CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) };
    if err != 0 {
        return Err(PlatformError::Os(format!("CGGetActiveDisplayList: {err}")));
    }
    let mut ids = vec![0; count as usize + 4];
    // SAFETY: `ids` tiene `ids.len()` elementos y se pasa esa longitud como máximo.
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err != 0 {
        return Err(PlatformError::Os(format!("CGGetActiveDisplayList: {err}")));
    }
    ids.truncate(count as usize);
    Ok(ids)
}

/// `Mode` de un `CGDisplayMode`.
///
/// # Safety
/// `mode` es un `CGDisplayModeRef` vivo durante la llamada.
unsafe fn mode(mode: CFTypeRef) -> Mode {
    // SAFETY: `mode` es un modo vivo (contrato de la función).
    let (width, height, rate) = unsafe {
        (
            CGDisplayModeGetPixelWidth(mode),
            CGDisplayModeGetPixelHeight(mode),
            CGDisplayModeGetRefreshRate(mode),
        )
    };
    Mode {
        width: u32::try_from(width).unwrap_or(u32::MAX),
        height: u32::try_from(height).unwrap_or(u32::MAX),
        hz: apple::hz(rate),
    }
}

fn current_mode(id: DisplayId) -> Option<Mode> {
    // SAFETY: `CGDisplayCopyDisplayMode` acepta cualquier id y da nulo si no es válido.
    let current = unsafe { CGDisplayCopyDisplayMode(id) };
    if current.is_null() {
        return None;
    }
    // SAFETY: `current` es un modo vivo hasta el `CGDisplayModeRelease`.
    let m = unsafe { mode(current) };
    // SAFETY: `current` vino de una función `Copy` y se suelta una sola vez.
    unsafe { CGDisplayModeRelease(current) };
    Some(m)
}

/// Modos que admite `id` y sirven para el escritorio, en el orden del SO.
fn all_modes(id: DisplayId) -> Vec<Mode> {
    // SAFETY: `options` nulo como pide la documentación; el array es nuestro (`Copy`).
    let Some(array) = (unsafe { Owned::new(CGDisplayCopyAllDisplayModes(id, std::ptr::null())) })
    else {
        return vec![];
    };
    // SAFETY: `array` está vivo mientras se recorre y cada elemento es un `CGDisplayModeRef`.
    unsafe { cf::items(array.get()) }
        .into_iter()
        // SAFETY: cada `m` es un modo del array, vivo mientras lo esté `array`.
        .filter(|&m| unsafe { CGDisplayModeIsUsableForDesktopGUI(m) })
        // SAFETY: igual.
        .map(|m| unsafe { mode(m) })
        .collect()
}
