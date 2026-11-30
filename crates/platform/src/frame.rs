//! Un fotograma de una medición de FPS (PLAN.md It3.1). Lo produce la captura del SO (PresentMon
//! en Windows) y lo resume `framerush_core::sample_stats`.

use serde::{Deserialize, Serialize};

/// Tiempos de un fotograma, en ms. Lo que la captura no da (`NA` en PresentMon) es `None`, nunca 0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FrameSample {
    /// Tiempo desde el fotograma anterior (`MsBetweenPresents` en PresentMon).
    pub frametime_ms: f64,
    /// Lo que la CPU trabajó en el fotograma antes de presentarlo (`MsCPUBusy`).
    pub cpu_busy_ms: Option<f64>,
    /// Lo que la GPU estuvo ejecutando trabajo del proceso en el fotograma (`MsGPUBusy`).
    pub gpu_busy_ms: Option<f64>,
}

impl FrameSample {
    /// Un fotograma del que solo se sabe el frametime.
    pub fn frametime(frametime_ms: f64) -> Self {
        Self {
            frametime_ms,
            cpu_busy_ms: None,
            gpu_busy_ms: None,
        }
    }
}
