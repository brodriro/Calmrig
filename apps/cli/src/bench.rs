//! `framerush bench` (solo Windows): prueba A/B en una sola sesión de juego. Una captura antes y
//! otra después no sirve: entre capturas iguales de CS2 hubo 95 y 106 FPS, más que el efecto de
//! cualquier ajuste. Aquí se alternan A (sin cambios, tras restaurar) y B (el plan de `apply`)
//! ronda a ronda y se compara cada lado con su dispersión ([`framerush_core::compare`]).
//!
//! Una sola plataforma para todo: si algo pide admin (el plan de B o PresentMon), el helper
//! elevado se abre una vez y sirve para cada apply, restauración y captura. El juego nunca se
//! relanza; una captura en la que el juego no estuvo siempre en primer plano se descarta.
//!
//! Con `--hotkey` cada captura empieza cuando el usuario pulsa esa tecla al arrancar un recorrido
//! (un mapa de benchmark): así A y B miden siempre el mismo tramo, sin salir del juego.
//!
//! Ctrl+C corta la prueba en cualquier espera (calentamiento, tecla o captura): se restaura el
//! equipo y se muestra el resumen de lo capturado hasta entonces.

use super::{
    ApplyArgs, Native, Op, apply_with, find_game, helper_exe, needs_helper, print_report, run_on,
    store,
};
use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use framerush_core::{
    Comparison, FrameStats, JournalStore, Level, Report, STUTTER_FACTOR, Verdict, compare,
    compare_lower, game_running,
};
use framerush_platform::{
    FrameSample, GlobalHotkey, Helper, PlatformError, ProcessControl, ProcessInfo, Target, beep,
    scan_processes,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Cada cuánto se mira la ventana en primer plano durante una captura.
const FOCUS_EVERY: Duration = Duration::from_millis(500);
/// Intentos de una captura cuando el juego no está en primer plano.
const MAX_ATTEMPTS: u32 = 3;
/// Cuánto se espera la tecla antes de dar la prueba por abandonada.
const HOTKEY_WAIT: Duration = Duration::from_secs(15 * 60);
/// Pitidos (Hz, ms): listo (suena dos veces), tecla antes de tiempo y captura hecha.
const BEEP_READY: (u32, u32) = (1000, 150);
const BEEP_EARLY: (u32, u32) = (300, 400);
const BEEP_DONE: (u32, u32) = (600, 300);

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
    /// Sincroniza cada captura con un recorrido (p. ej. un mapa de benchmark): tras aplicar o
    /// restaurar y esperar `--warmup` suena un pitido doble; arranca el recorrido y pulsa esta
    /// tecla (F1 a F11) sin salir del juego. Cada captura dura `--seconds` desde la pulsación.
    #[arg(long, value_name = "F1..F11", value_parser = parse_function_key)]
    hotkey: Option<u8>,
}

/// `F9` → 9. Solo F1 a F11: F12 la reserva el depurador de Windows.
fn parse_function_key(s: &str) -> std::result::Result<u8, String> {
    s.strip_prefix(['F', 'f'])
        .and_then(|n| n.parse::<u8>().ok())
        .filter(|n| (1..=11).contains(n))
        .ok_or_else(|| format!("«{s}» no vale: usa una tecla de F1 a F11"))
}

/// La tecla de inicio: solo cuenta tras el pitido de listo; antes suena un pitido grave.
struct Trigger {
    key: u8,
    armed: Arc<AtomicBool>,
    pressed: mpsc::Receiver<()>,
    _hotkey: GlobalHotkey,
}

impl Trigger {
    fn new(key: u8) -> Result<Self> {
        let armed = Arc::new(AtomicBool::new(false));
        let (tx, pressed) = mpsc::channel();
        let flag = Arc::clone(&armed);
        let hotkey = GlobalHotkey::register(key, move || {
            if flag.swap(false, Ordering::SeqCst) {
                let _ = tx.send(());
            } else {
                let _ = beep(BEEP_EARLY.0, BEEP_EARLY.1);
            }
        })
        .context("no se pudo preparar la tecla de inicio")?;
        Ok(Self {
            key,
            armed,
            pressed,
            _hotkey: hotkey,
        })
    }

    /// Pitido doble y espera a la tecla; Ctrl+C (`stop`) corta la espera.
    fn wait(&self, stop: &Stop) -> Result<()> {
        while self.pressed.try_recv().is_ok() {}
        for _ in 0..2 {
            let _ = beep(BEEP_READY.0, BEEP_READY.1);
        }
        println!(
            "Listo: arranca el recorrido y pulsa F{} en el mismo momento.",
            self.key
        );
        self.armed.store(true, Ordering::SeqCst);
        let got = self.wait_pressed(stop);
        self.armed.store(false, Ordering::SeqCst);
        got
    }

