//! Temperatura de la CPU con el driver PawnIO (PLAN.md V2, decisión del usuario 2026-11-30: IOCTL
//! de PawnIO desde el helper, sin LibreHardwareMonitor ni .NET). Sustituye a WinRing0, que
//! Defender marca como vulnerable (V3).
//!
//! - Driver: el dispositivo `\\?\GLOBALROOT\Device\PawnIO` solo lo abren SYSTEM y los
//!   administradores (INF del driver), así que sin elevar da acceso denegado y el cliente lo
//!   reintenta en el helper. PawnIO se instala aparte: sin él, `NotFound`.
//! - IOCTL (`PawnIO/include/pawnio_um.h`, GPL-2.0 con excepción para programas que solo hablan
//!   por IOCTL): tipo de dispositivo 41394, `IOCTL_PIO_LOAD_BINARY` = función 0x821 y
//!   `IOCTL_PIO_EXECUTE_FN` = 0x841, `METHOD_BUFFERED` y `FILE_ANY_ACCESS`. Ejecutar recibe el
//!   nombre de la función en 32 bytes ASCII terminados en nulo seguido de las entradas `u64`, y
//!   devuelve las salidas `u64` (así lo hace `PawnIo.cs` de LibreHardwareMonitor).
//! - Módulos (PawnIO.Modules, LGPL-2.1-or-later): el driver solo carga los `.bin` firmados por
//!   su autor. Decisión del usuario (2026-11-30): no van en el repo; se leen de la carpeta
//!   `pawnio` junto al exe (`IntelMSR.bin`, `AMDFamily17.bin`). El `main` de cada módulo rechaza
//!   otro fabricante (`STATUS_NOT_SUPPORTED`), así que se prueba uno y luego el otro.
//!
//! Lecturas (los registros y las fórmulas son las de los drivers `coretemp` y `k10temp` de Linux):
//! - Intel (`IntelMSR`, `ioctl_read_msr`): TjMax = bits 16–23 de `MSR_IA32_TEMPERATURE_TARGET`
//!   (0x1A2); temperatura del paquete = TjMax − bits 16–23 de `MSR_IA32_PACKAGE_THERM_STATUS`
//!   (0x1B1), válida si el bit 31 está a 1.
//! - AMD familias 17h–1Ah (`AMDFamily17`, `ioctl_read_smn`): Tctl = (registro SMN 0x59800 >> 21)
//!   × 0,125 °C, menos 49 °C si el bit 19 está a 1 o los bits 16–17 valen 3. Es Tctl: en algunos
//!   Ryzen 1000/2000 y Threadripper va desplazada (tabla `tctl_offset_table` de `k10temp`), y esa
//!   corrección no se aplica.

#![allow(unsafe_code)]

use crate::{PlatformError, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, GENERIC_READ, GENERIC_WRITE,
    GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

const DEVICE: &str = r"\\?\GLOBALROOT\Device\PawnIO";
const DEVICE_TYPE: u32 = 41394;
/// Carpeta de los módulos, junto al exe de este proceso.
const MODULE_DIR: &str = "pawnio";
/// Bytes del nombre de función al principio de la entrada de `IOCTL_PIO_EXECUTE_FN`.
const FN_NAME_LENGTH: usize = 32;

/// `CTL_CODE(DEVICE_TYPE, function, METHOD_BUFFERED, FILE_ANY_ACCESS)`.
const fn ctl_code(function: u32) -> u32 {
    (DEVICE_TYPE << 16) | (function << 2)
}
const IOCTL_PIO_LOAD_BINARY: u32 = ctl_code(0x821);
const IOCTL_PIO_EXECUTE_FN: u32 = ctl_code(0x841);

const MSR_IA32_TEMPERATURE_TARGET: u64 = 0x1A2;
const MSR_IA32_PACKAGE_THERM_STATUS: u64 = 0x1B1;
const ZEN_REPORTED_TEMP_CTRL: u64 = 0x0005_9800;

/// Fabricante de la CPU, según el módulo que el driver aceptó.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Vendor {
    Intel,
    Amd,
}

impl Vendor {
    fn module(self) -> &'static str {
        match self {
            Vendor::Intel => "IntelMSR.bin",
            Vendor::Amd => "AMDFamily17.bin",
        }
    }
}

