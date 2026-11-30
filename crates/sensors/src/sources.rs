//! Qué fuentes de sensores tiene el equipo. El orden es el de preferencia: NVML (y hwmon en
//! Linux), después el EC de los portátiles gaming de Acer en Windows, el driver PawnIO para la
//! temperatura de la CPU si nada la da, los ventiladores de la placa por el Super I/O (PawnIO) si
//! nada los da y, como último recurso y solo si nada da ventiladores, el tacómetro de la GPU por
//! NVAPI. En Windows se añade al
//! final la frecuencia efectiva de la CPU por PDH (sin admin).

use crate::{Kind, NvidiaGpus, SensorProvider};
#[cfg(windows)]
use crate::{Label, Reading, Sensor};

/// Nombre de la fuente del EC de Acer.
#[cfg(windows)]
const ACER_EC: &str = "EC Acer";
/// Nombre de la fuente del driver PawnIO.
#[cfg(windows)]
const PAWNIO: &str = "PawnIO";
/// Nombre de la fuente de los ventiladores de la placa (Super I/O con PawnIO).
#[cfg(windows)]
const SUPER_IO: &str = "Super I/O";

/// Proveedores del equipo y nombres de todas las fuentes consultadas, encontraran algo o no
/// (para explicar en la UI por qué falta un sensor).
pub struct Sources {
    pub providers: Vec<Box<dyn SensorProvider>>,
    pub checked: Vec<&'static str>,
    /// Fuentes que el equipo tiene pero que solo se leen con admin (con el helper elevado).
    pub needs_admin: Vec<&'static str>,
}

impl std::fmt::Debug for Sources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sources")
            .field("providers", &self.providers.len())
            .field("checked", &self.checked)
            .field("needs_admin", &self.needs_admin)
            .finish()
    }
}

/// Abre las fuentes del equipo. Las que no están (sin GPU NVIDIA, por ejemplo) se saltan.
pub fn detect() -> Sources {
    #[cfg(windows)]
    return detect_with(framerush_platform::WindowsPlatform::new());
    #[cfg(not(windows))]
    detect_with()
}

/// Como [`detect`], pero las fuentes que piden admin se leen a través de `helper`.
#[cfg(windows)]
pub fn detect_elevated(helper: framerush_platform::Helper) -> Sources {
    detect_with(framerush_platform::WindowsPlatform::with_helper(helper))
}

fn detect_with(#[cfg(windows)] platform: framerush_platform::WindowsPlatform) -> Sources {
    let mut providers: Vec<Box<dyn SensorProvider>> = vec![];
    // En macOS no hay más fuentes que añadir después de NVML.
    #[cfg_attr(target_os = "macos", allow(unused_mut))]
    let mut checked = vec!["NVML"];
    if let Ok(gpus) = NvidiaGpus::open() {
        providers.push(Box::new(gpus));
    }
    #[cfg(target_os = "linux")]
    {
        checked.push("hwmon");
        providers.push(Box::new(crate::Hwmon::new()));
    }
    // Las fuentes que solo se leen con admin; de momento solo las hay en Windows.
    #[cfg(not(windows))]
    let needs_admin = vec![];
    #[cfg(windows)]
    let needs_admin = {
        use framerush_platform::PlatformError::AccessDenied;
        let mut needs_admin = vec![];
        checked.push(ACER_EC);
        let has_gpu_temperature = has(&mut providers, Kind::GpuTemperature);
        match AcerEc::open(platform.clone(), !has_gpu_temperature) {
            Ok(Some(ec)) => providers.push(Box::new(ec)),
            Err(AccessDenied(_)) => needs_admin.push(ACER_EC),
            // Sin la interfaz (no es un Acer gaming) o sin esos sensores: nada que leer.
            Ok(None) | Err(_) => {}
        }
        if !has(&mut providers, Kind::CpuTemperature) {
            checked.push(PAWNIO);
            match platform.pawnio_cpu_temperature() {
                Ok(_) => providers.push(Box::new(PawnIoCpu {
                    platform: platform.clone(),
                })),
                Err(AccessDenied(_)) => needs_admin.push(PAWNIO),
                // Sin el driver, sin los módulos o con una CPU que no admiten.
                Err(_) => {}
            }
        }
        if !has(&mut providers, Kind::Fan) {
            checked.push(SUPER_IO);
            match platform.pawnio_board_fans() {
                Ok(fans) => providers.push(Box::new(BoardFans {
                    platform,
                    inputs: fans.fans.iter().map(|(n, _)| *n).collect(),
                })),
                Err(AccessDenied(_)) => needs_admin.push(SUPER_IO),
                // Sin el driver, sin `LpcIO.bin` o sin un Nuvoton admitido.
                Err(_) => {}
            }
        }
        needs_admin
    };
    let has_fans = has(&mut providers, Kind::Fan);
    #[cfg(windows)]
    if !has_fans {
        checked.push("NVAPI");
        if let Some(tach) = GpuTach::open() {
            providers.push(Box::new(tach));
        }
    }
    #[cfg(not(windows))]
    let _ = has_fans;
    // Después de `has`: su primera lectura espera a tener dos muestras (1 s).
    #[cfg(windows)]
    {
        checked.push(crate::cpu_frequency::SOURCE);
        if let Some(freq) = crate::cpu_frequency::CpuFrequency::open() {
            providers.push(Box::new(freq));
        }
    }
    Sources {
        providers,
        checked,
        needs_admin,
    }
}

