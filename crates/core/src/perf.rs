//! Medición de FPS antes y después (PLAN.md It3.1): estadísticas de los tiempos por fotograma.

use framerush_platform::FrameSample;
use serde::Serialize;

/// Un fotograma es un tirón si su frametime supera este múltiplo de la mediana de la captura.
/// El umbral es relativo a la propia captura (R8: nada de ms fijos, cada equipo y juego tiene
/// su ritmo). **Elección provisional de producto**: el valor está pendiente de que lo decida el
/// usuario; no viene de ninguna documentación.
pub const STUTTER_FACTOR: f64 = 2.0;

/// Qué limita los FPS de una captura, según la media de `MsCPUBusy` y `MsGPUBusy` de PresentMon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Bound {
    /// La CPU trabaja más por fotograma que la GPU.
    Cpu,
    /// La GPU trabaja más por fotograma que la CPU.
    Gpu,
    /// Falta el dato de CPU o de GPU, o los dos trabajan lo mismo.
    Unknown,
}

impl Bound {
    /// Regla simple (decisión de producto, PresentMon no define «limitado por»): manda el que
    /// más trabaja por fotograma de media. Sin uno de los dos, o con un empate, no se sabe.
    fn of(cpu_busy_ms: Option<f64>, gpu_busy_ms: Option<f64>) -> Self {
        match (cpu_busy_ms, gpu_busy_ms) {
            (Some(cpu), Some(gpu)) if cpu > gpu => Self::Cpu,
            (Some(cpu), Some(gpu)) if gpu > cpu => Self::Gpu,
            _ => Self::Unknown,
        }
    }
}

/// Resumen de una captura.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameStats {
    pub frames: usize,
    /// Fotogramas ÷ tiempo total.
    pub avg_fps: f64,
    /// FPS del percentil 99 del frametime (PLAN.md It3.1: hay más de una definición en uso).
    pub low1_fps: f64,
    /// FPS del percentil 99,9 del frametime, con la misma definición que `low1_fps`.
    pub low01_fps: f64,
    /// Frametime medio, en ms.
    pub avg_frametime_ms: f64,
    /// Fotogramas con un frametime mayor que [`STUTTER_FACTOR`] × la mediana de la captura.
    pub stutters: usize,
    /// Media de `MsCPUBusy` de los fotogramas que lo tienen; `None` si ninguno.
    pub avg_cpu_busy_ms: Option<f64>,
    /// Media de `MsGPUBusy` de los fotogramas que lo tienen; `None` si ninguno.
    pub avg_gpu_busy_ms: Option<f64>,
    pub bound: Bound,
}

/// Estadísticas de `frametimes_ms` (ms entre fotogramas), sin datos de CPU ni GPU. Igual que
/// [`sample_stats`].
pub fn frame_stats(frametimes_ms: &[f64]) -> Option<FrameStats> {
    sample_stats(&frametimes_only(frametimes_ms))
}

/// Estadísticas de una captura. Los fotogramas sin un frametime (≤ 0, NaN o infinito) no
/// cuentan; `None` si no queda ninguno. Un CPU o GPU busy que falta (o no es un tiempo) solo
/// deja fuera ese dato de su media.
pub fn sample_stats(samples: &[FrameSample]) -> Option<FrameStats> {
    let valid: Vec<&FrameSample> = samples.iter().filter(|s| is_time(s.frametime_ms)).collect();
    if valid.is_empty() {
        return None;
    }
    let mut times: Vec<f64> = valid.iter().map(|s| s.frametime_ms).collect();
    let total: f64 = times.iter().sum();
    let frames = times.len();
    times.sort_by(f64::total_cmp);
    let median = if frames % 2 == 1 {
        times[frames / 2]
    } else {
        (times[frames / 2 - 1] + times[frames / 2]) / 2.0
    };
    let stutters = times
        .iter()
        .filter(|t| **t > STUTTER_FACTOR * median)
        .count();
    let avg_cpu_busy_ms = mean(valid.iter().filter_map(|s| s.cpu_busy_ms));
    let avg_gpu_busy_ms = mean(valid.iter().filter_map(|s| s.gpu_busy_ms));
    Some(FrameStats {
        frames,
        avg_fps: frames as f64 * 1000.0 / total,
        low1_fps: 1000.0 / percentile(&times, 99, 100),
        low01_fps: 1000.0 / percentile(&times, 999, 1000),
        avg_frametime_ms: total / frames as f64,
        stutters,
        avg_cpu_busy_ms,
        avg_gpu_busy_ms,
        bound: Bound::of(avg_cpu_busy_ms, avg_gpu_busy_ms),
    })
}

