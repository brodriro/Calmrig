//! Ventana en primer plano con la lista de ventanas de Quartz Window Services (CoreGraphics).
//!
//! No hace falta `NSApplication` ni un bucle de eventos: se pregunta al servidor de ventanas.
//! `NSWorkspace.frontmostApplication` se descarta porque, como `runningApplications`
//! (<https://developer.apple.com/documentation/appkit/nsworkspace/runningapplications>), solo
//! cambia «when the main run loop runs in a common mode», y la CLI no lo tiene.
//!
//! Fuentes (documentación de CoreGraphics, developer.apple.com):
//! - `CGWindowListCopyWindowInfo`
//!   (<https://developer.apple.com/documentation/coregraphics/cgwindowlistcopywindowinfo(_:_:)>):
//!   un array de `CFDictionary`, uno por ventana; `NULL` «from outside of a GUI security session
//!   or when no window server is running». Es una función `Copy`: el array es nuestro (regla de
//!   creación de Core Foundation, ver `cf.rs`).
//! - `kCGWindowListOptionOnScreenOnly`
//!   (<https://developer.apple.com/documentation/coregraphics/cgwindowlistoption/optiononscreenonly>):
//!   «Windows are returned in order from front to back»; con `relativeToWindow` =
//!   `kCGNullWindowID`. `kCGWindowListExcludeDesktopElements` quita el escritorio y sus iconos.
//!   Valores (`1 << 0`, `1 << 4`, `kCGNullWindowID` = 0) de la cabecera `CGWindow.h` del SDK.
//! - Claves «guaranteed to be available in a window's information dictionary»
//!   (<https://developer.apple.com/documentation/coregraphics/required-window-list-keys>):
//!   `kCGWindowLayer` (un `CFNumber` con la capa) y `kCGWindowOwnerPID` (un `CFNumber` con «the
//!   process ID of the application that owns the window»). Se enlazan como las constantes
//!   `CFString` del framework, sin copiar su texto.
//! - `CGWindowLevelForKey`
//!   (<https://developer.apple.com/documentation/coregraphics/cgwindowlevelforkey(_:)>) con
//!   `kCGNormalWindowLevelKey` (<https://developer.apple.com/documentation/coregraphics/cgwindowlevelkey>):
//!   la capa de las ventanas normales de las apps. El valor de la clave (4) y los tipos
//!   (`CGWindowLevelKey` y `CGWindowLevel` son `int32_t`, `CGWindowListOption` y `CGWindowID`
//!   son `uint32_t`) son de `CGWindowLevel.h` y `CGWindow.h` del SDK.
//!
//! Primer plano = la ventana de la capa normal que está más delante (lo que pide
//! [`crate::ProcessControl::foreground`]). Una app activa sin ventanas no cuenta.

#![allow(unsafe_code)]

use super::cf::{self, CFTypeRef, Owned};
use crate::apple;

type CGWindowListOption = u32;
type CGWindowID = u32;
type CGWindowLevelKey = i32;
type CGWindowLevel = i32;

const ON_SCREEN_ONLY: CGWindowListOption = 1 << 0;
const EXCLUDE_DESKTOP_ELEMENTS: CGWindowListOption = 1 << 4;
const NULL_WINDOW_ID: CGWindowID = 0;
const NORMAL_WINDOW_LEVEL_KEY: CGWindowLevelKey = 4;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGWindowLayer: CFTypeRef;
    static kCGWindowOwnerPID: CFTypeRef;
    fn CGWindowListCopyWindowInfo(option: CGWindowListOption, relative: CGWindowID) -> CFTypeRef;
    fn CGWindowLevelForKey(key: CGWindowLevelKey) -> CGWindowLevel;
}

/// PID del dueño de la ventana en primer plano; `None` si no hay ninguna o no hay sesión
/// gráfica (servidor de ventanas).
pub(super) fn front_pid() -> Option<u32> {
    // SAFETY: solo recibe enteros; el resultado es de una función `Copy`, así que es nuestro.
    let list = unsafe {
        Owned::new(CGWindowListCopyWindowInfo(
            ON_SCREEN_ONLY | EXCLUDE_DESKTOP_ELEMENTS,
            NULL_WINDOW_ID,
        ))
    }?;
    // SAFETY: solo recibe un entero.
    let normal = unsafe { CGWindowLevelForKey(NORMAL_WINDOW_LEVEL_KEY) };
    // SAFETY: las constantes del framework son `CFString` que viven lo que el proceso.
    let (layer_key, pid_key) = unsafe { (kCGWindowLayer, kCGWindowOwnerPID) };
    // SAFETY: `list` es un `CFArray` vivo hasta el final de la función.
    let windows = unsafe { cf::items(list.get()) };
    let fields = windows.into_iter().map(|window| {
        // SAFETY: cada elemento es un `CFDictionary` del array, vivo mientras viva `list`; los
        // valores que se obtienen (regla de obtención) solo se leen aquí dentro.
        unsafe {
            (
                cf::number(cf::value_for(window, layer_key)),
                cf::number(cf::value_for(window, pid_key)),
            )
        }
    });
    apple::front_window_owner(fields, i64::from(normal))
}
