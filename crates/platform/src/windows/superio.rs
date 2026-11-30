//! RPM de los ventiladores de la placa base por el Super I/O, con el módulo `LpcIO` de PawnIO
//! (PLAN.md V2). Decisión del usuario (2026-11-30): solo Nuvoton NCT6779D–NCT6799D, sin la
//! familia NCT6683/6686/6687, sin desbloquear el registro 0x28 y sin EC de portátil.
//!
//! - Módulo (`PawnIO.Modules/LpcIO.p`, LGPL-2.1-or-later): `ioctl_select_slot` (0 = puertos
//!   0x2E/0x2F, 1 = 0x4E/0x4F), `ioctl_superio_inb/inw/outb` (registros de configuración),
//!   `ioctl_find_bars` (con el modo configuración abierto, apunta las BAR 0x60/0x62 de cada
//!   dispositivo lógico) e `ioctl_pio_inb/outb` (solo en los puertos del slot y en bloques de 8
//!   de esas BAR). Cada función pide tener el mutante `Access_ISABUS.HTP.Method`, que
//!   LibreHardwareMonitor abre como `Global\Access_ISABUS.HTP.Method` (`Hardware/Mutexes.cs`).
//! - Detección (driver `nct6775` de Linux, `nct6775-platform.c`, `nct6775_find`): entrar en modo
//!   configuración escribiendo 0x87 dos veces en el puerto del slot; ID del chip en 0x20–0x21
//!   (`SIO_ID_MASK` 0xFFF8); seleccionar el dispositivo lógico 0x0B (monitor de hardware) en
//!   0x07; dirección base en 0x60–0x61 sin los 3 bits bajos; salir con 0xAA. Linux activa el
//!   dispositivo lógico (0x30) y desbloquea el espacio de E/S (`nct6791_enable_io_mapping`, 0x28)
//!   si hace falta; aquí no se escribe nada de eso: si está desactivado, no hay ventiladores.
//! - Lectura (`nct6775-core.c`): índice en base+5 y dato en base+6; banco en el registro 0x4E;
//!   en NCT6779D y posteriores las RPM están tal cual en `NCT6779_REG_FAN` (0x4C0, 0x4C2… 0x4CE,
//!   16 bits, alto primero; `fan_from_reg_rpm`). NCT6779D tiene 5 entradas (Linux nunca le marca
//!   la 6 ni la 7). Linux decide qué entradas están cableadas leyendo los pines de cada chip; aquí
//!   no se replica: se muestran las que dan más de 0 RPM al detectar el chip.

#![allow(unsafe_code)]

use super::pawnio::{IOCTL_PIO_LOAD_BINARY, execute, execute_void, ioctl, module_dir, open_device};
use crate::{PlatformError, Result};
use serde::{Deserialize, Serialize};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

const MODULE: &str = "LpcIO.bin";
const ISA_BUS_MUTEX: &str = r"Global\Access_ISABUS.HTP.Method";
/// Espera máxima por el mutante (la misma que usa LibreHardwareMonitor al detectar).
const ISA_BUS_WAIT_MS: u32 = 100;

/// Puerto de configuración de cada slot de `ioctl_select_slot`.
const SLOT_PORTS: [u64; 2] = [0x2E, 0x4E];
const ENTER_KEY: u64 = 0x87;
const EXIT_KEY: u64 = 0xAA;
const SIO_REG_LDSEL: u64 = 0x07;
const SIO_REG_DEVID: u64 = 0x20;
const SIO_REG_ENABLE: u64 = 0x30;
const SIO_REG_ADDR: u64 = 0x60;
const SIO_ID_MASK: u16 = 0xFFF8;
const NCT6775_LD_HWM: u64 = 0x0B;
const IOREGION_ALIGNMENT: u16 = !7;
/// Puertos de índice y de dato respecto a la base (`IOREGION_OFFSET` 5, más 0 y 1).
const ADDR_PORT: u16 = 5;
const DATA_PORT: u16 = 6;
const NCT6775_REG_BANK: u64 = 0x4E;
const NCT6779_REG_FAN: [u16; 7] = [0x4C0, 0x4C2, 0x4C4, 0x4C6, 0x4C8, 0x4CA, 0x4CE];

/// Chips admitidos: ID (ya con `SIO_ID_MASK`), nombre de `nct6775_sio_names` y entradas de
/// ventilador que se leen.
const CHIPS: [(u16, &str, usize); 9] = [
    (0xC560, "NCT6779D", 5),
    (0xC800, "NCT6791D", 7),
    (0xC910, "NCT6792D", 7),
    (0xD120, "NCT6793D", 7),
    (0xD350, "NCT6795D", 7),
    (0xD420, "NCT6796D", 7),
    (0xD450, "NCT6797D", 7),
    (0xD428, "NCT6798D/NCT5585D", 7),
    (0xD800, "NCT6796D-S/NCT6799D-R", 7),
];

/// Ventiladores de la placa: el chip y, por entrada (1 = FAN1 de `nct6775`), sus RPM; `None` si
/// la lectura no es válida.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardFans {
    pub chip: String,
    pub fans: Vec<(u8, Option<u16>)>,
}

