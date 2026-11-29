//! Medición de FPS antes y después (PLAN.md It3.1): estadísticas de los tiempos por fotograma.

use serde::Serialize;

/// Resumen de una captura.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameStats {
    pub frames: usize,
    /// Fotogramas ÷ tiempo total.
    pub avg_fps: f64,
    /// FPS del percentil 99 del frametime (PLAN.md It3.1: hay más de una definición en uso).
    pub low1_fps: f64,
    /// Frametime medio, en ms.
    pub avg_frametime_ms: f64,
}

/// Estadísticas de `frametimes_ms` (ms entre fotogramas). Los valores que no son un tiempo
/// (≤ 0, NaN o infinito) no cuentan; `None` si no queda ninguno.
pub fn frame_stats(frametimes_ms: &[f64]) -> Option<FrameStats> {
    let mut times: Vec<f64> = frametimes_ms
        .iter()
        .copied()
        .filter(|t| t.is_finite() && *t > 0.0)
        .collect();
    if times.is_empty() {
        return None;
    }
    let total: f64 = times.iter().sum();
    let frames = times.len();
    times.sort_by(f64::total_cmp);
    // Percentil por rango más cercano: el menor valor con al menos el 99 % de los datos por
    // debajo o igual.
    let rank = (frames * 99).div_ceil(100).max(1);
    let p99 = times[rank - 1];
    Some(FrameStats {
        frames,
        avg_fps: frames as f64 * 1000.0 / total,
        low1_fps: 1000.0 / p99,
        avg_frametime_ms: total / frames as f64,
    })
}

/// Estadísticas por tramos consecutivos de `window_ms` de tiempo, para el gráfico antes y
/// después. Un fotograma va al tramo en el que termina; el último tramo cuenta aunque esté
/// incompleto. Sin tramo válido (`window_ms` ≤ 0) no hay nada.
pub fn frame_windows(frametimes_ms: &[f64], window_ms: f64) -> Vec<FrameStats> {
    if !(window_ms.is_finite() && window_ms > 0.0) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (mut start, mut elapsed) = (0, 0.0);
    for (i, t) in frametimes_ms.iter().enumerate() {
        if t.is_finite() && *t > 0.0 {
            elapsed += t;
        }
        if elapsed >= window_ms {
            out.extend(frame_stats(&frametimes_ms[start..=i]));
            (start, elapsed) = (i + 1, 0.0);
        }
    }
    out.extend(frame_stats(&frametimes_ms[start..]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn steady_frames_give_the_same_average_and_low() {
        let s = frame_stats(&[10.0; 100]).unwrap();
        assert_eq!(s.frames, 100);
        assert!((s.avg_fps - 100.0).abs() < 1e-9);
        assert!((s.low1_fps - 100.0).abs() < 1e-9);
        assert!((s.avg_frametime_ms - 10.0).abs() < 1e-9);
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
    fn what_is_not_a_time_does_not_count() {
        assert_eq!(frame_stats(&[]), None);
        assert_eq!(frame_stats(&[0.0, -1.0, f64::NAN, f64::INFINITY]), None);
        let s = frame_stats(&[f64::NAN, 20.0, 0.0]).unwrap();
        assert_eq!(s.frames, 1);
        assert!((s.avg_fps - 50.0).abs() < 1e-9);
    }
}