    fn wait_pressed(&self, stop: &Stop) -> Result<()> {
        let deadline = Instant::now() + HOTKEY_WAIT;
        while Instant::now() < deadline {
            stop.check()?;
            match self.pressed.recv_timeout(TICK) {
                Ok(()) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        bail!(
            "nadie pulsó F{} en {} min: se corta la prueba",
            self.key,
            HOTKEY_WAIT.as_secs() / 60
        )
    }
}

/// Cada cuánto miran las esperas largas (calentamiento, tecla, captura) si se pulsó Ctrl+C.
const TICK: Duration = Duration::from_millis(100);

/// Se pulsó Ctrl+C: la prueba se corta y se restaura el equipo.
#[derive(Debug)]
struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("prueba cortada con Ctrl+C")
    }
}

impl std::error::Error for Interrupted {}

/// Ctrl+C pulsado (lo marca el manejador de `ctrlc`).
#[derive(Debug, Clone, Default)]
struct Stop(Arc<AtomicBool>);

impl Stop {
    /// Instala el manejador de Ctrl+C del proceso (`SetConsoleCtrlHandler` vía `ctrlc`): desde
    /// ahí Ctrl+C ya no mata el proceso, solo marca la parada.
    fn on_ctrl_c() -> Result<Self> {
        let stop = Self::default();
        let flag = Arc::clone(&stop.0);
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .context("no se pudo instalar el manejador de Ctrl+C")?;
        Ok(stop)
    }

    fn check(&self) -> Result<()> {
        if self.0.load(Ordering::SeqCst) {
            return Err(Interrupted.into());
        }
        Ok(())
    }

    /// Duerme `d` mirando Ctrl+C cada [`TICK`].
    fn sleep(&self, d: Duration) -> Result<()> {
        let deadline = Instant::now() + d;
        loop {
            self.check()?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(TICK));
        }
    }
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
    /// El helper elevado, si ya se abrió (sus copias comparten la conexión).
    helper: Option<Helper>,
    trigger: Option<Trigger>,
    stop: Stop,
}

impl Bench {
    fn elevate(&mut self) -> Result<()> {
        if self.helper.is_none() {
            println!("Hace falta admin: se abre el helper elevado (UAC) para toda la prueba.");
            let helper = Helper::launch(&helper_exe()?).context("no se pudo abrir el helper")?;
            self.platform = Native::with_helper(helper.clone());
            self.helper = Some(helper);
        }
        Ok(())
    }

    fn run(&mut self, op: Op<'_>) -> Result<Report> {
        if self.helper.is_none() && needs_helper(&op)? {
            self.elevate()?;
        }
        run_on(&self.platform, op)
    }

    /// Captura con PresentMon; si la sesión ETW da acceso denegado, se eleva y se repite.
    fn capture(&mut self, game: &Target, seconds: u32) -> Result<Vec<FrameSample>> {
        match self.capture_once(game, seconds)? {
            Err(PlatformError::AccessDenied(_)) if self.helper.is_none() => {
                self.elevate()?;
                self.capture_once(game, seconds)?
            }
            other => other,
        }
        .context("la medición falló")
    }

    /// Una captura en un hilo aparte para que Ctrl+C no tenga que esperar a que acabe. Si se
    /// corta, la captura sigue sola hasta su fin (PresentMon para con `--timed`) y se descarta.
    fn capture_once(
        &self,
        game: &Target,
        seconds: u32,
    ) -> Result<std::result::Result<Vec<FrameSample>, PlatformError>> {
        let platform = match &self.helper {
            Some(helper) => Native::with_helper(helper.clone()),
            None => Native::new(),
        };
        let target = game.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(platform.capture_frames(&target, seconds));
        });
        loop {
            match rx.recv_timeout(TICK) {
                Ok(frames) => return Ok(frames),
                Err(mpsc::RecvTimeoutError::Timeout) => self.stop.check()?,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("la medición se cortó sin resultado")
                }
            }
        }
    }

    /// Captura y dice si `game` estuvo en primer plano en todas las muestras.
    fn capture_focused(&mut self, game: &Target, seconds: u32) -> Result<(Vec<FrameSample>, bool)> {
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
        apply_with(&args.apply, None, false, |_| {
            bail!("sin --yes no se aplica")
        })?;
        return Ok(());
    }
    println!(
        "Deja el juego en primer plano durante toda la prueba. Ctrl+C la corta y restaura el \
         equipo; si algo falla, `framerush revert` lo deja como estaba."
    );
    let stop = Stop::on_ctrl_c()?;
    let trigger = args.hotkey.map(Trigger::new).transpose()?;
    if let Some(key) = args.hotkey {
        println!(
            "Con cada pitido doble, arranca el recorrido y pulsa F{key}. Un pitido grave es que \
             pulsaste antes de tiempo; uno medio al final, que la captura terminó."
        );
    }

    let mut session = Bench {
        platform: Native::new(),
        helper: None,
        trigger,
        stop,
    };
    let mut captures = Captures::default();
    // Una captura corta antes de empezar: si PresentMon pide admin, el UAC sale ahora y no a
    // mitad de la prueba.
    let result = session
        .capture(&game.target, 1)
        .and_then(|_| rounds(&mut session, args, &game, &mut captures))
        .map_err(|e| {
        // Si el juego ya no es el de al empezar, el fallo (p. ej. «el PID ya pertenece a otro
        // proceso») es consecuencia de eso: se dice la causa. Ctrl+C se queda como está.
        if !e.is::<Interrupted>() && game_gone(&game.target) {
            tracing::warn!(game = %game.name, error = %format!("{e:#}"), "bench: el juego se cerró");
            GameClosed.into()
        } else {
            e
        }
    });
    println!("\nRestaurando el equipo…");
    let restored = session.run(Op::Revert).map(|r| print_report(&r));
    print_summary(&captures, args.apply.level);
    outcome(result, restored)
}

