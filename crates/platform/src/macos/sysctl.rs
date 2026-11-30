//! Lectura de valores de `sysctl` por nombre.
//!
//! sysctlbyname(3) (página man de macOS; Apple,
//! <https://developer.apple.com/documentation/kernel/1387446-sysctlbyname>): con `oldp` nulo
//! devuelve en `oldlenp` el tamaño del valor; con un búfer, lo copia y deja en `oldlenp` los
//! bytes escritos. Las cadenas acaban en NUL. Los enteros se leen por su tamaño (4 u 8 bytes),
//! porque la documentación de cada clave no siempre dice el tipo.

#![allow(unsafe_code)]

use std::ffi::{CString, c_void};
use std::ptr;

/// Bytes del valor de `name`, o `None` si la clave no existe o falla.
fn raw(name: &str) -> Option<Vec<u8>> {
    let c = CString::new(name).ok()?;
    let mut size = 0usize;
    // SAFETY: `c` es una cadena C válida, `oldp` es nulo y `size` una variable local viva; no
    // se escribe ningún valor (newp nulo, newlen 0).
    let r =
        unsafe { libc::sysctlbyname(c.as_ptr(), ptr::null_mut(), &mut size, ptr::null_mut(), 0) };
    if r != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u8; size];
    // SAFETY: `buffer` tiene `size` bytes escribibles; el resto como arriba.
    let r = unsafe {
        libc::sysctlbyname(
            c.as_ptr(),
            buffer.as_mut_ptr().cast::<c_void>(),
            &mut size,
            ptr::null_mut(),
            0,
        )
    };
    if r != 0 {
        return None;
    }
    buffer.truncate(size);
    Some(buffer)
}

/// Cadena de `name`, sin el NUL final ni espacios; `None` si falta o queda vacía.
pub(super) fn string(name: &str) -> Option<String> {
    let bytes = raw(name)?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(&bytes[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Entero sin signo de `name` (4 u 8 bytes, en el orden del equipo).
pub(super) fn unsigned(name: &str) -> Option<u64> {
    let bytes = raw(name)?;
    match bytes.len() {
        4 => Some(u64::from(u32::from_ne_bytes(bytes.try_into().ok()?))),
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        _ => None,
    }
}

/// Como [`unsigned`], como `usize`.
pub(super) fn count(name: &str) -> Option<usize> {
    usize::try_from(unsigned(name)?).ok()
}
