//! Avisos de cambio de hardware en macOS (PLAN.md Iteración 6.1).
//!
//! Un hilo compara cada segundo los monitores (id y modo actual), las fuentes de alimentación
//! (tipo, de dónde toman la corriente y carga) y los dispositivos USB y PCI, como el
//! temporizador de Windows y el sondeo de modos de Linux:
//! - Monitores ([`HardwareChange::Display`]): `CGGetActiveDisplayList` y
//!   `CGDisplayCopyDisplayMode` (ver [`super::display`]). No se usa
//!   `CGDisplayRegisterReconfigurationCallback` porque, según `CGDisplayReconfigurationCallBack`
//!   (<https://developer.apple.com/documentation/coregraphics/cgdisplayreconfigurationcallback>),
//!   los cambios hechos por otras apps solo llegan si la app «is listening for events in the
//!   event-processing thread», y este hilo no lo es.
//! - Alimentación ([`HardwareChange::Power`]): `IOPSCopyPowerSourcesList` (ver
//!   [`super::inventory`]).
//! - Dispositivos ([`HardwareChange::Devices`]): ids del registro de IOKit de cada
//!   `IOUSBHostDevice` e `IOPCIDevice` (ver [`super::devices`], que explica por qué se sondea).

use super::{devices, display, inventory};
use crate::{HardwareChange, Mode, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Cada cuánto se compara.
const POLL: Duration = Duration::from_secs(1);

/// Vigilancia en marcha. Soltarla para el hilo y espera a que termine.
#[derive(Debug)]
pub struct HardwareWatch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for HardwareWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Empieza a vigilar; `on_change` se llama desde el hilo de la vigilancia con cada aviso.
pub fn watch_hardware(
    on_change: impl Fn(HardwareChange) + Send + 'static,
) -> Result<HardwareWatch> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        let mut last_displays = displays();
        let mut last_power = inventory::power_sources();
        let mut last_devices = devices::devices();
        while !flag.load(Ordering::Relaxed) {
            std::thread::sleep(POLL);
            let now = displays();
            if now != last_displays {
                last_displays = now;
                on_change(HardwareChange::Display);
            }
            let now = inventory::power_sources();
            if now != last_power {
                last_power = now;
                on_change(HardwareChange::Power);
            }
            let now = devices::devices();
            if now != last_devices {
                last_devices = now;
                on_change(HardwareChange::Devices);
            }
        }
    });
    Ok(HardwareWatch {
        stop,
        thread: Some(thread),
    })
}

/// Id y modo actual de cada monitor.
fn displays() -> Vec<(String, Mode)> {
    display::displays()
        .unwrap_or_default()
        .into_iter()
        .map(|d| (d.id, d.current))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_starts_and_stops() {
        for _ in 0..2 {
            let watch = watch_hardware(|_| {}).expect("vigilancia");
            drop(watch);
        }
    }
}
