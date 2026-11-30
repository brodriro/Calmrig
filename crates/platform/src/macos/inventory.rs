//! Inventario del equipo en macOS: CPU, memoria, GPU y batería.
//!
//! Fuentes:
//! - CPU y memoria por `sysctlbyname` (ver [`super::sysctl`]). `hw.logicalcpu`,
//!   `hw.physicalcpu`, `hw.nperflevels`, `hw.perflevelN.physicalcpu`/`logicalcpu` y `hw.memsize`
//!   («The size in bytes of dynamic RAM») según Apple, «Determining system capabilities»,
//!   <https://developer.apple.com/documentation/kernel/1387446-sysctlbyname/determining_system_capabilities>.
//!   El modelo, `machdep.cpu.brand_string`, no está en esa página: lo define el kernel de Apple
//!   (xnu, `bsd/dev/arm64/sysctl.c` y `bsd/dev/i386/sysctl.c`,
//!   <https://github.com/apple-oss-distributions/xnu>); si falta, el modelo queda vacío.
//! - Versión del SO: `sysinfo::System::os_version` («for MacOS this will return 15.1 rather
//!   than the kernel version»).
//! - GPU con Metal: `MTLCopyAllDevices`
//!   (<https://developer.apple.com/documentation/metal/mtlcopyalldevices()>, «Returns an array
//!   of all the Metal device instances in the system»; lleva `Copy` en el nombre, así que el
//!   array se suelta), y de cada `MTLDevice` sus propiedades `name` y `registryID`
//!   (<https://developer.apple.com/documentation/metal/mtldevice>). `NSArray` y `NSString` son
//!   «toll-free bridged» con `CFArray` y `CFString`, así que se leen con Core Foundation. Metal
//!   no da el id PCI ni la VRAM dedicada: quedan en `None`.
//! - Batería con IOKit (`IOPowerSources.h`,
//!   <https://developer.apple.com/documentation/iokit/iopowersources_h>):
//!   `IOPSCopyPowerSourcesInfo` y `IOPSCopyPowerSourcesList` (de creación: «it is the caller's
//!   responsibility to CFRelease() anything returned by a "Copy" function») e
//!   `IOPSGetPowerSourceDescription` (de obtención). Las claves, en [`crate::apple`].
//!
//! Lo que es de Windows (VBS, ESS, HAGS, Defender, Security Center) no existe aquí. El
//! fabricante y si es portátil aún no se leen.

#![allow(unsafe_code)]

use super::cf::{self, CFTypeRef, Owned};
use super::sysctl;
use crate::apple::{self, PerfLevel};
use crate::{Battery, Cpu, Gpu};
use std::ffi::{CStr, c_char, c_void};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
    fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFTypeRef;
    fn IOPSGetPowerSourceDescription(blob: CFTypeRef, source: CFTypeRef) -> CFTypeRef;
}

#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCopyAllDevices() -> CFTypeRef;
}

// Runtime de Objective-C (`sel_registerName` y `objc_msgSend`, este declarado sin prototipo,
// `void objc_msgSend()`, en <https://developer.apple.com/documentation/objectivec/objc_msgsend>).
// Se llama convertido al prototipo exacto del método, como en la cabecera `objc/message.h`.
#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

/// CPU con su modelo y, si se puede saber, sus núcleos de rendimiento y eficiencia.
pub(super) fn cpu() -> Option<Cpu> {
    let logical = sysctl::count("hw.logicalcpu")?;
    let physical = sysctl::count("hw.physicalcpu").unwrap_or(0);
    let cores = match sysctl::count("hw.nperflevels") {
        Some(n) => (0..n)
            .map(|level| {
                Some(PerfLevel {
                    physical: sysctl::count(&format!("hw.perflevel{level}.physicalcpu"))?,
                    logical: sysctl::count(&format!("hw.perflevel{level}.logicalcpu"))?,
                })
            })
            .collect::<Option<Vec<_>>>()
            .map(|levels| apple::cores(Some(&levels), physical, logical))
            .unwrap_or_default(),
        None => apple::cores(None, physical, logical),
    };
    Some(Cpu {
        model: sysctl::string("machdep.cpu.brand_string").unwrap_or_default(),
        cores,
        logical_cpus: logical,
        tjmax_c: None,
    })
}

/// `hw.memsize`; `None` si falta o es 0.
pub(super) fn total_memory() -> Option<u64> {
    sysctl::unsigned("hw.memsize").filter(|&b| b > 0)
}

