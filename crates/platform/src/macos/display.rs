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
//! - Cambio de frecuencia: `CGDisplayModeGetWidth`/`GetHeight` (tamaño en puntos, para no
//!   cambiar la escala HiDPI) y la transacción `CGBeginDisplayConfiguration` +
//!   `CGConfigureDisplayWithDisplayMode` (`options` «Reserved for future expansion. Pass NULL
//!   for now») + `CGCompleteDisplayConfiguration`
//!   (<https://developer.apple.com/documentation/coregraphics/cgcompletedisplayconfiguration(_:_:)>),
//!   o `CGCancelDisplayConfiguration` si falla a medias. El alcance es
//!   `kCGConfigureForSession` (<https://developer.apple.com/documentation/coregraphics/cgconfigureoption/forsession>):
//!   «Changes persist for the lifetime of the current login session». No se usa
//!   `CGDisplaySetDisplayMode` porque su modo «persists for the life of the calling program»
//!   (<https://developer.apple.com/documentation/coregraphics/cgdisplaysetdisplaymode(_:_:_:)>):
//!   la CLI acaba enseguida y el cambio se desharía solo; con el de sesión lo devuelve el
//!   journal/watchdog (ajuste de sesión) o, como mucho, el cierre de sesión. No se usa
//!   `kCGConfigurePermanently`, que sobreviviría a la sesión. El valor de la constante
//!   (`kCGConfigureForSession = 1`) viene de `CGDisplayConfiguration.h` del SDK, porque la
//!   documentación no lo da.
//!
//! El id es el `CGDirectDisplayID` en decimal.

#![allow(unsafe_code)]

use super::cf::{self, CFTypeRef, Owned};
use crate::apple::{self, CgMode};
use crate::{Display, Mode, PlatformError, Result};
use std::ffi::c_void;

type DisplayId = u32;
type CgError = i32;
type DisplayConfig = *mut c_void;

/// `kCGConfigureForSession` (`CGConfigureOption`, `uint32_t`).
const FOR_SESSION: u32 = 1;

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
    fn CGDisplayModeGetWidth(mode: CFTypeRef) -> usize;
    fn CGDisplayModeGetHeight(mode: CFTypeRef) -> usize;
    fn CGBeginDisplayConfiguration(config: *mut DisplayConfig) -> CgError;
    fn CGConfigureDisplayWithDisplayMode(
        config: DisplayConfig,
        display: DisplayId,
        mode: CFTypeRef,
        options: CFTypeRef,
    ) -> CgError;
    fn CGCompleteDisplayConfiguration(config: DisplayConfig, option: u32) -> CgError;
    fn CGCancelDisplayConfiguration(config: DisplayConfig) -> CgError;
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

/// [`CgMode`] de un `CGDisplayMode`.
///
/// # Safety
/// `m` es un `CGDisplayModeRef` vivo durante la llamada.
unsafe fn cg_mode(m: CFTypeRef) -> CgMode {
    // SAFETY: `m` es un modo vivo (contrato de la función).
    unsafe {
        CgMode {
            mode: mode(m),
            points: (CGDisplayModeGetWidth(m), CGDisplayModeGetHeight(m)),
        }
    }
}

/// Cambia solo la frecuencia de `id` a `hz`, con la misma resolución y escala, para la sesión
/// (ver la cabecera del módulo).
pub(super) fn set_refresh_rate(id: &str, hz: u32) -> Result<()> {
    let not_found = || PlatformError::NotFound(format!("pantalla {id}"));
    let display: DisplayId = id.parse().map_err(|_| not_found())?;
    if !active()?.contains(&display) {
        return Err(not_found());
    }
    // SAFETY: `CGDisplayCopyDisplayMode` acepta cualquier id y da nulo si no es válido; el
    // modo es de copia (nuestro) y un `CGDisplayModeRef` es un objeto de Core Foundation, así
    // que `CFRelease` lo suelta.
    let current = unsafe { Owned::new(CGDisplayCopyDisplayMode(display)) }
        .ok_or_else(|| PlatformError::Os(format!("no se pudo leer el modo actual de {id}")))?;
    // SAFETY: `current` está vivo.
    let current = unsafe { cg_mode(current.get()) };
    if current.mode.hz == hz {
        return Ok(());
    }
    // SAFETY: `options` nulo como pide la documentación; el array es nuestro (`Copy`).
    let array = unsafe { Owned::new(CGDisplayCopyAllDisplayModes(display, std::ptr::null())) }
        .ok_or_else(|| PlatformError::Os(format!("no se pudieron leer los modos de {id}")))?;
    // SAFETY: `array` está vivo mientras se usan sus elementos, que son `CGDisplayModeRef`.
    let items: Vec<CFTypeRef> = unsafe { cf::items(array.get()) }
        .into_iter()
        // SAFETY: cada `m` es un modo del array, vivo mientras lo esté `array`.
        .filter(|&m| unsafe { CGDisplayModeIsUsableForDesktopGUI(m) })
        .collect();
    // SAFETY: igual.
    let listed: Vec<CgMode> = items.iter().map(|&m| unsafe { cg_mode(m) }).collect();
    let Mode { width, height, .. } = current.mode;
    let target = apple::same_resolution_at(&listed, current, hz)
        .and_then(|i| items.get(i).copied())
        .ok_or_else(|| PlatformError::Os(format!("{id} no admite {width}x{height} a {hz} Hz")))?;
    // SAFETY: `target` sigue vivo porque `array` no se suelta hasta el final de la función.
    unsafe { configure(display, target) }
        .map_err(|(what, err)| PlatformError::Os(format!("{id}: {what} devolvió {err}")))
}

/// Pone `mode` en `display` con una transacción de alcance de sesión.
///
/// # Safety
/// `mode` es un `CGDisplayModeRef` vivo durante la llamada.
unsafe fn configure(
    display: DisplayId,
    mode: CFTypeRef,
) -> std::result::Result<(), (&'static str, CgError)> {
    let mut config: DisplayConfig = std::ptr::null_mut();
    // SAFETY: `config` es una variable local viva donde se escribe la transacción.
    let err = unsafe { CGBeginDisplayConfiguration(&mut config) };
    if err != 0 {
        return Err(("CGBeginDisplayConfiguration", err));
    }
    // SAFETY: `config` es la transacción recién creada, `mode` un modo vivo (contrato de la
    // función) y `options` nulo como pide la documentación.
    let err = unsafe { CGConfigureDisplayWithDisplayMode(config, display, mode, std::ptr::null()) };
    if err != 0 {
        // SAFETY: `config` sigue siendo válida; la cancelación la suelta. Su error no cambia el
        // resultado, que ya es un fallo.
        unsafe { CGCancelDisplayConfiguration(config) };
        return Err(("CGConfigureDisplayWithDisplayMode", err));
    }
    // SAFETY: `config` es válida; tras la llamada deja de serlo y no se vuelve a usar.
    let err = unsafe { CGCompleteDisplayConfiguration(config, FOR_SESSION) };
    if err != 0 {
        return Err(("CGCompleteDisplayConfiguration", err));
    }
    Ok(())
}