/// El dispositivo con el módulo de la CPU ya cargado. Se abre una vez por proceso.
struct Session {
    device: OwnedHandle,
    vendor: Vendor,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// Temperatura de la CPU en °C (paquete en Intel, Tctl en AMD); `None` si el registro dice que
/// la lectura no es válida. `AccessDenied` sin admin, `NotFound` sin el driver o sin el módulo.
pub(crate) fn cpu_temperature() -> Result<Option<f32>> {
    let mut session = SESSION
        .lock()
        .map_err(|_| PlatformError::Os("PawnIO: bloqueo envenenado".into()))?;
    if session.is_none() {
        *session = Some(open()?);
    }
    let Some(s) = session.as_ref() else {
        return Err(PlatformError::Os("PawnIO: sin sesión".into()));
    };
    let result = match s.vendor {
        Vendor::Intel => intel(&s.device),
        Vendor::Amd => amd(&s.device),
    };
    // Si el driver deja de responder (desinstalado, por ejemplo), la próxima vez se reabre.
    if result.is_err() {
        *session = None;
    }
    result
}

fn intel(device: &OwnedHandle) -> Result<Option<f32>> {
    let target = execute(device, "ioctl_read_msr", &[MSR_IA32_TEMPERATURE_TARGET])?;
    let status = execute(device, "ioctl_read_msr", &[MSR_IA32_PACKAGE_THERM_STATUS])?;
    Ok(intel_celsius(target, status))
}

fn amd(device: &OwnedHandle) -> Result<Option<f32>> {
    let raw = execute(device, "ioctl_read_smn", &[ZEN_REPORTED_TEMP_CTRL])?;
    Ok(Some(amd_tctl(raw)))
}

/// TjMax menos la distancia a TjMax del paquete, si la lectura es válida (`coretemp`).
fn intel_celsius(temperature_target: u64, package_therm_status: u64) -> Option<f32> {
    let tjmax = (temperature_target >> 16) & 0xff;
    let below = (package_therm_status >> 16) & 0xff;
    let valid = (package_therm_status >> 31) & 1 == 1;
    (valid && tjmax > 0 && below <= tjmax).then(|| (tjmax - below) as f32)
}

/// Tctl a partir del registro SMN `0x59800` (`k10temp`).
fn amd_tctl(raw: u64) -> f32 {
    let raw = raw & 0xffff_ffff;
    let mut celsius = (raw >> 21) as f32 * 0.125;
    if raw & (1 << 19) != 0 || raw & 0x3_0000 == 0x3_0000 {
        celsius -= 49.0;
    }
    celsius
}

/// Abre el dispositivo y carga el módulo del fabricante de esta CPU. Cada handle carga un solo
/// módulo, así que cada intento abre uno nuevo; el `main` del módulo de otro fabricante hace
/// fallar la carga.
fn open() -> Result<Session> {
    let dir: PathBuf = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(MODULE_DIR)))
        .ok_or_else(|| PlatformError::Os("PawnIO: no se pudo saber la carpeta del exe".into()))?;
    let mut any_module = false;
    for vendor in [Vendor::Intel, Vendor::Amd] {
        let Ok(blob) = std::fs::read(dir.join(vendor.module())) else {
            continue;
        };
        any_module = true;
        // Sin driver o sin admin, el error es el mismo para los dos módulos.
        let device = open_device()?;
        if ioctl(&device, IOCTL_PIO_LOAD_BINARY, &blob, &mut []).is_ok() {
            return Ok(Session { device, vendor });
        }
    }
    Err(if any_module {
        PlatformError::Unsupported("temperatura de la CPU con PawnIO (ni Intel ni AMD 17h–1Ah)")
    } else {
        PlatformError::NotFound(format!("módulos de PawnIO en {}", dir.display()))
    })
}

fn open_device() -> Result<OwnedHandle> {
    let path: Vec<u16> = DEVICE.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `path` es una cadena UTF-16 terminada en nulo que vive durante la llamada; el resto
    // de punteros son nulos, que `CreateFileW` admite.
    let raw = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        // SAFETY: sin argumentos; lee el error del hilo justo después de la llamada que falló.
        let code = unsafe { GetLastError() };
        return Err(match code {
            ERROR_ACCESS_DENIED => PlatformError::AccessDenied("PawnIO".into()),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => {
                PlatformError::NotFound("driver PawnIO (no instalado)".into())
            }
            _ => PlatformError::Os(format!("PawnIO: CreateFileW falló ({code})")),
        });
    }
    // SAFETY: `raw` es un handle válido recién creado que nos pertenece.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// Ejecuta `name` del módulo cargado con `input` y devuelve su primera salida.
