//! `framerush bench` (solo Windows): prueba A/B en una sola sesión de juego. Una captura antes y
//! otra después no sirve: entre capturas iguales de CS2 hubo 95 y 106 FPS, más que el efecto de
//! cualquier ajuste. Aquí se alternan A (sin cambios, tras restaurar) y B (el plan de `apply`)
//! ronda a ronda y se compara cada lado con su dispersión ([`framerush_core::compare`]).
//!
//! Una sola plataforma para todo: si algo pide admin (el plan de B o PresentMon), el helper
//! elevado se abre una vez y sirve para cada apply, restauración y captura. El juego nunca se
//! relanza; una captura en la que el juego no estuvo siempre en primer plano se descarta.

use super::{
    ApplyArgs, Native, Op, apply_with, find_game, helper_exe, needs_helper, print_report, run_on,
    store,
};
use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use framerush_core::{Comparison, FrameStats, JournalStore, Level, Report, Verdict, compare};
use framerush_platform::{PlatformError, ProcessControl, ProcessInfo, Target, scan_processes};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Cada cuánto se mira la ventana en primer plano durante una captura.
const FOCUS_EVERY: Duration = Duration::from_millis(500);
/// Intentos de una captura cuando el juego no está en primer plano.
const MAX_ATTEMPTS: u32 = 3;

#[derive(Debug, Args)]
pub(super) struct BenchArgs {
    /// La configuración B: las mismas opciones que `apply` (`--game` es obligatorio).
    #[command(flatten)]
    apply: ApplyArgs,
    /// Rondas A + B (al menos 2: con una sola captura por lado no hay ruido con el que comparar).
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(2..))]
    rounds: u32,
    /// Duración de cada captura, en segundos.
    #[arg(long, default_value_t = 30)]
    seconds: u32,
    /// Segundos de espera tras aplicar o restaurar antes de medir (no se miden).
    #[arg(long, default_value_t = 10)]
    warmup: u64,
}

/// Lado de la prueba.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// Sin cambios (estado restaurado).
    A,
    /// Con el plan de `apply`.
    B,
}

/// Plataforma de toda la prueba; pasa a llevar el helper la primera vez que algo lo pide.
struct Bench {
    platform: Native,
    elevated: bool,
}

impl Bench {
    fn elevate(&mut self) -> Result<()> {
        if !self.elevated {
            println!("Hace falta admin: se abre el helper elevado (UAC) para toda la prueba.");
            let helper = framerush_platform::Helper::launch(&helper_exe()?)
                .context("no se pudo abrir el helper")?;
            self.platform = Native::with_helper(helper);
            self.elevated = true;
        }
        Ok(())
    }

    fn run(&mut self, op: Op<'_>) -> Result<Report> {
        if !self.elevated && needs_helper(&op)? {
            self.elevate()?;
        }
        run_on(&self.platform, op)
    }

    /// Captura con PresentMon; si la sesión ETW da acceso denegado, se eleva y se repite.
    fn capture(&mut self, game: &Target, seconds: u32) -> Result<Vec<f64>> {
        match self.platform.capture_frametimes(game, seconds) {
            Err(PlatformError::AccessDenied(_)) if !self.elevated => {
                self.elevate()?;
                self.platform.capture_frametimes(game, seconds)
            }
            other => other,
        }
        .context("la medición falló")
    }

    /// Captura y dice si `game` estuvo en primer plano en todas las muestras.
    fn capture_focused(&mut self, game: &Target, seconds: u32) -> Result<(Vec<f64>, bool)> {
        let stop = Arc::new(AtomicBool::new(false));
        let watching = Arc::clone(&stop);
        let pid = game.pid;
        let watcher = std::thread::spawn(move || {
            let platform = Native::new();
            let mut always = true;
            while !watching.load(Ordering::Relaxed) {
                // Una lectura fallida cuenta como fuera de primer plano.
                if !matches!(platform.foreground(), Ok(Some(t)) if t.pid == pid) {
                    always = false;
                }
                std::thread::sleep(FOCUS_EVERY);
            }
            always
        });
        let frames = self.capture(game, seconds);
        stop.store(true, Ordering::Relaxed);
        let focused = watcher
            .join()
            .map_err(|_| anyhow!("falló la vigilancia del primer plano"))?;
        Ok((frames?, focused))
    }
}