/// El juego ya no es el proceso del principio de la prueba: se cerró o se reinició.
#[derive(Debug)]
struct GameClosed;

impl std::fmt::Display for GameClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("el juego se cerró o se reinició durante la prueba")
    }
}

impl std::error::Error for GameClosed {}

/// `true` si `game` (PID e inicio) ya no está entre los procesos. Un escaneo fallido no cuenta
/// como juego cerrado.
fn game_gone(game: &Target) -> bool {
    scan_processes().is_ok_and(|p| !game_running(std::slice::from_ref(game), &p))
}

/// Resultado de la prueba según cómo acabaron las rondas y la restauración final.
fn outcome(result: Result<()>, restored: Result<()>) -> Result<()> {
    match (result, restored) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) if e.is::<GameClosed>() => Err(anyhow!(
            "{e}: el equipo se restauró y el resumen solo tiene lo capturado hasta entonces. \
             Repite `framerush bench` sin cerrar el juego"
        )),
        (Err(e), Ok(())) if e.is::<Interrupted>() => Err(anyhow!(
            "{e}: el equipo se restauró y el resumen es parcial (solo lo capturado hasta entonces)"
        )),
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
            session.stop.check()?;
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
                    apply_with(&args.apply, None, false, |op| session.run(op))?
                        .context("B no aplica nada: no hay nada que comparar")?;
                }
            }
            let stats = measure(session, args, game)?;
            println!("{side:?} ronda {round}: {}", capture_line(&stats));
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
        session.stop.sleep(Duration::from_secs(args.warmup))?;
        if let Some(trigger) = &session.trigger {
            trigger.wait(&session.stop)?;
        }
        println!("Midiendo {} s…", args.seconds);
        let captured = session.capture_focused(&game.target, args.seconds);
        // Lo capturado con el juego cerrando no vale aunque PresentMon no fallara.
        let interrupted = matches!(&captured, Err(e) if e.is::<Interrupted>());
        if !interrupted && game_gone(&game.target) {
            return Err(GameClosed.into());
        }
        let (frames, focused) = captured?;
        if session.trigger.is_some() {
            let _ = beep(BEEP_DONE.0, BEEP_DONE.1);
        }
        if !focused {
            println!(
                "El juego no estuvo en primer plano toda la captura: se descarta ({attempt}/{MAX_ATTEMPTS})."
            );
            tracing::warn!(game = %game.name, attempt, "captura de bench descartada: sin foco");
            continue;
        }
        return framerush_core::sample_stats(&frames).with_context(|| {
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

/// Una captura en una línea: FPS, lows, tirones y, si PresentMon los dio, ms de CPU y GPU ocupada.
fn capture_line(s: &FrameStats) -> String {
    let busy = |ms: Option<f64>| ms.map_or_else(|| "—".to_owned(), |v| format!("{v:.1} ms"));
    format!(
        "FPS medio {:.1} · 1 % low {:.1} · 0,1 % low {:.1} · tirones {} · CPU ocupada {} · \
         GPU ocupada {}",
        s.avg_fps,
        s.low1_fps,
        s.low01_fps,
        s.stutters,
        busy(s.avg_cpu_busy_ms),
        busy(s.avg_gpu_busy_ms)
    )
}

/// Los valores de una métrica en todas las capturas de un lado; `None` si falta en alguna.
fn metric(v: &[FrameStats], f: impl Fn(&FrameStats) -> Option<f64>) -> Option<Vec<f64>> {
    v.iter().map(f).collect()
}

/// Tabla final: cada métrica con media ± sd de cada lado, Δ y veredicto.
fn print_summary(captures: &Captures, level: Level) {
    type Pick = fn(&FrameStats) -> Option<f64>;
    // (etiqueta, más es mejor, valor)
    let rows: [(&str, bool, Pick); 6] = [
        ("FPS medio", true, |s| Some(s.avg_fps)),
        ("1 % low", true, |s| Some(s.low1_fps)),
        ("0,1 % low", true, |s| Some(s.low01_fps)),
        ("Tirones", false, |s| Some(s.stutters as f64)),
        ("CPU ocupada ms", false, |s| s.avg_cpu_busy_ms),
        ("GPU ocupada ms", false, |s| s.avg_gpu_busy_ms),
    ];
    println!(
        "
Resultado ({} capturas A, {} B; B = nivel {level})",
        captures.a.len(),
        captures.b.len()
    );
    println!(
        "{:<LABEL$} {:>16} {:>16} {:>8} {:>8}  Veredicto",
        "", "A", "B", "Δ", "Δ %"
    );
    for (label, higher_is_better, pick) in rows {
        let cmp = if higher_is_better {
            compare
        } else {
            compare_lower
        };
        let result = metric(&captures.a, pick)
            .zip(metric(&captures.b, pick))
            .and_then(|(a, b)| cmp(&a, &b));
        tracing::info!(metric = label, ?result, "resultado de bench");
        println!("{}", summary_row(label, result));
    }
    println!(
        "Tirón: un fotograma que tarda más de {STUTTER_FACTOR} veces la mediana de su captura. \
         En tirones y ms ocupados, menos es mejor."
    );
}

/// Ancho de la columna de etiquetas.
const LABEL: usize = 14;

fn summary_row(label: &str, c: Option<Comparison>) -> String {
    let Some(c) = c else {
        return format!(
            "{label:<LABEL$} no concluye: hacen falta al menos 2 capturas por lado con este dato"
        );
    };
    let side = |s: framerush_core::SideStats| format!("{:.1} ± {:.1}", s.mean, s.sd);
    let pct = c
        .delta_pct
        .map_or_else(|| "—".to_owned(), |p| format!("{p:+.1}%"));
    format!(
        "{label:<LABEL$} {:>16} {:>16} {:>+8.1} {:>8}  {}",
        side(c.a),
        side(c.b),
        c.delta,
        pct,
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
    fn only_f1_to_f11_are_accepted_as_hotkey() {
        assert_eq!(parse_function_key("F9"), Ok(9));
        assert_eq!(parse_function_key("f1"), Ok(1));
        assert_eq!(parse_function_key("F11"), Ok(11));
        for bad in ["F12", "F0", "9", "G9", "F"] {
            assert!(parse_function_key(bad).is_err(), "{bad}");
        }
    }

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
        let zero = summary_row("Tirones", compare_lower(&[0.0, 0.0], &[4.0, 6.0]));
        assert!(zero.contains("—") && zero.ends_with("empeora"), "{zero}");
    }

    #[test]
    fn a_closed_game_says_so_and_that_the_pc_was_restored() {
        let msg = outcome(Err(GameClosed.into()), Ok(()))
            .unwrap_err()
            .to_string();
        assert!(msg.contains("el juego se cerró o se reinició"), "{msg}");
        assert!(msg.contains("el equipo se restauró"), "{msg}");
        assert!(msg.contains("sin cerrar el juego"), "{msg}");
        // Si la restauración falla, no se dice que se restauró.
        let failed = outcome(Err(GameClosed.into()), Err(anyhow!("x")));
        let failed = format!("{:#}", failed.unwrap_err());
        assert!(!failed.contains("se restauró"), "{failed}");
        assert!(failed.contains("framerush revert"), "{failed}");
        assert!(outcome(Ok(()), Ok(())).is_ok());
    }

    #[test]
    fn ctrl_c_cuts_waits_and_says_the_summary_is_partial() {
        let stop = Stop::default();
        assert!(stop.check().is_ok());
        assert!(stop.sleep(Duration::from_millis(1)).is_ok());
        stop.0.store(true, Ordering::SeqCst);
        let started = Instant::now();
        let err = stop.sleep(Duration::from_secs(60)).unwrap_err();
        assert!(err.is::<Interrupted>());
        assert!(started.elapsed() < Duration::from_secs(5));
        let msg = outcome(Err(Interrupted.into()), Ok(()))
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("Ctrl+C") && msg.contains("se restauró"),
            "{msg}"
        );
        assert!(msg.contains("parcial"), "{msg}");
    }
}
