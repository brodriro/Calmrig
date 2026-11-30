//! Comparación A/B de mediciones (`framerush bench`): una sola captura antes y otra después no
//! dice nada si la variación entre capturas iguales es mayor que el efecto de un ajuste, así que
//! se comparan varias capturas alternadas de cada lado con su dispersión.

use serde::Serialize;

/// Media y desviación típica muestral de las capturas de un lado.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SideStats {
    pub n: usize,
    pub mean: f64,
    /// Desviación típica muestral (divide entre n − 1).
    pub sd: f64,
}

/// Veredicto de B frente a A, ya orientado: «mejora» es más FPS con [`compare`] y menos tirones
/// o milisegundos con [`compare_lower`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Verdict {
    Mejora,
    Empeora,
    /// |Δ| no supera la mayor de las dos desviaciones típicas.
    DentroDelRuido,
}

/// B frente a A.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Comparison {
    pub a: SideStats,
    pub b: SideStats,
    /// Media de B − media de A.
    pub delta: f64,
    /// `delta` en % de la media de A; `None` si esa media es 0 (p. ej. ningún tirón en A).
    pub delta_pct: Option<f64>,
    pub verdict: Verdict,
}

fn sample(values: &[f64]) -> Option<SideStats> {
    let n = values.len();
    if n < 2 || values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mean = values.iter().sum::<f64>() / n as f64;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
    Some(SideStats {
        n,
        mean,
        sd: var.sqrt(),
    })
}

/// Compara las capturas `b` con las `a` en una métrica en la que más es mejor (FPS, lows). Es
/// «dentro del ruido» si |Δ| ≤ la mayor de las dos desviaciones típicas. `None` si no se puede
/// concluir: menos de 2 valores en algún lado (sin dispersión no hay ruido con el que comparar),
/// algún valor no finito o negativo.
pub fn compare(a: &[f64], b: &[f64]) -> Option<Comparison> {
    compare_with(a, b, true)
}

/// Como [`compare`], para métricas en las que menos es mejor (tirones, ms de CPU o GPU ocupada).
pub fn compare_lower(a: &[f64], b: &[f64]) -> Option<Comparison> {
    compare_with(a, b, false)
}

fn compare_with(a: &[f64], b: &[f64], higher_is_better: bool) -> Option<Comparison> {
    if a.iter().chain(b).any(|v| *v < 0.0) {
        return None;
    }
    let (a, b) = (sample(a)?, sample(b)?);
    let delta = b.mean - a.mean;
    let verdict = if delta.abs() <= a.sd.max(b.sd) {
        Verdict::DentroDelRuido
    } else if (delta > 0.0) == higher_is_better {
        Verdict::Mejora
    } else {
        Verdict::Empeora
    };
    Some(Comparison {
        a,
        b,
        delta,
        delta_pct: (a.mean > 0.0).then(|| delta / a.mean * 100.0),
        verdict,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(x: f64, y: f64) -> bool {
        (x - y).abs() < 1e-9
    }

    #[test]
    fn mean_and_sample_standard_deviation() {
        let c = compare(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0], &[5.0, 5.0]).unwrap();
        assert!(close(c.a.mean, 5.0));
        // Varianza muestral 32 / 7.
        assert!(close(c.a.sd, (32.0_f64 / 7.0).sqrt()));
        assert!(close(c.b.sd, 0.0));
        assert_eq!(c.a.n, 8);
    }

    #[test]
    fn a_clear_gain_or_loss_is_a_verdict() {
        let up = compare(&[100.0, 101.0, 99.0], &[110.0, 111.0, 109.0]).unwrap();
        assert_eq!(up.verdict, Verdict::Mejora);
        assert!(close(up.delta, 10.0));
        assert!(close(up.delta_pct.unwrap(), 10.0));
        let down = compare(&[110.0, 111.0, 109.0], &[100.0, 101.0, 99.0]).unwrap();
        assert_eq!(down.verdict, Verdict::Empeora);
        assert!(down.delta < 0.0);
    }

    #[test]
    fn a_delta_within_the_larger_deviation_is_noise() {
        // El caso real de CS2: 95 y 106 entre capturas iguales.
        let c = compare(&[95.0, 106.0, 100.0], &[103.0, 104.0, 102.0]).unwrap();
        assert_eq!(c.verdict, Verdict::DentroDelRuido);
        // Δ igual a la desviación también es ruido.
        let edge = compare(&[8.0, 10.0, 12.0], &[12.0, 12.0]).unwrap();
        assert_eq!(edge.delta, edge.a.sd);
        assert_eq!(edge.verdict, Verdict::DentroDelRuido);
    }

    #[test]
    fn without_two_samples_per_side_it_does_not_conclude() {
        assert_eq!(compare(&[100.0], &[110.0, 111.0]), None);
        assert_eq!(compare(&[100.0, 101.0], &[]), None);
        assert_eq!(compare(&[100.0, f64::NAN], &[110.0, 111.0]), None);
        assert_eq!(compare(&[-1.0, 0.0], &[110.0, 111.0]), None);
    }

    #[test]
    fn fewer_stutters_is_better_and_zero_has_no_percentage() {
        let fewer = compare_lower(&[10.0, 12.0, 11.0], &[3.0, 4.0, 2.0]).unwrap();
        assert_eq!(fewer.verdict, Verdict::Mejora);
        let more = compare_lower(&[3.0, 4.0, 2.0], &[10.0, 12.0, 11.0]).unwrap();
        assert_eq!(more.verdict, Verdict::Empeora);
        let none_in_a = compare_lower(&[0.0, 0.0], &[5.0, 7.0]).unwrap();
        assert_eq!(none_in_a.delta_pct, None);
        assert_eq!(none_in_a.verdict, Verdict::Empeora);
    }
}
