//! Dispositivos USB y PCI conectados, para avisar de [`crate::HardwareChange::Devices`].
//!
//! Se sondea en vez de usar `IOServiceAddMatchingNotification`
//! (<https://developer.apple.com/documentation/iokit/1514362-ioserviceaddmatchingnotification>):
//! sus avisos llegan por un `IONotificationPortRef` que, según `IONotificationPortCreate`
//! (<https://developer.apple.com/documentation/iokit/1514480-ionotificationportcreate>), da «a
//! CFRunLoopSource, or mach_port_t to be used to listen for events», y el hilo de la vigilancia
//! no tiene run loop. Ese hilo ya compara monitores y alimentación cada segundo, así que se
//! añade aquí la lista de dispositivos.
//!
//! Fuentes (IOKitLib, <https://developer.apple.com/documentation/iokit/iokitlib_h>):
//! - `IOServiceMatching`
//!   (<https://developer.apple.com/documentation/iokit/1514687-ioservicematching>): diccionario
//!   que casa con una clase «or any subclass».
//! - `IOServiceGetMatchingServices`
//!   (<https://developer.apple.com/documentation/iokit/1514494-ioservicegetmatchingservices>):
//!   consume siempre una referencia del diccionario; el iterador lo suelta el que llama.
//! - Puerto principal: `kIOMasterPortDefault`
//!   (<https://developer.apple.com/documentation/iokit/kiomasterportdefault>), «the NULL
//!   argument indicates "use the default"»; se pasa 0 (vale también antes de macOS 12, donde
//!   no existe `kIOMainPortDefault`).
//! - `IOIteratorNext` (<https://developer.apple.com/documentation/iokit/1514741-ioiteratornext>):
//!   0 al terminar; cada objeto lo suelta el que llama con `IOObjectRelease`
//!   (<https://developer.apple.com/documentation/iokit/1514627-ioobjectrelease>).
//! - `IORegistryEntryGetRegistryEntryID`
//!   (<https://developer.apple.com/documentation/iokit/1514719-ioregistryentrygetregistryentryi>):
//!   id «global to all tasks», válido hasta reiniciar. Un dispositivo que se quita y se vuelve a
//!   conectar recibe otra entrada, así que el conjunto de ids cambia.
//! - Clases: `IOUSBHostDevice`
//!   (<https://developer.apple.com/documentation/usbdriverkit/iousbhostdevice>, «a USB device
//!   connected to the user's Mac») e `IOPCIDevice`
//!   (<https://developer.apple.com/documentation/kernel/iopcidevice>, «An IOService class
//!   representing a PCI device»).

#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::ffi::{CStr, c_char, c_void};

type MachPort = u32;
type IoObject = MachPort;
type KernReturn = i32;

const KERN_SUCCESS: KernReturn = 0;
/// `kIOMasterPortDefault`: 0 es «use the default».
const DEFAULT_PORT: MachPort = 0;

/// Clases que se vigilan.
const CLASSES: [&CStr; 2] = [c"IOUSBHostDevice", c"IOPCIDevice"];

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(
        main_port: MachPort,
        matching: *mut c_void,
        existing: *mut IoObject,
    ) -> KernReturn;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IORegistryEntryGetRegistryEntryID(entry: IoObject, id: *mut u64) -> KernReturn;
    fn IOObjectRelease(object: IoObject) -> KernReturn;
}

/// Ids del registro de cada dispositivo USB y PCI. Vacío si IOKit falla.
pub(super) fn devices() -> BTreeSet<u64> {
    CLASSES.into_iter().flat_map(of_class).collect()
}

/// Ids del registro de los servicios de `class` (y sus subclases).
fn of_class(class: &CStr) -> Vec<u64> {
    // SAFETY: `class` es una cadena C válida; el diccionario devuelto lo consume
    // `IOServiceGetMatchingServices` (también si falla), así que no se suelta aquí.
    let matching = unsafe { IOServiceMatching(class.as_ptr()) };
    if matching.is_null() {
        return vec![];
    }
    let mut iterator: IoObject = 0;
    // SAFETY: `matching` es un diccionario válido e `iterator` una variable local viva.
    let r = unsafe { IOServiceGetMatchingServices(DEFAULT_PORT, matching, &mut iterator) };
    if r != KERN_SUCCESS || iterator == 0 {
        return vec![];
    }
    let mut ids = vec![];
    loop {
        // SAFETY: `iterator` es el que devolvió IOKit y sigue sin soltar.
        let entry = unsafe { IOIteratorNext(iterator) };
        if entry == 0 {
            break;
        }
        let mut id = 0u64;
        // SAFETY: `entry` es un objeto vivo del iterador e `id` una variable local; después se
        // suelta una sola vez, como pide `IOIteratorNext`.
        unsafe {
            if IORegistryEntryGetRegistryEntryID(entry, &mut id) == KERN_SUCCESS {
                ids.push(id);
            }
            IOObjectRelease(entry);
        }
    }
    // SAFETY: el iterador es nuestro y no se usa más.
    unsafe { IOObjectRelease(iterator) };
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_is_stable_without_changes() {
        assert_eq!(devices(), devices());
    }
}