/// El dispositivo con `LpcIO` cargado y las BAR del chip ya apuntadas.
struct Board {
    device: OwnedHandle,
    base: u16,
    chip: &'static str,
    /// Entradas (índice en `NCT6779_REG_FAN`) que dieron más de 0 RPM al detectar.
    inputs: Vec<usize>,
}

static BOARD: Mutex<Option<Board>> = Mutex::new(None);

/// RPM de los ventiladores de la placa. `AccessDenied` sin admin, `NotFound` sin el driver o sin
/// el módulo, `Unsupported` sin un Nuvoton admitido o sin ventiladores girando al detectar.
pub(crate) fn board_fans() -> Result<BoardFans> {
    let mut board = BOARD
        .lock()
        .map_err(|_| PlatformError::Os("Super I/O: bloqueo envenenado".into()))?;
    if board.is_none() {
        *board = Some(open()?);
    }
    let Some(b) = board.as_ref() else {
        return Err(PlatformError::Os("Super I/O: sin sesión".into()));
    };
    let result = read_rpms(&b.device, b.base, &b.inputs).map(|rpms| BoardFans {
        chip: b.chip.to_owned(),
        fans: b
            .inputs
            .iter()
            .zip(rpms)
            .map(|(&i, rpm)| (i as u8 + 1, rpm))
            .collect(),
    });
    if result.is_err() {
        *board = None;
    }
    result
}

fn open() -> Result<Board> {
    let path = module_dir()?.join(MODULE);
    let blob = std::fs::read(&path)
        .map_err(|_| PlatformError::NotFound(format!("módulo de PawnIO {}", path.display())))?;
    let device = open_device()?;
    // El `main` de `LpcIO` solo acepta x64.
    ioctl(&device, IOCTL_PIO_LOAD_BINARY, &blob, &mut [])
        .map_err(|_| PlatformError::Unsupported("Super I/O con PawnIO (solo x64)"))?;
    let (base, chip, count) = {
        let _bus = IsaBus::lock()?;
        find_chip(&device)?
    };
    let inputs = {
        let all: Vec<usize> = (0..count).collect();
        let rpms = read_rpms(&device, base, &all)?;
        all.into_iter()
            .zip(rpms)
            .filter(|(_, rpm)| rpm.is_some_and(|r| r > 0))
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    if inputs.is_empty() {
        return Err(PlatformError::Unsupported(
            "Super I/O: ningún ventilador girando",
        ));
    }
    Ok(Board {
        device,
        base,
        chip,
        inputs,
    })
}

/// Busca un Nuvoton admitido en los dos slots y apunta sus BAR. Devuelve la base del monitor de
/// hardware, el nombre del chip y cuántas entradas de ventilador tiene.
fn find_chip(device: &OwnedHandle) -> Result<(u16, &'static str, usize)> {
    for (slot, port) in SLOT_PORTS.into_iter().enumerate() {
        execute_void(device, "ioctl_select_slot", &[slot as u64])?;
        execute_void(device, "ioctl_pio_outb", &[port, ENTER_KEY])?;
        execute_void(device, "ioctl_pio_outb", &[port, ENTER_KEY])?;
        let found = probe(device);
        // Salir del modo configuración aunque la sonda haya fallado.
        let exit = execute_void(device, "ioctl_pio_outb", &[port, EXIT_KEY]);
        if let Some(found) = found? {
            exit?;
            return Ok(found);
        }
    }
    Err(PlatformError::Unsupported(
        "Super I/O: ningún Nuvoton NCT6779D–NCT6799D",
    ))
}

/// Con el modo configuración abierto: el chip, si es uno admitido con el monitor de hardware
/// activo y una base distinta de 0, y entonces apunta sus BAR.
fn probe(device: &OwnedHandle) -> Result<Option<(u16, &'static str, usize)>> {
    let id = execute(device, "ioctl_superio_inw", &[SIO_REG_DEVID])? as u16;
    let Some((chip, count)) = nuvoton_chip(id) else {
        return Ok(None);
    };
    execute_void(
        device,
        "ioctl_superio_outb",
        &[SIO_REG_LDSEL, NCT6775_LD_HWM],
    )?;
    let enabled = execute(device, "ioctl_superio_inb", &[SIO_REG_ENABLE])? & 1 == 1;
    let base = hwm_base(execute(device, "ioctl_superio_inw", &[SIO_REG_ADDR])? as u16);
    let (true, Some(base)) = (enabled, base) else {
        return Ok(None);
    };
    execute_void(device, "ioctl_find_bars", &[])?;
    Ok(Some((base, chip, count)))
}

/// RPM de las entradas `inputs` (índices en `NCT6779_REG_FAN`), con el bus tomado.
fn read_rpms(device: &OwnedHandle, base: u16, inputs: &[usize]) -> Result<Vec<Option<u16>>> {
    let _bus = IsaBus::lock()?;
    let addr = u64::from(base + ADDR_PORT);
    let data = u64::from(base + DATA_PORT);
    let read = |reg: u16| -> Result<u8> {
        execute_void(device, "ioctl_pio_outb", &[addr, u64::from(reg & 0xFF)])?;
        Ok(execute(device, "ioctl_pio_inb", &[data])? as u8)
    };
    // Todas las entradas están en el banco 4 (`reg >> 8`).
    execute_void(device, "ioctl_pio_outb", &[addr, NCT6775_REG_BANK])?;
    execute_void(
        device,
        "ioctl_pio_outb",
        &[data, u64::from(NCT6779_REG_FAN[0] >> 8)],
    )?;
    inputs
        .iter()
        .map(|&i| {
            let reg = NCT6779_REG_FAN[i];
            Ok(rpm(read(reg)?, read(reg + 1)?))
        })
        .collect()
}

/// Nombre y entradas de ventilador de un ID de chip admitido.
fn nuvoton_chip(id: u16) -> Option<(&'static str, usize)> {
    CHIPS
        .iter()
        .find(|(chip_id, ..)| *chip_id == id & SIO_ID_MASK)
        .map(|&(_, name, count)| (name, count))
}

/// Base del monitor de hardware sin los 3 bits bajos; `None` si es 0 (Linux la rechaza).
fn hwm_base(raw: u16) -> Option<u16> {
    let base = raw & IOREGION_ALIGNMENT;
    (base != 0).then_some(base)
}

/// RPM de los dos bytes del registro (alto primero). 0xFFFF es lo que da un bus sin respuesta.
fn rpm(high: u8, low: u8) -> Option<u16> {
    let value = u16::from_be_bytes([high, low]);
    (value != 0xFFFF).then_some(value)
}

/// Mutante con nombre que comparten las apps que acceden al bus ISA (LibreHardwareMonitor,
/// `Hardware/Mutexes.cs`). Se suelta al soltar el guardián.
struct IsaBus(OwnedHandle);

impl IsaBus {
    fn lock() -> Result<Self> {
        let name: Vec<u16> = ISA_BUS_MUTEX
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `name` es UTF-16 terminado en nulo y vive durante la llamada; sin atributos de
        // seguridad (puntero nulo) y sin pedir la propiedad al crearlo.
        let raw = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if raw.is_null() {
            return Err(PlatformError::Os(
                "Super I/O: no se pudo abrir el mutante del bus ISA".into(),
            ));
        }
        // SAFETY: `raw` es un handle válido recién abierto que nos pertenece.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: el handle está abierto durante la espera.
        let wait = unsafe { WaitForSingleObject(handle.as_raw_handle(), ISA_BUS_WAIT_MS) };
        // Un mutante abandonado por otro proceso también queda en nuestras manos.
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            Ok(Self(handle))
        } else {
            Err(PlatformError::Os(
                "Super I/O: el bus ISA está ocupado por otra app".into(),
            ))
        }
    }
}

