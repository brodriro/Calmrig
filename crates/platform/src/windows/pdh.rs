//! Frecuencia efectiva de la CPU con los contadores de rendimiento (PDH) del conjunto
//! «Processor Information», instancia `_Total`. No pide admin.
//!
//! - `Actual Frequency`: frecuencia actual en MHz medida por el SO (el texto de ayuda del
//!   contador dice que es más precisa que `Processor Frequency`, que solo refleja la que pidió
//!   el SO).
//! - `% Processor Performance`: rendimiento medio como porcentaje del nominal; puede pasar del
//!   100 % (turbo) y baja con el throttling.
//!
//! Los dos son de tipo `PERF_AVERAGE_BULK`: hacen falta dos muestras (`PdhCollectQueryData`
//! dos veces) para tener un valor. Se añaden con `PdhAddEnglishCounterW`, porque con
//! `PdhAddCounterW` la ruta tiene que ir en el idioma del sistema («Información del
//! procesador» en español). El formato lleva `PDH_FMT_NOCAP100` para no recortar el % a 100.
//! Fuentes: <https://learn.microsoft.com/en-us/windows/win32/api/pdh/nf-pdh-pdhaddenglishcounterw>,
//! <https://learn.microsoft.com/en-us/windows/win32/api/pdh/nf-pdh-pdhgetformattedcountervalue>,
//! <https://learn.microsoft.com/en-us/windows/win32/perfctrs/using-the-perflib-functions-to-consume-counter-data>.
#![allow(unsafe_code)]

use crate::{PlatformError, Result};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterValue, PdhOpenQueryW,
};

/// `pdh.h` (Windows SDK 10.0.26100): no recortar a 100 los valores que pasan de 100.
const PDH_FMT_NOCAP100: u32 = 0x0000_8000;

const ACTUAL_FREQUENCY: &str = r"\Processor Information(_Total)\Actual Frequency";
const PROCESSOR_PERFORMANCE: &str = r"\Processor Information(_Total)\% Processor Performance";

/// Los contadores no están pensados para leerse más de una vez por segundo (PerfLib, «Queries»).
const MIN_INTERVAL: Duration = Duration::from_secs(1);

/// Una muestra; `None` = el contador no está o no dio un valor válido.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuFrequencySample {
    /// Frecuencia efectiva media del intervalo, en MHz.
    pub mhz: Option<f64>,
    /// Rendimiento medio en % del nominal (más de 100 con turbo).
    pub percent_of_nominal: Option<f64>,
}

/// Consulta PDH abierta con los dos contadores.
pub struct CpuFrequency {
    query: PDH_HQUERY,
    actual: Option<PDH_HCOUNTER>,
    performance: Option<PDH_HCOUNTER>,
    last: Instant,
}

// SAFETY: los handles de PDH son opacos y valen en todo el proceso; `CpuFrequency` solo se usa
// desde un hilo a la vez (`sample` pide `&mut self`).
unsafe impl Send for CpuFrequency {}

impl std::fmt::Debug for CpuFrequency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CpuFrequency")
            .field("actual", &self.actual.is_some())
            .field("performance", &self.performance.is_some())
            .finish()
    }
}

fn os(what: &str, status: u32) -> PlatformError {
    PlatformError::Os(format!("PDH {what}: 0x{status:08x}"))
}

impl CpuFrequency {
    /// Abre la consulta y toma la primera muestra. Falla si no existe ninguno de los dos
    /// contadores.
    pub fn open() -> Result<Self> {
        let mut query: PDH_HQUERY = std::ptr::null_mut();
        // SAFETY: fuente nula = datos en tiempo real; `query` es un puntero de salida válido.
        let status = unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) };
        if status != 0 {
            return Err(os("PdhOpenQueryW", status));
        }
        let add = |path: &str| {
            let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
            // SAFETY: `query` está abierta, `wide` termina en nulo y `counter` es de salida.
            let status = unsafe { PdhAddEnglishCounterW(query, wide.as_ptr(), 0, &mut counter) };
            (status == 0).then_some(counter)
        };
        let mut this = Self {
            actual: add(ACTUAL_FREQUENCY),
            performance: add(PROCESSOR_PERFORMANCE),
            query,
            last: Instant::now(),
        };
        if this.actual.is_none() && this.performance.is_none() {
            // `Drop` cierra la consulta.
            return Err(PlatformError::Unsupported(
                "contadores de frecuencia de «Processor Information»",
            ));
        }
        this.collect()?;
        Ok(this)
    }

    fn collect(&mut self) -> Result<()> {
        // SAFETY: `self.query` está abierta hasta `Drop`.
        let status = unsafe { PdhCollectQueryData(self.query) };
        self.last = Instant::now();
        if status != 0 {
            return Err(os("PdhCollectQueryData", status));
        }
        Ok(())
    }

    /// Media desde la muestra anterior. Si no ha pasado un segundo desde ella, espera lo que
    /// falta (solo ocurre en la primera lectura justo después de [`open`](Self::open)).
    pub fn sample(&mut self) -> CpuFrequencySample {
        let elapsed = self.last.elapsed();
        if elapsed < MIN_INTERVAL {
            std::thread::sleep(MIN_INTERVAL - elapsed);
        }
        if self.collect().is_err() {
            return CpuFrequencySample {
                mhz: None,
                percent_of_nominal: None,
            };
        }
        CpuFrequencySample {
            mhz: self.actual.and_then(formatted),
            percent_of_nominal: self.performance.and_then(formatted),
        }
    }
}

/// Valor del contador en `f64`, o `None` si PDH no da un dato válido.
fn formatted(counter: PDH_HCOUNTER) -> Option<f64> {
    let mut value = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: `counter` es de una consulta abierta; el tipo de salida es opcional (nulo).
    let status = unsafe {
        PdhGetFormattedCounterValue(
            counter,
            PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
            std::ptr::null_mut(),
            &mut value,
        )
    };
    let valid = matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA);
    if status != 0 || !valid {
        return None;
    }
    // SAFETY: con `PDH_FMT_DOUBLE` el miembro escrito de la unión es `doubleValue`.
    Some(unsafe { value.Anonymous.doubleValue })
}

impl Drop for CpuFrequency {
    fn drop(&mut self) {
        // SAFETY: `self.query` la abrió `PdhOpenQueryW` y no se usa después; cierra también
        // sus contadores.
        unsafe { PdhCloseQuery(self.query) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// En el equipo real: se abre sin admin y, si hay valor, es positivo.
    #[test]
    fn reads_without_admin() {
        let Ok(mut freq) = CpuFrequency::open() else {
            return;
        };
        let s = freq.sample();
        assert!(s.mhz.is_none_or(|v| v > 0.0), "{s:?}");
        assert!(s.percent_of_nominal.is_none_or(|v| v > 0.0), "{s:?}");
    }
}
