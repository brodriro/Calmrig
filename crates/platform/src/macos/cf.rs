//! Lo mínimo de Core Foundation para leer lo que devuelven IOKit, CoreGraphics y Metal.
//!
//! Fuentes (documentación de Core Foundation, developer.apple.com):
//! - Propiedad: «Memory Management Programming Guide for Core Foundation», regla de creación
//!   (lo que devuelve una función con `Create` o `Copy` en el nombre es del que llama y se suelta
//!   con `CFRelease`) y regla de obtención (lo de `Get` no se suelta),
//!   <https://developer.apple.com/library/archive/documentation/CoreFoundation/Conceptual/CFMemoryMgmt/Concepts/Ownership.html>.
//! - `CFArrayGetCount`/`CFArrayGetValueAtIndex`, `CFDictionaryGetValue`, `CFGetTypeID`,
//!   `CFStringGetTypeID`, `CFStringCreateWithCString`, `CFStringGetLength`,
//!   `CFStringGetMaximumSizeForEncoding`, `CFStringGetCString` y `CFNumberGetValue`:
//!   <https://developer.apple.com/documentation/corefoundation>.
//! - `kCFStringEncodingUTF8` = 0x08000100 y `kCFNumberSInt64Type` = 4 (`CFString.h` y
//!   `CFNumber.h`; `CFStringBuiltInEncodings.UTF8` y `CFNumberType.sInt64Type` en la
//!   documentación).

#![allow(unsafe_code)]

use std::ffi::{CString, c_char, c_void};

pub(super) type CFTypeRef = *const c_void;
type CFIndex = isize;
type CFTypeID = usize;

const UTF8: u32 = 0x0800_0100;
const SINT64: CFIndex = 4;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: CFIndex) -> CFTypeRef;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFStringCreateWithCString(alloc: CFTypeRef, text: *const c_char, encoding: u32)
    -> CFTypeRef;
    fn CFStringGetLength(string: CFTypeRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(
        string: CFTypeRef,
        buffer: *mut c_char,
        size: CFIndex,
        encoding: u32,
    ) -> u8;
    fn CFNumberGetValue(number: CFTypeRef, kind: CFIndex, value: *mut c_void) -> u8;
}

/// Objeto de Core Foundation que es nuestro (regla de creación): se suelta al salir.
pub(super) struct Owned(CFTypeRef);

impl Owned {
    /// Toma la propiedad de lo que devolvió una función `Copy`/`Create`; `None` si es nulo.
    ///
    /// # Safety
    /// `object` es nulo o un objeto de Core Foundation que el que llama tiene que soltar.
    pub(super) unsafe fn new(object: CFTypeRef) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }

    pub(super) fn get(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `self.0` no es nulo y es nuestro (`Owned::new`); se suelta una sola vez.
        unsafe { CFRelease(self.0) }
    }
}

/// `CFString` nueva con `text`; `None` si tiene un NUL dentro o Core Foundation falla.
pub(super) fn string_ref(text: &str) -> Option<Owned> {
    let c = CString::new(text).ok()?;
    // SAFETY: `c` es una cadena C válida durante la llamada; el resultado es de creación
    // (`Create`), así que es nuestro.
    unsafe {
        Owned::new(CFStringCreateWithCString(
            std::ptr::null(),
            c.as_ptr(),
            UTF8,
        ))
    }
}

/// Texto de un `CFString` (o de un `NSString`, que es el mismo tipo: «toll-free bridged»);
/// `None` si `object` es nulo o no es una cadena.
///
/// # Safety
/// `object` es nulo o un objeto de Core Foundation vivo durante la llamada.
pub(super) unsafe fn string(object: CFTypeRef) -> Option<String> {
    // SAFETY: `object` no es nulo y es un objeto de Core Foundation (contrato de la función).
    if object.is_null() || unsafe { CFGetTypeID(object) != CFStringGetTypeID() } {
        return None;
    }
    // SAFETY: `object` es un `CFString`.
    let length = unsafe { CFStringGetLength(object) };
    // SAFETY: solo calcula un tamaño.
    let max = unsafe { CFStringGetMaximumSizeForEncoding(length, UTF8) };
    let size = usize::try_from(max).ok()?.checked_add(1)?;
    let mut buffer = vec![0u8; size];
    // SAFETY: `buffer` tiene `size` bytes escribibles y se pasa ese tamaño.
    let ok =
        unsafe { CFStringGetCString(object, buffer.as_mut_ptr().cast(), size as CFIndex, UTF8) };
    if ok == 0 {
        return None;
    }
    let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    buffer.truncate(end);
    String::from_utf8(buffer).ok()
}

/// Entero de un `CFNumber`; `None` si `object` es nulo, no es un número o no cabe en `i64`.
///
/// # Safety
/// `object` es nulo o un objeto de Core Foundation vivo durante la llamada.
pub(super) unsafe fn number(object: CFTypeRef) -> Option<i64> {
    // SAFETY: igual que en `string`.
    if object.is_null() || unsafe { CFGetTypeID(object) != CFNumberGetTypeID() } {
        return None;
    }
    let mut value: i64 = 0;
    // SAFETY: `object` es un `CFNumber` y `value` tiene sitio para un `SInt64`.
    let exact = unsafe { CFNumberGetValue(object, SINT64, (&mut value as *mut i64).cast()) };
    (exact != 0).then_some(value)
}

/// Elementos de un `CFArray` (o `NSArray`), sin tomar su propiedad (regla de obtención): solo
/// valen mientras el array esté vivo. Vacío si `array` es nulo o no es un array.
///
/// # Safety
/// `array` es nulo o un objeto de Core Foundation vivo durante la llamada.
pub(super) unsafe fn items(array: CFTypeRef) -> Vec<CFTypeRef> {
    // SAFETY: igual que en `string`.
    if array.is_null() || unsafe { CFGetTypeID(array) != CFArrayGetTypeID() } {
        return vec![];
    }
    // SAFETY: `array` es un `CFArray`.
    let count = unsafe { CFArrayGetCount(array) };
    (0..count)
        // SAFETY: `i` está entre 0 y `count - 1`.
        .map(|i| unsafe { CFArrayGetValueAtIndex(array, i) })
        .collect()
}

/// Valor de `key` en un `CFDictionary`, sin tomar su propiedad; nulo si no está.
///
/// # Safety
/// `dict` es un `CFDictionary` vivo con claves `CFString`.
pub(super) unsafe fn value(dict: CFTypeRef, key: &str) -> CFTypeRef {
    let Some(key) = string_ref(key) else {
        return std::ptr::null();
    };
    // SAFETY: `key` es un `CFString` vivo durante la llamada; lo demás, el contrato de la
    // función.
    unsafe { value_for(dict, key.get()) }
}

/// Valor de la clave `key` (una constante `CFString` del framework) en un `CFDictionary`, sin
/// tomar su propiedad; nulo si `dict` es nulo o la clave no está.
///
/// # Safety
/// `dict` es nulo o un `CFDictionary` vivo, y `key` un `CFString` vivo durante la llamada.
pub(super) unsafe fn value_for(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef {
    if dict.is_null() || key.is_null() {
        return std::ptr::null();
    }
    // SAFETY: `dict` es un diccionario vivo y `key` un `CFString` vivo (contrato de la función).
    unsafe { CFDictionaryGetValue(dict, key) }
}
