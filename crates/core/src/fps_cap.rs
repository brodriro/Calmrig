//! Sugerencia de `fps-cap` a partir de una medición (PLAN.md It3.1).
//!
//! **Hipótesis sin medir**: en un juego limitado por la CPU, un tope algo por debajo de lo que
//! el equipo sostiene deja a la CPU tiempo libre en cada fotograma, lo que podría bajar su
//! temperatura y estabilizar el 1 % low. Nada de esto está comprobado: la sugerencia se muestra
//! para probarla con `framerush fps`, relanzando el juego, y **nunca se aplica sola**.
//!
//! Regla (propuesta de diseño, 2026-11-29; no viene de ninguna documentación):
//!
//! 1. Sin medición, no hay sugerencia.
//! 2. Solo si la captura está limitada por la CPU ([`Bound::Cpu`]); con la GPU o sin saberlo, no.
//! 3. El tope es el 1 % low redondeado hacia abajo: es lo que el equipo sostiene el 99 % de los
//!    fotogramas de esa captura, así que el tope casi nunca se queda sin cumplir. No se aplica
//!    ningún margen porcentual propio: el único número es el medido.
//! 4. Si el 1 % low llega a los Hz del monitor, el tope son los Hz: el monitor no muestra más
//!    imágenes completas por segundo que su frecuencia.
//! 5. Si el tope no queda por debajo del FPS medio, no limitaría nada: no hay sugerencia.
//!    Tampoco si no llega a la mitad de los Hz: cada imagen se repetiría más de dos refrescos, y un
//!    1 % low tan bajo es una captura con tirones, no lo que el equipo sostiene (visto con CS2: 31
//!    FPS en 75 Hz, 2026-12-02).
//! 6. Sin Hz detectados se sugiere el 1 % low igualmente, marcado como sin comprobar contra el
//!    monitor (la UI lo muestra como "estimado").

use framerush_device::DeviceProfile;
use serde::Serialize;

use crate::{Bound, FrameStats};

/// En qué se basa el tope sugerido.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CapBasis {
    /// El 1 % low medido, que queda por debajo de los Hz (o los Hz no se conocen).
    OnePercentLow,
    /// Los Hz del monitor, porque el 1 % low los alcanza.
    RefreshRate,
}

/// Tope sugerido. Es una hipótesis: hay que probarlo midiendo con él y sin él.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FpsCapSuggestion {
    /// Valor para `fps-cap` (siempre ≥ 1; 0 es "sin tope").
    pub cap: u32,
    pub basis: CapBasis,
    /// Hz con los que se comparó; `None` si no se detectaron (sugerencia estimada).
    pub refresh_hz: Option<u32>,
}

impl FpsCapSuggestion {
    /// Sin Hz detectados no se pudo comprobar el tope contra el monitor.
    pub fn is_estimated(&self) -> bool {
        self.refresh_hz.is_none()
    }
}

/// Por qué no hay sugerencia.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoFpsCap {
    /// No hay medición (o no tiene un 1 % low utilizable).
    NoMeasurement,
    /// La GPU limita: la hipótesis es sobre la CPU.
    GpuBound,
    /// No se sabe qué limita (faltan datos de CPU o GPU, o están igualadas).
    UnknownBound,
    /// El tope no quedaría por debajo del FPS medio, así que no limitaría nada.
    NotLimiting,
    /// El tope no llegaría a la mitad de los Hz del monitor.
    TooLow,
}

/// Aplica la regla del módulo a `stats` con los Hz del monitor del juego (`refresh_hz`,
/// p. ej. de [`game_refresh_hz`]).
pub fn suggest_fps_cap(
    stats: Option<&FrameStats>,
    refresh_hz: Option<u32>,
) -> Result<FpsCapSuggestion, NoFpsCap> {
    let stats = stats.ok_or(NoFpsCap::NoMeasurement)?;
    if !(stats.low1_fps.is_finite() && stats.low1_fps >= 1.0 && stats.avg_fps.is_finite()) {
        return Err(NoFpsCap::NoMeasurement);
    }
    match stats.bound {
        Bound::Cpu => {}
        Bound::Gpu => return Err(NoFpsCap::GpuBound),
        Bound::Unknown => return Err(NoFpsCap::UnknownBound),
    }
    let refresh_hz = refresh_hz.filter(|hz| *hz > 0);
    // `low1_fps` ≥ 1 y finito: el truncado a u32 es el redondeo hacia abajo (satura si es enorme).
    let low = stats.low1_fps.floor() as u32;
    let (cap, basis) = match refresh_hz {
        Some(hz) if low >= hz => (hz, CapBasis::RefreshRate),
        _ => (low, CapBasis::OnePercentLow),
    };
    if f64::from(cap) >= stats.avg_fps {
        return Err(NoFpsCap::NotLimiting);
    }
    if refresh_hz.is_some_and(|hz| f64::from(cap) < f64::from(hz) / 2.0) {
        return Err(NoFpsCap::TooLow);
    }
    Ok(FpsCapSuggestion {
        cap,
        basis,
        refresh_hz,
    })
}