/// Estadísticas por tramos consecutivos de `window_ms` de tiempo, para el gráfico antes y
/// después. Un fotograma va al tramo en el que termina; el último tramo cuenta aunque esté
/// incompleto. Sin tramo válido (`window_ms` ≤ 0) no hay nada.
pub fn frame_windows(frametimes_ms: &[f64], window_ms: f64) -> Vec<FrameStats> {
    sample_windows(&frametimes_only(frametimes_ms), window_ms)
}

/// [`frame_windows`] con los datos de CPU y GPU de cada fotograma.
pub fn sample_windows(samples: &[FrameSample], window_ms: f64) -> Vec<FrameStats> {
    if !(window_ms.is_finite() && window_ms > 0.0) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (mut start, mut elapsed) = (0, 0.0);
    for (i, s) in samples.iter().enumerate() {
        if is_time(s.frametime_ms) {
            elapsed += s.frametime_ms;
        }
        if elapsed >= window_ms {
            out.extend(sample_stats(&samples[start..=i]));
            (start, elapsed) = (i + 1, 0.0);
        }
    }
    out.extend(sample_stats(&samples[start..]));
    out
}

fn frametimes_only(frametimes_ms: &[f64]) -> Vec<FrameSample> {
    frametimes_ms
        .iter()
        .copied()
        .map(FrameSample::frametime)
        .collect()
}

fn is_time(t: f64) -> bool {
    t.is_finite() && t > 0.0
}

/// Percentil por rango más cercano de `sorted` (no vacío): el menor valor con al menos
/// `num / den` de los datos por debajo o igual.
fn percentile(sorted: &[f64], num: usize, den: usize) -> f64 {
    let rank = (sorted.len() * num).div_ceil(den).max(1);
    sorted[rank - 1]
}