/// Algún proveedor da un sensor de `kind`, con lectura o sin ella.
fn has(providers: &mut [Box<dyn SensorProvider>], kind: Kind) -> bool {
    providers
        .iter_mut()
        .flat_map(|p| p.read())
        .any(|s| s.kind == kind)
}

/// EC de los portátiles gaming de Acer: temperatura de la CPU y RPM medidas de los
/// ventiladores de CPU y GPU. La temperatura de la GPU solo entra si no la da otra fuente.
#[cfg(windows)]
struct AcerEc {
    platform: framerush_platform::WindowsPlatform,
    sensors: Vec<framerush_platform::AcerSensor>,
}

#[cfg(windows)]
impl AcerEc {
    /// `Ok(None)` si el EC no tiene ninguno de esos sensores.
    fn open(
        platform: framerush_platform::WindowsPlatform,
        with_gpu_temperature: bool,
    ) -> framerush_platform::Result<Option<Self>> {
        use framerush_platform::AcerSensor;
        let sensors: Vec<AcerSensor> = platform
            .acer_sensors()?
            .into_iter()
            .filter(|s| with_gpu_temperature || *s != AcerSensor::GpuTemperature)
            .collect();
        Ok((!sensors.is_empty()).then_some(Self { platform, sensors }))
    }
}

#[cfg(windows)]
impl SensorProvider for AcerEc {
    fn read(&mut self) -> Vec<Sensor> {
        use framerush_platform::AcerSensor;
        self.sensors
            .iter()
            .map(|&s| {
                let (id, device, kind) = match s {
                    AcerSensor::CpuTemperature => ("acer:cpu", "CPU", Kind::CpuTemperature),
                    AcerSensor::CpuFan => ("acer:cpu:fan", "CPU", Kind::Fan),
                    AcerSensor::GpuFan => ("acer:gpu:fan", "GPU", Kind::Fan),
                    AcerSensor::GpuTemperature => ("acer:gpu", "GPU", Kind::GpuTemperature),
                };
                let label = match kind {
                    Kind::Fan => Label::Fan {
                        device: device.into(),
                        number: None,
                    },
                    _ => Label::Named(device.into()),
                };
                let value = self.platform.acer_read(s).ok().flatten().map(u32::from);
                Sensor {
                    id: id.into(),
                    label,
                    kind,
                    reading: value.map(|v| match kind {
                        Kind::Fan => Reading::Rpm {
                            value: v,
                            target: false,
                        },
                        _ => Reading::Celsius(v as f32),
                    }),
                }
            })
            .collect()
    }
}

/// Temperatura de la CPU con el driver PawnIO: paquete en Intel, Tctl en AMD.
#[cfg(windows)]
struct PawnIoCpu {
    platform: framerush_platform::WindowsPlatform,
}

