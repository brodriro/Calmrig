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

/// Un `CGDisplayMode`: tamaño en píxeles y Hz ([`Mode`]) y tamaño en puntos
/// (`CGDisplayModeGetWidth`/`GetHeight`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CgMode {
    pub mode: Mode,
    pub points: (usize, usize),
}

/// Posición del primer modo de `listed` con la resolución de `current` y `hz`. La resolución
/// tiene que coincidir en píxeles y en puntos: un modo HiDPI y uno normal pueden tener los
/// mismos píxeles y verse a distinta escala, y aquí solo se cambia la frecuencia.
pub(crate) fn same_resolution_at(listed: &[CgMode], current: CgMode, hz: u32) -> Option<usize> {
    listed.iter().position(|m| {
        m.mode.width == current.mode.width
            && m.mode.height == current.mode.height
            && m.points == current.points
            && m.mode.hz == hz
    })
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

/// Portátil por las fuentes de `IOPSCopyPowerSourcesList` (solo su `Type`): `Some(true)` si hay
/// una batería interna (`kIOPSInternalBatteryType`). Apple no tiene una API de formato del
/// equipo; que la batería interna marque un portátil es una decisión del usuario (2026-11-30,
/// V48). Sin batería interna queda `None`: una lista vacía no distingue un sobremesa de un
/// fallo de IOKit.
pub(crate) fn laptop(kinds: &[Option<String>]) -> Option<bool> {
    kinds
        .iter()
        .any(|kind| kind.as_deref() == Some(INTERNAL_BATTERY))
        .then_some(true)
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

/// PID del dueño de la ventana en primer plano: la primera de la capa `normal` en una lista de
/// ventanas ordenada de delante a atrás, dada como `(kCGWindowLayer, kCGWindowOwnerPID)`. Las
/// capas por encima (menús, Dock, barra de estado) no son la ventana de una app. `None` si no
/// hay ninguna, o si a la primera le falta el PID o no es válido.
pub(crate) fn front_window_owner(
    windows: impl IntoIterator<Item = (Option<i64>, Option<i64>)>,
    normal: i64,
) -> Option<u32> {
    let (_, pid) = windows
        .into_iter()
        .find(|(layer, _)| *layer == Some(normal))?;
    pid.and_then(|p| u32::try_from(p).ok()).filter(|p| *p > 0)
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
    fn the_rate_is_changed_only_at_the_same_resolution_and_scale() {
        let m = |width, height, hz, points| CgMode {
            mode: Mode { width, height, hz },
            points,
        };
        let current = m(2880, 1800, 60, (1440, 900));
        let listed = [
            m(2880, 1800, 120, (2880, 1800)), // mismos píxeles, otra escala
            m(1920, 1080, 120, (1920, 1080)),
            m(2880, 1800, 60, (1440, 900)),
            m(2880, 1800, 120, (1440, 900)),
        ];
        assert_eq!(same_resolution_at(&listed, current, 120), Some(3));
        assert_eq!(same_resolution_at(&listed, current, 60), Some(2));
        assert_eq!(same_resolution_at(&listed, current, 144), None);
        assert_eq!(same_resolution_at(&[], current, 60), None);
    }

    #[test]
    fn laptop_only_with_an_internal_battery() {
        let k = |t: &str| Some(t.to_owned());
        assert_eq!(laptop(&[]), None);
        assert_eq!(laptop(&[k("UPS")]), None);
        assert_eq!(laptop(&[None, k(INTERNAL_BATTERY)]), Some(true));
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

    #[test]
    fn the_front_window_is_the_first_one_in_the_normal_layer() {
        // Barra de menús (24) y Dock (20) delante; después la app y otra detrás.
        let windows = [
            (Some(24), Some(90)),
            (Some(20), Some(91)),
            (Some(0), Some(500)),
            (Some(0), Some(600)),
        ];
        assert_eq!(front_window_owner(windows, 0), Some(500));
        assert_eq!(front_window_owner(windows, 20), Some(91));
        assert_eq!(front_window_owner([], 0), None);
        assert_eq!(front_window_owner([(Some(24), Some(90))], 0), None);
        // Sin capa no se sabe si es la de una app: no cuenta.
        assert_eq!(
            front_window_owner([(None, Some(7)), (Some(0), Some(8))], 0),
            Some(8)
        );
        // La primera de la capa decide, aunque le falte el PID o no valga.
        assert_eq!(
            front_window_owner([(Some(0), None), (Some(0), Some(8))], 0),
            None
        );
        assert_eq!(front_window_owner([(Some(0), Some(0))], 0), None);
        assert_eq!(front_window_owner([(Some(0), Some(-1))], 0), None);
    }
}