/// Hz actuales del monitor en el que se supone el juego: el principal o, si no hay ninguno
/// marcado como principal, el único que haya. Con varios y ninguno principal, o sin monitores
/// detectados, `None`. Es una suposición: el juego puede estar en otro monitor.
pub fn game_refresh_hz(device: &DeviceProfile) -> Option<u32> {
    let display =
        device
            .displays
            .iter()
            .find(|d| d.primary)
            .or(match device.displays.as_slice() {
                [only] => Some(only),
                _ => None,
            })?;
    Some(display.current.hz).filter(|hz| *hz > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use framerush_device::samples;

    fn stats(avg_fps: f64, low1_fps: f64, bound: Bound) -> FrameStats {
        FrameStats {
            frames: 1000,
            avg_fps,
            low1_fps,
            low01_fps: low1_fps,
            avg_frametime_ms: 1000.0 / avg_fps,
            stutters: 0,
            avg_cpu_busy_ms: None,
            avg_gpu_busy_ms: None,
            bound,
        }
    }

    #[test]
    fn without_measurement_there_is_no_suggestion() {
        assert_eq!(
            suggest_fps_cap(None, Some(144)),
            Err(NoFpsCap::NoMeasurement)
        );
        let broken = stats(200.0, f64::NAN, Bound::Cpu);
        assert_eq!(
            suggest_fps_cap(Some(&broken), Some(144)),
            Err(NoFpsCap::NoMeasurement)
        );
        let zero = stats(200.0, 0.4, Bound::Cpu);
        assert_eq!(
            suggest_fps_cap(Some(&zero), None),
            Err(NoFpsCap::NoMeasurement)
        );
    }

    #[test]
    fn only_when_the_cpu_limits() {
        let gpu = stats(200.0, 150.0, Bound::Gpu);
        assert_eq!(
            suggest_fps_cap(Some(&gpu), Some(240)),
            Err(NoFpsCap::GpuBound)
        );
        let unknown = stats(200.0, 150.0, Bound::Unknown);
        assert_eq!(
            suggest_fps_cap(Some(&unknown), Some(240)),
            Err(NoFpsCap::UnknownBound)
        );
    }

    #[test]
    fn below_the_refresh_rate_the_cap_is_the_one_percent_low() {
        let s = stats(210.0, 163.7, Bound::Cpu);
        let got = suggest_fps_cap(Some(&s), Some(240)).unwrap();
        assert_eq!(got.cap, 163);
        assert_eq!(got.basis, CapBasis::OnePercentLow);
        assert_eq!(got.refresh_hz, Some(240));
        assert!(!got.is_estimated());
    }

    #[test]
    fn at_or_above_the_refresh_rate_the_cap_is_the_refresh_rate() {
        let s = stats(300.0, 180.2, Bound::Cpu);
        let got = suggest_fps_cap(Some(&s), Some(144)).unwrap();
        assert_eq!((got.cap, got.basis), (144, CapBasis::RefreshRate));
        // Justo en los Hz también.
        let exact = stats(300.0, 144.0, Bound::Cpu);
        let got = suggest_fps_cap(Some(&exact), Some(144)).unwrap();
        assert_eq!((got.cap, got.basis), (144, CapBasis::RefreshRate));
    }

    #[test]
    fn without_refresh_rate_it_is_estimated() {
        let s = stats(210.0, 163.7, Bound::Cpu);
        for hz in [None, Some(0)] {
            let got = suggest_fps_cap(Some(&s), hz).unwrap();
            assert_eq!((got.cap, got.basis), (163, CapBasis::OnePercentLow));
            assert!(got.is_estimated());
        }
    }

    #[test]
    fn a_cap_that_would_not_limit_is_not_suggested() {
        // Monitor por encima de lo que el juego da de media: el tope a los Hz no limitaría.
        let s = stats(140.0, 140.0, Bound::Cpu);
        assert_eq!(
            suggest_fps_cap(Some(&s), Some(144)),
            Err(NoFpsCap::NotLimiting)
        );
        // Los Hz por encima del FPS medio, con el 1 % low por encima de los Hz: imposible en
        // la práctica, pero el tope a los Hz tampoco limitaría.
        let odd = stats(100.0, 130.0, Bound::Cpu);
        assert_eq!(
            suggest_fps_cap(Some(&odd), Some(120)),
            Err(NoFpsCap::NotLimiting)
        );
        // Frametimes planos: el 1 % low es el FPS medio.
        let flat = stats(100.0, 100.0, Bound::Cpu);
        assert_eq!(
            suggest_fps_cap(Some(&flat), None),
            Err(NoFpsCap::NotLimiting)
        );
    }

    #[test]
    fn a_cap_below_half_the_refresh_rate_is_not_suggested() {
        // La captura real de CS2 (2026-12-02): 58 FPS de media y 31,7 de 1 % low en 75 Hz.
        let cs2 = stats(58.3, 31.7, Bound::Cpu);
        assert_eq!(suggest_fps_cap(Some(&cs2), Some(75)), Err(NoFpsCap::TooLow));
        // Justo la mitad sí vale.
        let half = stats(58.3, 30.0, Bound::Cpu);
        assert_eq!(suggest_fps_cap(Some(&half), Some(60)).unwrap().cap, 30);
        // Sin Hz no hay con qué compararlo: sigue saliendo como estimado.
        assert!(suggest_fps_cap(Some(&cs2), None).unwrap().is_estimated());
    }

    #[test]
    fn refresh_rate_of_the_primary_or_only_display() {
        let laptop = samples::hybrid_laptop();
        assert_eq!(
            game_refresh_hz(&laptop),
            Some(laptop.displays[0].current.hz)
        );

        let mut not_primary = laptop.clone();
        not_primary.displays[0].primary = false;
        assert_eq!(
            game_refresh_hz(&not_primary),
            Some(laptop.displays[0].current.hz)
        );

        let mut two = not_primary.clone();
        two.displays.push(not_primary.displays[0].clone());
        assert_eq!(game_refresh_hz(&two), None);
        two.displays[1].primary = true;
        two.displays[1].current.hz = 165;
        assert_eq!(game_refresh_hz(&two), Some(165));

        let mut none = laptop;
        none.displays.clear();
        assert_eq!(game_refresh_hz(&none), None);
    }
}
