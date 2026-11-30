//! Resumen de «Medir» (`perf-measure`, It3.1) con el método de `framerush bench`: la UI alterna
//! capturas A (equipo restaurado) y B (lo marcado, aplicado) en la misma sesión del juego y aquí
//! se compara cada métrica con su dispersión ([`compare`] o [`compare_lower`]).

use framerush_core::{Comparison, compare, compare_lower};
use serde::{Deserialize, Serialize};

/// Lo que se compara de una captura: los campos de `FrameStats` (en camelCase) que devuelve
/// `measure_fps` y la UI manda de vuelta.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    avg_fps: f64,
    low1_fps: f64,
    low01_fps: f64,
    avg_frametime_ms: f64,
    stutters: f64,
    avg_cpu_busy_ms: Option<f64>,
    avg_gpu_busy_ms: Option<f64>,
}

/// Una métrica: `metric` es el campo de `FrameStats` (la UI pone la etiqueta y el formato).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    metric: &'static str,
    higher_is_better: bool,
    /// `None` si no concluye: menos de 2 capturas por lado con este dato.
    comparison: Option<Comparison>,
}

type Pick = fn(&Sample) -> Option<f64>;

/// (campo, más es mejor, valor). FPS y lows con [`compare`]; frametime, tirones y ms ocupados
/// con [`compare_lower`].
const METRICS: [(&str, bool, Pick); 7] = [
    ("avgFps", true, |s| Some(s.avg_fps)),
    ("low1Fps", true, |s| Some(s.low1_fps)),
    ("low01Fps", true, |s| Some(s.low01_fps)),
    ("avgFrametimeMs", false, |s| Some(s.avg_frametime_ms)),
    ("stutters", false, |s| Some(s.stutters)),
    ("avgCpuBusyMs", false, |s| s.avg_cpu_busy_ms),
    ("avgGpuBusyMs", false, |s| s.avg_gpu_busy_ms),
];

/// Cada métrica de B frente a A. Una métrica que falta en alguna captura (p. ej. la CPU
/// ocupada si PresentMon no la dio) no concluye: nunca se rellena con 0.
pub fn summary(a: &[Sample], b: &[Sample]) -> Vec<Row> {
    let values = |side: &[Sample], pick: Pick| side.iter().map(pick).collect::<Option<Vec<_>>>();
    METRICS
        .iter()
        .map(|&(metric, higher_is_better, pick)| {
            let cmp = if higher_is_better {
                compare
            } else {
                compare_lower
            };
            let comparison = values(a, pick)
                .zip(values(b, pick))
                .and_then(|(a, b)| cmp(&a, &b));
            Row {
                metric,
                higher_is_better,
                comparison,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use framerush_core::Verdict;

    fn sample(fps: f64, stutters: f64, cpu: Option<f64>) -> Sample {
        Sample {
            avg_fps: fps,
            low1_fps: fps * 0.7,
            low01_fps: fps * 0.5,
            avg_frametime_ms: 1000.0 / fps,
            stutters,
            avg_cpu_busy_ms: cpu,
            avg_gpu_busy_ms: None,
        }
    }

    fn row<'a>(rows: &'a [Row], metric: &str) -> &'a Row {
        rows.iter().find(|r| r.metric == metric).unwrap()
    }

    #[test]
    fn more_fps_is_better_and_fewer_stutters_too() {
        let a = [
            sample(100.0, 10.0, Some(5.0)),
            sample(102.0, 12.0, Some(5.2)),
        ];
        let b = [sample(120.0, 2.0, Some(4.0)), sample(122.0, 3.0, Some(4.1))];
        let rows = summary(&a, &b);
        let fps = row(&rows, "avgFps").comparison.unwrap();
        assert_eq!(fps.verdict, Verdict::Mejora);
        assert!((fps.delta - 20.0).abs() < 1e-9);
        assert_eq!(
            row(&rows, "stutters").comparison.unwrap().verdict,
            Verdict::Mejora
        );
        assert_eq!(
            row(&rows, "avgFrametimeMs").comparison.unwrap().verdict,
            Verdict::Mejora
        );
        assert_eq!(
            row(&rows, "avgCpuBusyMs").comparison.unwrap().verdict,
            Verdict::Mejora
        );
    }

    #[test]
    fn a_missing_value_or_a_single_capture_does_not_conclude() {
        let a = [sample(100.0, 1.0, Some(5.0)), sample(101.0, 1.0, None)];
        let b = [sample(100.0, 1.0, Some(5.0)), sample(101.0, 1.0, Some(5.0))];
        let rows = summary(&a, &b);
        assert!(row(&rows, "avgCpuBusyMs").comparison.is_none());
        assert!(row(&rows, "avgGpuBusyMs").comparison.is_none());
        assert!(row(&rows, "avgFps").comparison.is_some());
        let one = summary(&a[..1], &b[..1]);
        assert!(one.iter().all(|r| r.comparison.is_none()));
    }

    #[test]
    fn it_reads_what_measure_fps_sends() {
        let json = r#"{"frames":10,"avgFps":100.5,"low1Fps":80.0,"low01Fps":60.0,
            "avgFrametimeMs":9.95,"stutters":3,"avgCpuBusyMs":null,"avgGpuBusyMs":4.2,
            "bound":"gpu"}"#;
        let s: Sample = serde_json::from_str(json).unwrap();
        assert_eq!(s.stutters, 3.0);
        assert_eq!(s.avg_cpu_busy_ms, None);
        assert_eq!(s.avg_gpu_busy_ms, Some(4.2));
    }
}