/// Media de los valores que son un tiempo (≥ 0 y finitos); `None` si no hay ninguno.
fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, n) = values
        .filter(|v| v.is_finite() && *v >= 0.0)
        .fold((0.0, 0usize), |(sum, n), v| (sum + v, n + 1));
    (n > 0).then(|| sum / n as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(frametime_ms: f64, cpu: Option<f64>, gpu: Option<f64>) -> FrameSample {
        FrameSample {
            frametime_ms,
            cpu_busy_ms: cpu,
            gpu_busy_ms: gpu,
        }
    }

    #[test]
    fn windows_split_by_time() {
        // 1 s a 100 FPS y luego 1 s a 50 FPS.
        let mut times = vec![10.0; 100];
        times.extend([20.0; 50]);
        let w = frame_windows(&times, 1000.0);
        assert_eq!(w.len(), 2);
        assert!((w[0].avg_fps - 100.0).abs() < 1e-9);
        assert!((w[1].avg_fps - 50.0).abs() < 1e-9);
        // Lo que sobra al final es un tramo más.
        times.push(10.0);
        assert_eq!(frame_windows(&times, 1000.0).len(), 3);
        assert!(frame_windows(&times, 0.0).is_empty());
        assert!(frame_windows(&[], 1000.0).is_empty());
    }

    #[test]
    fn sample_windows_keep_the_bound_of_each_window() {
        // 1 s limitado por la GPU y luego 1 s por la CPU.
        let mut samples = vec![sample(10.0, Some(4.0), Some(9.0)); 100];
        samples.extend([sample(20.0, Some(19.0), Some(5.0)); 50]);
        let w = sample_windows(&samples, 1000.0);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].bound, Bound::Gpu);
        assert_eq!(w[1].bound, Bound::Cpu);
    }

    #[test]
    fn steady_frames_give_the_same_average_and_low() {
        let s = frame_stats(&[10.0; 100]).unwrap();
        assert_eq!(s.frames, 100);
        assert!((s.avg_fps - 100.0).abs() < 1e-9);
        assert!((s.low1_fps - 100.0).abs() < 1e-9);
        assert!((s.low01_fps - 100.0).abs() < 1e-9);
        assert!((s.avg_frametime_ms - 10.0).abs() < 1e-9);
        assert_eq!(s.stutters, 0);
    }

    #[test]
    fn the_one_percent_low_follows_the_slowest_frames() {
        // 98 fotogramas de 10 ms y 2 de 50 ms: el percentil 99 cae en los lentos.
        let mut times = vec![10.0; 98];
        times.extend([50.0, 50.0]);
        let s = frame_stats(&times).unwrap();
        assert!((s.low1_fps - 20.0).abs() < 1e-9);
        assert!((s.avg_fps - 100.0 * 1000.0 / 1080.0).abs() < 1e-9);
        // Con uno solo lento entre 100, el percentil 99 todavía es un fotograma normal.
        let mut times = vec![10.0; 99];
        times.push(50.0);
        assert!((frame_stats(&times).unwrap().low1_fps - 100.0).abs() < 1e-9);
    }

    #[test]
    fn the_point_one_percent_low_follows_the_slowest_frame_in_a_thousand() {
        // 998 de 10 ms y 2 de 100 ms: el percentil 99,9 (rango 999) cae en un lento, el 99 no.
        let mut times = vec![10.0; 998];
        times.extend([100.0, 100.0]);
        let s = frame_stats(&times).unwrap();
        assert!((s.low01_fps - 10.0).abs() < 1e-9);
        assert!((s.low1_fps - 100.0).abs() < 1e-9);
        // Con uno solo lento entre 1000, el percentil 99,9 todavía es un fotograma normal.
        let mut times = vec![10.0; 999];
        times.push(100.0);
        assert!((frame_stats(&times).unwrap().low01_fps - 100.0).abs() < 1e-9);
        // Con pocos fotogramas, el 0,1 % low es el más lento.
        assert!((frame_stats(&[10.0, 40.0]).unwrap().low01_fps - 25.0).abs() < 1e-9);
    }

    #[test]
    fn stutters_are_relative_to_the_median_of_the_capture() {
        // Mediana 10 ms: tirón por encima de STUTTER_FACTOR × 10 ms.
        let mut times = vec![10.0; 97];
        times.extend([10.0 * STUTTER_FACTOR, 10.0 * STUTTER_FACTOR + 0.1, 80.0]);
        assert_eq!(frame_stats(&times).unwrap().stutters, 2);
        // Los mismos 25 ms no son un tirón en una captura de mediana 20 ms: el umbral sigue a
        // la captura, no es un valor fijo.
        let mut slow = vec![20.0; 99];
        slow.push(25.0);
        assert_eq!(frame_stats(&slow).unwrap().stutters, 0);
        let mut fast = vec![10.0; 99];
        fast.push(25.0);
        assert_eq!(frame_stats(&fast).unwrap().stutters, 1);
        // Mediana de un número par de fotogramas: la media de los dos centrales (15 ms).
        // Con la central de abajo (10 ms) serían 2 y con la de arriba (20 ms), ninguno.
        let even = [10.0, 10.0, 10.0, 20.0, 25.0, 30.1];
        assert_eq!(frame_stats(&even).unwrap().stutters, 1);
    }

    #[test]
    fn cpu_and_gpu_busy_average_only_the_frames_that_have_them() {
        let s = sample_stats(&[
            sample(10.0, Some(4.0), Some(9.0)),
            sample(10.0, None, Some(7.0)),
            sample(10.0, Some(6.0), None),
            // Un fotograma sin frametime no cuenta, tampoco su CPU y GPU.
            sample(f64::NAN, Some(100.0), Some(100.0)),
            sample(10.0, Some(f64::NAN), Some(-1.0)),
        ])
        .unwrap();
        assert_eq!(s.frames, 4);
        assert_eq!(s.avg_cpu_busy_ms, Some(5.0));
        assert_eq!(s.avg_gpu_busy_ms, Some(8.0));
        assert_eq!(s.bound, Bound::Gpu);
    }

    #[test]
    fn the_bound_is_whoever_works_more_per_frame() {
        let cpu = sample_stats(&[sample(10.0, Some(9.5), Some(6.0))]).unwrap();
        assert_eq!(cpu.bound, Bound::Cpu);
        let tie = sample_stats(&[sample(10.0, Some(6.0), Some(6.0))]).unwrap();
        assert_eq!(tie.bound, Bound::Unknown);
        // Sin uno de los dos datos (NA en toda la captura) no se sabe.
        let no_gpu = sample_stats(&[sample(10.0, Some(9.5), None)]).unwrap();
        assert_eq!(no_gpu.avg_gpu_busy_ms, None);
        assert_eq!(no_gpu.bound, Bound::Unknown);
        // Solo con frametimes no hay datos de CPU ni GPU.
        let s = frame_stats(&[10.0]).unwrap();
        assert_eq!((s.avg_cpu_busy_ms, s.avg_gpu_busy_ms), (None, None));
        assert_eq!(s.bound, Bound::Unknown);
    }

    #[test]
    fn what_is_not_a_time_does_not_count() {
        assert_eq!(frame_stats(&[]), None);
        assert_eq!(frame_stats(&[0.0, -1.0, f64::NAN, f64::INFINITY]), None);
        let s = frame_stats(&[f64::NAN, 20.0, 0.0]).unwrap();
        assert_eq!(s.frames, 1);
        assert!((s.avg_fps - 50.0).abs() < 1e-9);
    }
}