#[cfg(windows)]
impl SensorProvider for PawnIoCpu {
    fn read(&mut self) -> Vec<Sensor> {
        vec![Sensor {
            id: "pawnio:cpu".into(),
            label: Label::Named("CPU".into()),
            kind: Kind::CpuTemperature,
            reading: self
                .platform
                .pawnio_cpu_temperature()
                .ok()
                .flatten()
                .map(Reading::Celsius),
        }]
    }
}

/// Ventiladores de la placa por el Super I/O (Nuvoton NCT6779D–NCT6799D) con PawnIO. Las entradas
/// son las que giraban al detectar el chip; si después falla la lectura, quedan sin valor.
#[cfg(windows)]
struct BoardFans {
    platform: framerush_platform::WindowsPlatform,
    inputs: Vec<u8>,
}

#[cfg(windows)]
impl SensorProvider for BoardFans {
    fn read(&mut self) -> Vec<Sensor> {
        let fans = self
            .platform
            .pawnio_board_fans()
            .map(|b| b.fans)
            .unwrap_or_default();
        self.inputs
            .iter()
            .map(|&n| Sensor {
                id: format!("superio:fan{n}"),
                label: Label::Fan {
                    device: "Placa".into(),
                    number: Some(u32::from(n)),
                },
                kind: Kind::Fan,
                reading: fans
                    .iter()
                    .find(|(i, _)| *i == n)
                    .and_then(|(_, rpm)| *rpm)
                    .map(|value| Reading::Rpm {
                        value: u32::from(value),
                        target: false,
                    }),
            })
            .collect()
    }
}

/// Tacómetro de las GPU NVIDIA por NVAPI: RPM medidas, no objetivo. Solo entran las GPU que
/// lo tienen; en un portátil NVAPI suele responder que no está admitido.
#[cfg(windows)]
struct GpuTach {
    nvapi: framerush_platform::Nvapi,
    /// Índice NVAPI y nombre de las GPU con tacómetro.
    gpus: Vec<(usize, String)>,
}

#[cfg(windows)]
impl GpuTach {
    fn open() -> Option<Self> {
        let nvapi = framerush_platform::Nvapi::open().ok()?;
        let gpus: Vec<(usize, String)> = nvapi
            .gpu_names()
            .iter()
            .enumerate()
            .filter(|(i, _)| matches!(nvapi.tach_rpm(*i), Ok(Some(_))))
            .map(|(i, n)| (i, (*n).to_owned()))
            .collect();
        (!gpus.is_empty()).then_some(Self { nvapi, gpus })
    }
}

#[cfg(windows)]
impl SensorProvider for GpuTach {
    fn read(&mut self) -> Vec<Sensor> {
        self.gpus
            .iter()
            .map(|(i, name)| Sensor {
                id: format!("nvapi:{i}:fan"),
                label: Label::Fan {
                    device: name.clone(),
                    number: None,
                },
                kind: Kind::Fan,
                reading: self
                    .nvapi
                    .tach_rpm(*i)
                    .ok()
                    .flatten()
                    .map(|value| Reading::Rpm {
                        value,
                        target: false,
                    }),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NVML siempre se consulta; NVAPI solo en Windows y cuando nada más da ventiladores.
    #[test]
    fn checks_nvml_first_and_nvapi_only_as_a_last_resort() {
        let mut sources = detect();
        assert_eq!(sources.checked[0], "NVML");
        let fans_before_nvapi = sources
            .providers
            .iter_mut()
            .flat_map(|p| p.read())
            .filter(|s| s.kind == Kind::Fan && !s.id.starts_with("nvapi:"))
            .count();
        assert_eq!(
            sources.checked.contains(&"NVAPI"),
            cfg!(windows) && fans_before_nvapi == 0
        );
    }

    /// En Windows se consulta siempre el EC de Acer; si pide admin, se dice.
    #[test]
    fn lists_sources_that_need_admin() {
        let sources = detect();
        assert_eq!(sources.checked.contains(&"EC Acer"), cfg!(windows));
        assert!(
            sources
                .needs_admin
                .iter()
                .all(|s| sources.checked.contains(s))
        );
    }
}
