//! Nombres de las sesiones ETW abiertas, para encontrar las de FrameRush que quedaron huérfanas
//! (su PresentMon o su helper murieron sin cerrarlas).
//!
//! `QueryAllTracesW` solo devuelve las sesiones que el llamante puede consultar: todas si está
//! elevado o en «Performance Log Users»
//! (<https://learn.microsoft.com/en-us/windows/win32/api/evntrace/nf-evntrace-queryalltracesw>).
#![allow(unsafe_code)]

use std::mem::size_of;
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Diagnostics::Etw::{EVENT_TRACE_PROPERTIES, QueryAllTracesW};

/// Espacio, en caracteres, para cada nombre: 1024 es el límite documentado del nombre del archivo
/// (`EVENT_TRACE_PROPERTIES`), y se reserva lo mismo para el de la sesión.
const NAME_LEN: usize = 1024;

/// Una entrada de `QueryAllTracesW`: las propiedades seguidas de sus dos nombres.
#[repr(C)]
struct Entry {
    properties: EVENT_TRACE_PROPERTIES,
    session: [u16; NAME_LEN],
    log_file: [u16; NAME_LEN],
}

impl Entry {
    fn new() -> Self {
        let mut properties = EVENT_TRACE_PROPERTIES::default();
        properties.Wnode.BufferSize = size_of::<Self>() as u32;
        properties.LoggerNameOffset = std::mem::offset_of!(Self, session) as u32;
        properties.LogFileNameOffset = std::mem::offset_of!(Self, log_file) as u32;
        Self {
            properties,
            session: [0; NAME_LEN],
            log_file: [0; NAME_LEN],
        }
    }
}

/// Los nombres de las sesiones que este proceso puede consultar; vacío si no se pueden leer.
pub(super) fn session_names() -> Vec<String> {
    let mut capacity = 64;
    // Pueden abrirse sesiones entre una llamada y la siguiente: unos pocos intentos bastan.
    for _ in 0..4 {
        let mut entries: Vec<Entry> = (0..capacity).map(|_| Entry::new()).collect();
        // Los punteros salen de la entrada entera: el sistema escribe también los nombres.
        let mut pointers: Vec<*mut EVENT_TRACE_PROPERTIES> = entries
            .iter_mut()
            .map(|e| std::ptr::from_mut(e).cast())
            .collect();
        let mut count = 0u32;
        // SAFETY: hay `pointers.len()` punteros a entradas vivas de `Wnode.BufferSize` bytes, con
        // las propiedades al principio y los nombres dentro; `count` es un local vivo.
        let status =
            unsafe { QueryAllTracesW(pointers.as_mut_ptr(), pointers.len() as u32, &mut count) };
        match status {
            ERROR_SUCCESS => {
                return entries
                    .iter()
                    .take(count as usize)
                    .map(|e| {
                        let len = e.session.iter().position(|c| *c == 0).unwrap_or(NAME_LEN);
                        String::from_utf16_lossy(&e.session[..len])
                    })
                    .collect();
            }
            ERROR_MORE_DATA => capacity = (count as usize).max(capacity) + 16,
            _ => break,
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_names_are_not_empty_strings() {
        // Sin elevar puede no verse ninguna; las que se ven tienen nombre.
        assert!(session_names().iter().all(|n| !n.is_empty()));
    }
}
