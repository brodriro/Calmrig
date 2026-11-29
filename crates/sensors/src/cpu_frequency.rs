//! Frecuencia efectiva de la CPU en Windows (contadores PDH de `framerush_platform`), para que
//! una medición muestre el throttling térmico junto a la temperatura.

use crate::{Kind, Label, Reading, Sensor, SensorProvider};

/// Nombre de la fuente.
pub(crate) const SOURCE: &str = "PDH";

/// «CPU · frecuencia» con los contadores de «Processor Information».
pub(crate) struct CpuFrequency(framerush_platform::CpuFrequency);

impl CpuFrequency {
    pub(crate) fn open() -> Option<Self> {
        framerush_platform::CpuFrequency::open().ok().map(Self)
    }
}

impl SensorProvider for CpuFrequency {
    fn read(&mut self) -> Vec<Sensor> {
        let s = self.0.sample();
        vec![Sensor {
            id: "pdh:cpu:freq".into(),
            label: Label::Frequency {
                device: "CPU".into(),
            },
            kind: Kind::CpuFrequency,
            reading: reading(s.mhz, s.percent_of_nominal),
        }]
    }
}

/// Sin MHz no hay lectura ("No disponible"); un valor no finito o negativo tampoco cuenta.
fn reading(mhz: Option<f64>, percent_of_nominal: Option<f64>) -> Option<Reading> {
    let round = |v: f64| (v.is_finite() && v >= 0.0).then(|| v.round() as u32);
    Some(Reading::Mhz {
        value: mhz.and_then(round)?,
        percent_of_nominal: percent_of_nominal.and_then(round),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_and_never_fills_with_zero() {
        assert_eq!(
            reading(Some(2621.7), Some(109.24)),
            Some(Reading::Mhz {
                value: 2622,
                percent_of_nominal: Some(109),
            })
        );
        assert_eq!(
            reading(Some(1800.0), None),
            Some(Reading::Mhz {
                value: 1800,
                percent_of_nominal: None,
            })
        );
        assert_eq!(reading(None, Some(75.0)), None);
        assert_eq!(reading(Some(f64::NAN), Some(75.0)), None);
        assert_eq!(reading(Some(-1.0), None), None);
    }
}