/// Lo medido: las estadísticas de cada captura de A y de B.
#[derive(Debug, Default)]
struct Captures {
    a: Vec<FrameStats>,
    b: Vec<FrameStats>,
}

pub(super) fn bench(args: &BenchArgs) -> Result<()> {
    let Some(query) = args.apply.game.game.as_deref() else {
        bail!("bench necesita el juego abierto: indica --game <exe|pid>");
    };
    if store()?.load()?.is_open() {
        bail!(
            "hay una sesión abierta: restáurala con `framerush revert` antes de medir (A tiene \
             que ser el equipo sin cambios)"
        );
    }
    let processes = scan_processes().context("no se pudo listar los procesos")?;
    let game = find_game(&processes, query)?;
    if !Native::new().frame_capture_available() {
        bail!("no se puede medir: PresentMon no está junto a FrameRush (reinstálalo)");
    }
    let per_step = args.warmup + u64::from(args.seconds);
    println!(
        "Prueba A/B en {} (PID {}): {} rondas de A (sin cambios) y B (nivel {}), {} s de espera \
         y {} s de captura cada una (unos {} min). El juego no se relanza.",
        game.name,
        game.target.pid,
        args.rounds,
        args.apply.level,
        args.warmup,
        args.seconds,
        (per_step * 2 * u64::from(args.rounds)).div_ceil(60)
    );
    if args.apply.level == Level::Extremo {
        println!(
            "Aviso: en Extremo, cerrar procesos no se deshace; las rondas A siguientes no los \
             recuperan."
        );
    }
    if !args.apply.yes {
        println!("Sin --yes no se aplica ni se mide. Plan de B:\n");
        apply_with(&args.apply, None, |_| bail!("sin --yes no se aplica"))?;
        return Ok(());
    }
    println!(
        "Deja el juego en primer plano durante toda la prueba. Si se corta, `framerush revert` \
         deja el equipo como estaba."
    );

    let mut session = Bench {
        platform: Native::new(),
        elevated: false,
    };
    // Una captura corta antes de empezar: si PresentMon pide admin, el UAC sale ahora y no a
    // mitad de la prueba.
    session.capture(&game.target, 1)?;

    let mut captures = Captures::default();
    let result = rounds(&mut session, args, &game, &mut captures);
    println!("\nRestaurando el equipo…");
    let restored = session.run(Op::Revert).map(|r| print_report(&r));
    print_summary(&captures, args.apply.level);
    match (result, restored) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) => Err(e),
        (Ok(()), Err(r)) => Err(r.context("no se pudo restaurar: usa `framerush revert`")),
        (Err(e), Err(r)) => Err(e.context(format!(
            "y la restauración también falló ({r:#}): usa `framerush revert`"
        ))),
    }
}

/// A, B, A, B… durante `args.rounds` rondas.
fn rounds(
    session: &mut Bench,
    args: &BenchArgs,
    game: &ProcessInfo,
    captures: &mut Captures,
) -> Result<()> {
    for round in 1..=args.rounds {
        for side in [Side::A, Side::B] {
            println!(
                "\nRonda {round}/{} · {}",
                args.rounds,
                side_name(side, args.apply.level)
            );
            match side {
                Side::A => {
                    let report = session.run(Op::Revert)?;
                    print_report(&report);
                    if report.failed() > 0 {
                        bail!("no se pudo restaurar todo: A no sería el equipo sin cambios");
                    }
                }
                Side::B => {
                    apply_with(&args.apply, None, |op| session.run(op))?
                        .context("B no aplica nada: no hay nada que comparar")?;
                }
            }
            let stats = measure(session, args, game)?;
            println!(
                "{side:?} ronda {round}: FPS medio {:.1} · 1 % low {:.1}",
                stats.avg_fps, stats.low1_fps
            );
            tracing::info!(game = %game.name, round, side = ?side, ?stats, "captura de bench");
            match side {
                Side::A => captures.a.push(stats),
                Side::B => captures.b.push(stats),
            }
        }
    }
    Ok(())
}

