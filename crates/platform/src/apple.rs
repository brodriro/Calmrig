//! Conversión pura de lo que dan las APIs de macOS a los tipos del inventario. Sin llamadas al
//! SO, así que se compila y se prueba también en los otros SO.
//!
//! Fuentes:
//! - Núcleos: Apple, «Determining system capabilities» (documentación de `sysctlbyname`,
//!   <https://developer.apple.com/documentation/kernel/1387446-sysctlbyname/determining_system_capabilities>):
//!   `hw.nperflevels` es «the number of types of general purpose processor cores», cada
//!   `hw.perflevelN.physicalcpu`/`logicalcpu` cuenta los núcleos activos de ese tipo y «Lower
//!   values of N indicate higher-performance core types».
//! - Hz: `CGDisplayModeGetRefreshRate`
//!   (<https://developer.apple.com/documentation/coregraphics/cgdisplaymode/refreshrate>) da un
//!   `double` y 0 en las pantallas «that may not use conventional video vertical and horizontal
//!   sweep».
//! - Alimentación: claves de `IOPSKeys.h` (IOKitUser de Apple,
//!   <https://github.com/apple-oss-distributions/IOKitUser/blob/main/ps.subproj/IOPSKeys.h>;
//!   resumen en <https://developer.apple.com/documentation/iokit/iopskeys_h/defines>).

use crate::{Battery, Core, CoreKind, GpuVendor, Mode};

/// Valor de `kIOPSTypeKey` («Type») de la batería interna: `kIOPSInternalBatteryType`.
pub(crate) const INTERNAL_BATTERY: &str = "InternalBattery";
/// `kIOPSBatteryPowerValue`: «Power source is currently using the internal battery».
pub(crate) const BATTERY_POWER: &str = "Battery Power";
/// `kIOPSACPowerValue`: conectada a corriente y sin gastar la batería.
pub(crate) const AC_POWER: &str = "AC Power";

/// Núcleos activos de un nivel de rendimiento (`hw.perflevelN.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PerfLevel {
    pub physical: usize,
    pub logical: usize,
}

/// Núcleos físicos a partir de los niveles de rendimiento. El nivel 0 es el de más
/// rendimiento ([`CoreKind::Performance`]) y los demás son de eficiencia.
///
/// macOS no dice qué número de CPU lógica es de cada núcleo ni deja fijar afinidad, así que
/// `logical` es solo la posición (0, 1, 2…) en ese orden y la topología solo se da si cada
/// núcleo tiene un único hilo (`logical == physical` en todos los niveles, sin SMT) y las
/// cuentas cuadran con `logical_cpus`. Si no, vacío: «no se pudo leer la topología».
/// Sin niveles (`hw.nperflevels` no existe, p. ej. en Intel), todo es de rendimiento si
/// `physical == logical`.
pub(crate) fn cores(levels: Option<&[PerfLevel]>, physical: usize, logical: usize) -> Vec<Core> {
    let fallback = [PerfLevel { physical, logical }];
    let levels = match levels {
        Some(l) if !l.is_empty() => l,
        _ => &fallback[..],
    };
    let single_thread = levels.iter().all(|l| l.physical == l.logical);
    let total: usize = levels.iter().map(|l| l.logical).sum();
    if !single_thread || total != logical || total == 0 {
        return vec![];
    }
    let mut next = 0;
    let mut cores = Vec::with_capacity(total);
    for (n, level) in levels.iter().enumerate() {
        let kind = if n == 0 {
            CoreKind::Performance
        } else {
            CoreKind::Efficiency
        };
        for _ in 0..level.physical {
            cores.push(Core {
                kind,
                logical: vec![next],
            });
            next += 1;
        }
    }
    cores
}

/// Hz enteros de `CGDisplayModeGetRefreshRate` (59,94 → 60). 0 si no tiene frecuencia
/// convencional o el valor no es un número válido, como hace Linux con un modo sin Hz.
pub(crate) fn hz(rate: f64) -> u32 {
    if rate.is_finite() && rate > 0.0 && rate < f64::from(u32::MAX) {
        rate.round() as u32
    } else {
        0
    }
}

/// Modos en el orden del SO, sin repetir (varios modos de CoreGraphics pueden dar la misma
/// resolución y Hz) y con el actual aunque la lista no lo traiga.
pub(crate) fn modes(listed: impl IntoIterator<Item = Mode>, current: Mode) -> Vec<Mode> {
    let mut out: Vec<Mode> = vec![];
    for mode in listed {
        if !out.contains(&mode) {
            out.push(mode);
        }
    }
    if !out.contains(&current) {
        out.push(current);
    }
    out
}

/// Batería a partir de las fuentes de `IOPSCopyPowerSourcesList`: `(Type, Power Source State)`.
/// `None` si no hay batería interna o ninguna dice de dónde toma la corriente.
pub(crate) fn battery(sources: &[(Option<String>, Option<String>)]) -> Option<Battery> {
    let states: Vec<Option<&str>> = sources
        .iter()
        .filter(|(kind, _)| kind.as_deref() == Some(INTERNAL_BATTERY))
        .map(|(_, state)| state.as_deref())
        .collect();
    if states.contains(&Some(BATTERY_POWER)) {
        Some(Battery { discharging: true })
    } else if states.contains(&Some(AC_POWER)) {
        Some(Battery { discharging: false })
    } else {
        None
    }
}