impl Drop for IsaBus {
    fn drop(&mut self) {
        // SAFETY: este hilo tiene el mutante desde `lock`.
        unsafe { ReleaseMutex(self.0.as_raw_handle()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_only_the_supported_nuvoton_chips() {
        // Los 3 bits bajos son la revisión (`SIO_ID_MASK`).
        assert_eq!(nuvoton_chip(0xC562), Some(("NCT6779D", 5)));
        assert_eq!(nuvoton_chip(0xD42B), Some(("NCT6798D/NCT5585D", 7)));
        assert_eq!(nuvoton_chip(0xD423), Some(("NCT6796D", 7)));
        assert_eq!(nuvoton_chip(0xD802), Some(("NCT6796D-S/NCT6799D-R", 7)));
        // NCT6776 (más antiguo), un ITE y lo que da un slot vacío.
        assert_eq!(nuvoton_chip(0xC333), None);
        assert_eq!(nuvoton_chip(0x8688), None);
        assert_eq!(nuvoton_chip(0xFFFF), None);
    }

    #[test]
    fn hardware_monitor_base_drops_the_low_bits() {
        assert_eq!(hwm_base(0x0290), Some(0x290));
        assert_eq!(hwm_base(0x0207), Some(0x200));
        assert_eq!(hwm_base(0x0005), None);
    }

    #[test]
    fn rpm_is_the_raw_16_bit_value() {
        assert_eq!(rpm(0x04, 0xB0), Some(1200));
        assert_eq!(rpm(0, 0), Some(0));
        assert_eq!(rpm(0xFF, 0xFF), None);
    }

    /// En este equipo: sin el driver, `NotFound`; sin admin, `AccessDenied`; en un portátil sin
    /// Nuvoton, `Unsupported`; si no, el chip y al menos un ventilador.
    #[test]
    fn reads_this_machine() {
        match board_fans() {
            Ok(b) => assert!(!b.fans.is_empty(), "{b:?}"),
            Err(
                PlatformError::NotFound(_)
                | PlatformError::AccessDenied(_)
                | PlatformError::Unsupported(_),
            ) => {}
            Err(e) => panic!("{e}"),
        }
    }
}