/// Espera `--warmup` y captura; si el juego no estuvo en primer plano, se descarta y se repite.
fn measure(session: &mut Bench, args: &BenchArgs, game: &ProcessInfo) -> Result<FrameStats> {
    for attempt in 1..=MAX_ATTEMPTS {
        println!("Esperando {} s antes de medir…", args.warmup);
        std::thread::sleep(Duration::from_secs(args.warmup));
        println!("Midiendo {} s…", args.seconds);
        let (frames, focused) = session.capture_focused(&game.target, args.seconds)?;
        if !focused {
            println!(
                "El juego no estuvo en primer plano toda la captura: se descarta ({attempt}/{MAX_ATTEMPTS})."
            );
            tracing::warn!(game = %game.name, attempt, "captura de bench descartada: sin foco");
            continue;
        }
        return framerush_core::frame_stats(&frames).with_context(|| {
            format!(
                "PresentMon no registró ningún fotograma de {} en {} s",
                game.name, args.seconds
            )
        });
    }
    bail!(
        "el juego no estuvo en primer plano en {MAX_ATTEMPTS} capturas seguidas: deja el juego \
         delante durante la prueba"
    )
}

fn side_name(side: Side, level: Level) -> String {
    match side {
        Side::A => "A (sin cambios)".to_owned(),
        Side::B => format!("B (nivel {level})"),
    }
}

/// Tabla final: FPS medio y 1 % low de cada lado, Δ y veredicto.
fn print_summary(captures: &Captures, level: Level) {
    let avg = |v: &[FrameStats]| v.iter().map(|s| s.avg_fps).collect::<Vec<_>>();
    let low = |v: &[FrameStats]| v.iter().map(|s| s.low1_fps).collect::<Vec<_>>();
    let fps = compare(&avg(&captures.a), &avg(&captures.b));
    let low1 = compare(&low(&captures.a), &low(&captures.b));
    tracing::info!(
        a = captures.a.len(),
        b = captures.b.len(),
        ?fps,
        ?low1,
        "resultado de bench"
    );
    println!(
        "\nResultado ({} capturas A, {} B; B = nivel {level})",
        captures.a.len(),
        captures.b.len()
    );
    println!(
        "{:<10} {:>16} {:>16} {:>8} {:>8}  Veredicto",
        "", "A", "B", "Δ", "Δ %"
    );
    println!("{}", summary_row("FPS medio", fps));
    println!("{}", summary_row("1 % low", low1));
}

fn summary_row(label: &str, c: Option<Comparison>) -> String {
    let Some(c) = c else {
        return format!("{label:<10} no concluye: hacen falta al menos 2 capturas por lado");
    };
    let side = |s: framerush_core::SideStats| format!("{:.1} ± {:.1}", s.mean, s.sd);
    format!(
        "{label:<10} {:>16} {:>16} {:>+8.1} {:>+7.1}%  {}",
        side(c.a),
        side(c.b),
        c.delta,
        c.delta_pct,
        verdict_name(c.verdict)
    )
}

fn verdict_name(v: Verdict) -> &'static str {
    match v {
        Verdict::Mejora => "mejora",
        Verdict::Empeora => "empeora",
        Verdict::DentroDelRuido => "dentro del ruido",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_shows_both_sides_the_delta_and_the_verdict() {
        let row = summary_row("FPS medio", compare(&[100.0, 102.0], &[110.0, 112.0]));
        assert!(row.contains("101.0 ± 1.4"), "{row}");
        assert!(row.contains("111.0 ± 1.4"), "{row}");
        assert!(row.contains("+10.0"), "{row}");
        assert!(row.contains("+9.9%"), "{row}");
        assert!(row.ends_with("mejora"), "{row}");
        let none = summary_row("1 % low", compare(&[100.0], &[110.0]));
        assert!(none.contains("no concluye"), "{none}");
    }
}