/// Fabricante por el nombre que da Metal (`MTLDevice.name`). Metal no da el id PCI, así que
/// solo se reconoce si el nombre empieza por el fabricante; si no, [`GpuVendor::Other`].
pub(crate) fn gpu_vendor(name: &str) -> GpuVendor {
    let name = name.trim_start().to_ascii_lowercase();
    if name.starts_with("apple") {
        GpuVendor::Apple
    } else if name.starts_with("amd") {
        GpuVendor::Amd
    } else if name.starts_with("intel") {
        GpuVendor::Intel
    } else if name.starts_with("nvidia") {
        GpuVendor::Nvidia
    } else {
        GpuVendor::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(cores: &[Core]) -> Vec<(CoreKind, Vec<usize>)> {
        cores.iter().map(|c| (c.kind, c.logical.clone())).collect()
    }

    #[test]
    fn performance_levels_become_p_and_e_cores() {
        // 4 P + 4 E, sin SMT.
        let levels = [
            PerfLevel {
                physical: 4,
                logical: 4,
            },
            PerfLevel {
                physical: 4,
                logical: 4,
            },
        ];
        let c = cores(Some(&levels), 8, 8);
        assert_eq!(c.len(), 8);
        assert!(c[..4].iter().all(|c| c.kind == CoreKind::Performance));
        assert!(c[4..].iter().all(|c| c.kind == CoreKind::Efficiency));
        assert_eq!(c[7].logical, [7]);

        // Un solo nivel: todos de rendimiento.
        let one = [PerfLevel {
            physical: 2,
            logical: 2,
        }];
        assert_eq!(
            kinds(&cores(Some(&one), 2, 2)),
            [
                (CoreKind::Performance, vec![0]),
                (CoreKind::Performance, vec![1])
            ]
        );
    }

    #[test]
    fn unknown_topology_stays_empty() {
        // SMT (Intel con Hyper-Threading): no se sabe qué hilos van juntos.
        assert!(cores(None, 4, 8).is_empty());
        // Las cuentas de los niveles no cuadran con las CPU lógicas.
        let levels = [PerfLevel {
            physical: 4,
            logical: 4,
        }];
        assert!(cores(Some(&levels), 4, 6).is_empty());
        assert!(cores(None, 0, 0).is_empty());
        // Sin niveles y sin SMT.
        assert_eq!(cores(Some(&[]), 4, 4).len(), 4);
    }

    #[test]
    fn refresh_rate_is_rounded_and_zero_when_unknown() {
        assert_eq!(hz(59.94), 60);
        assert_eq!(hz(119.88), 120);
        assert_eq!(hz(144.0), 144);
        assert_eq!(hz(0.0), 0);
        assert_eq!(hz(-1.0), 0);
        assert_eq!(hz(f64::NAN), 0);
        assert_eq!(hz(f64::INFINITY), 0);
    }

    #[test]
    fn modes_are_deduplicated_and_include_the_current_one() {
        let m = |width, height, hz| Mode { width, height, hz };
        let listed = [m(1920, 1080, 60), m(1920, 1080, 60), m(1280, 720, 60)];
        assert_eq!(
            modes(listed, m(1920, 1080, 60)),
            [m(1920, 1080, 60), m(1280, 720, 60)]
        );
        assert_eq!(
            modes([m(1280, 720, 60)], m(2880, 1800, 120)),
            [m(1280, 720, 60), m(2880, 1800, 120)]
        );
    }

    #[test]
    fn battery_comes_from_the_internal_source() {
        let s = |t: &str, st: &str| (Some(t.to_owned()), Some(st.to_owned()));
        assert_eq!(battery(&[]), None);
        // Un SAI no es la batería del equipo.
        assert_eq!(battery(&[s("UPS", BATTERY_POWER)]), None);
        assert_eq!(
            battery(&[s(INTERNAL_BATTERY, BATTERY_POWER)]),
            Some(Battery { discharging: true })
        );
        assert_eq!(
            battery(&[s(INTERNAL_BATTERY, AC_POWER)]),
            Some(Battery { discharging: false })
        );
        assert_eq!(battery(&[s(INTERNAL_BATTERY, "Off Line")]), None);
        assert_eq!(battery(&[(Some(INTERNAL_BATTERY.into()), None)]), None);
    }

    #[test]
    fn gpu_vendor_from_the_metal_name() {
        assert_eq!(gpu_vendor("Apple M1 Pro"), GpuVendor::Apple);
        assert_eq!(gpu_vendor("AMD Radeon Pro 5500M"), GpuVendor::Amd);
        assert_eq!(gpu_vendor("Intel(R) UHD Graphics 630"), GpuVendor::Intel);
        assert_eq!(gpu_vendor("NVIDIA GeForce GT 750M"), GpuVendor::Nvidia);
        assert_eq!(gpu_vendor("Otra"), GpuVendor::Other);
    }
}