fn execute(device: &OwnedHandle, name: &str, input: &[u64]) -> Result<u64> {
    let buffer = function_input(name, input)?;
    let mut out = [0u8; 8];
    let read = ioctl(device, IOCTL_PIO_EXECUTE_FN, &buffer, &mut out)?;
    if read < out.len() {
        return Err(PlatformError::Os(format!(
            "PawnIO: {name} no devolvió nada"
        )));
    }
    Ok(u64::from_le_bytes(out))
}

/// Entrada de `IOCTL_PIO_EXECUTE_FN`: el nombre en 32 bytes con nulo final y las entradas.
fn function_input(name: &str, input: &[u64]) -> Result<Vec<u8>> {
    if !name.is_ascii() || name.len() >= FN_NAME_LENGTH {
        return Err(PlatformError::Os(format!("PawnIO: nombre inválido {name}")));
    }
    let mut buffer = vec![0u8; FN_NAME_LENGTH];
    buffer[..name.len()].copy_from_slice(name.as_bytes());
    for v in input {
        buffer.extend_from_slice(&v.to_le_bytes());
    }
    Ok(buffer)
}

/// `DeviceIoControl` síncrono; devuelve los bytes escritos en `out`.
fn ioctl(device: &OwnedHandle, code: u32, input: &[u8], out: &mut [u8]) -> Result<usize> {
    let input_len = u32::try_from(input.len())
        .map_err(|_| PlatformError::Os("PawnIO: entrada demasiado grande".into()))?;
    let out_len = u32::try_from(out.len())
        .map_err(|_| PlatformError::Os("PawnIO: salida demasiado grande".into()))?;
    let mut returned = 0u32;
    // SAFETY: el handle está abierto; `input` y `out` son buffers válidos de las longitudes
    // indicadas durante la llamada (el driver usa METHOD_BUFFERED y copia ambos); `returned` es
    // una variable local; sin OVERLAPPED la llamada es síncrona.
    let ok = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            code,
            input.as_ptr().cast(),
            input_len,
            if out.is_empty() {
                std::ptr::null_mut()
            } else {
                out.as_mut_ptr().cast()
            },
            out_len,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        // SAFETY: sin argumentos; lee el error del hilo justo después de la llamada que falló.
        let code = unsafe { GetLastError() };
        return Err(PlatformError::Os(format!(
            "PawnIO: DeviceIoControl falló ({code})"
        )));
    }
    Ok(returned as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_codes_match_pawnio_um_h() {
        assert_eq!(IOCTL_PIO_LOAD_BINARY, (41394 << 16) | (0x821 << 2));
        assert_eq!(IOCTL_PIO_EXECUTE_FN, (41394 << 16) | (0x841 << 2));
    }

    #[test]
    fn function_input_is_the_padded_name_then_the_arguments() {
        let b = function_input("ioctl_read_msr", &[0x1B1]).unwrap();
        assert_eq!(b.len(), 32 + 8);
        assert_eq!(&b[..14], b"ioctl_read_msr");
        assert!(b[14..32].iter().all(|&c| c == 0));
        assert_eq!(&b[32..], &0x1B1u64.to_le_bytes());
        assert!(function_input(&"x".repeat(32), &[]).is_err());
    }

    #[test]
    fn intel_package_temperature_is_tjmax_minus_the_readout() {
        // TjMax 100 °C, a 37 °C de TjMax, lectura válida.
        let target = 100 << 16;
        assert_eq!(intel_celsius(target, (1 << 31) | (37 << 16)), Some(63.0));
        // Sin el bit de válida, o sin TjMax, no hay lectura.
        assert_eq!(intel_celsius(target, 37 << 16), None);
        assert_eq!(intel_celsius(0, (1 << 31) | (37 << 16)), None);
    }

    #[test]
    fn amd_tctl_is_eighths_of_a_degree_with_the_range_offset() {
        // 60 °C = 480 octavos.
        assert_eq!(amd_tctl(480 << 21), 60.0);
        // Con el bit 19 (rango −49 °C).
        assert_eq!(amd_tctl((480 << 21) | (1 << 19)), 11.0);
        // Con los bits 16–17 a 3.
        assert_eq!(amd_tctl((480 << 21) | (3 << 16)), 11.0);
    }

    /// En este equipo: sin el driver, `NotFound`; sin admin, `AccessDenied`; si no, una lectura.
    #[test]
    fn reads_this_machine() {
        match cpu_temperature() {
            Ok(t) => println!("CPU: {t:?} °C"),
            Err(e) => println!("PawnIO: {e}"),
        }
    }
}