/// Versión de macOS («15.1»).
pub(super) fn os_version() -> Option<String> {
    sysinfo::System::os_version().filter(|v| !v.is_empty())
}

/// Selector de Objective-C por nombre.
fn selector(name: &CStr) -> *const c_void {
    // SAFETY: `name` es una cadena C válida; registrar un selector no tiene más efectos.
    unsafe { sel_registerName(name.as_ptr()) }
}

/// GPU que ve Metal, en su orden.
pub(super) fn gpus() -> Vec<Gpu> {
    type GetObject = unsafe extern "C" fn(CFTypeRef, *const c_void) -> CFTypeRef;
    type GetU64 = unsafe extern "C" fn(CFTypeRef, *const c_void) -> u64;
    // SAFETY: `objc_msgSend` se llama con el prototipo del método al que se envía: `name`
    // devuelve un objeto y `registryID` un `uint64_t`, ambos sin argumentos.
    let (get_object, get_u64): (GetObject, GetU64) = unsafe {
        let send = objc_msgSend as unsafe extern "C" fn();
        (
            std::mem::transmute::<unsafe extern "C" fn(), GetObject>(send),
            std::mem::transmute::<unsafe extern "C" fn(), GetU64>(send),
        )
    };
    let (name, registry_id) = (selector(c"name"), selector(c"registryID"));
    // SAFETY: el array viene de una función `Copy`, así que es nuestro.
    let Some(devices) = (unsafe { Owned::new(MTLCopyAllDevices()) }) else {
        return vec![];
    };
    // SAFETY: `devices` es un `NSArray` (un `CFArray`) vivo mientras se recorre.
    unsafe { cf::items(devices.get()) }
        .into_iter()
        .filter_map(|device| {
            // SAFETY: `device` es un `id<MTLDevice>` vivo mientras lo esté `devices`, y
            // `name` y `registryID` son propiedades de solo lectura de `MTLDevice`. El
            // `NSString` de `name` no es nuestro (regla de obtención).
            let (label, id) = unsafe {
                (
                    cf::string(get_object(device, name))?,
                    get_u64(device, registry_id),
                )
            };
            Some(Gpu {
                id: format!("{id:#x}"),
                vendor: apple::gpu_vendor(&label),
                name: label,
                dedicated_vram_bytes: None,
                slowdown_c: None,
                pci: None,
            })
        })
        .collect()
}

/// Cada fuente de alimentación como `(Type, Power Source State, Current Capacity)`. Vacío si
/// no hay ninguna o IOKit falla.
pub(super) fn power_sources() -> Vec<(Option<String>, Option<String>, Option<i64>)> {
    // SAFETY: `IOPSCopyPowerSourcesInfo` no recibe argumentos y lo que devuelve es nuestro.
    let Some(blob) = (unsafe { Owned::new(IOPSCopyPowerSourcesInfo()) }) else {
        return vec![];
    };
    // SAFETY: `blob` es el que pide la función y el array devuelto es nuestro.
    let Some(list) = (unsafe { Owned::new(IOPSCopyPowerSourcesList(blob.get())) }) else {
        return vec![];
    };
    // SAFETY: `list` es un `CFArray` vivo mientras se recorre.
    unsafe { cf::items(list.get()) }
        .into_iter()
        .map(|source| {
            // SAFETY: `blob` y `source` están vivos; la descripción no es nuestra y vale
            // mientras lo esté `blob`.
            let description = unsafe { IOPSGetPowerSourceDescription(blob.get(), source) };
            // SAFETY: `description` es nulo o un `CFDictionary` con claves `CFString`.
            unsafe {
                if description.is_null() {
                    return (None, None, None);
                }
                (
                    cf::string(cf::value(description, "Type")),
                    cf::string(cf::value(description, "Power Source State")),
                    cf::number(cf::value(description, "Current Capacity")),
                )
            }
        })
        .collect()
}

/// Batería interna; `None` si no hay o no dice de dónde toma la corriente.
/// Portátil si IOPowerSources da una batería interna (V48); si no, `None`.
pub(super) fn laptop() -> Option<bool> {
    let kinds: Vec<_> = power_sources()
        .into_iter()
        .map(|(kind, _, _)| kind)
        .collect();
    apple::laptop(&kinds)
}

pub(super) fn battery() -> Option<Battery> {
    let sources: Vec<_> = power_sources()
        .into_iter()
        .map(|(kind, state, _)| (kind, state))
        .collect();
    apple::battery(&sources)
}
