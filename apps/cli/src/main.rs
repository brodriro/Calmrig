//! `framerush`: CLI sobre el mismo núcleo que la GUI.
//!
//! `scan` lista procesos y `plan --level` muestra qué se haría (dry-run, PLAN.md It3.3).
//! `apply` aplica el plan (solo con `--yes`), `undo` deshace el último apply y `revert` toda la
//! sesión. Todo cambio pasa por el journal `session.json` de la carpeta de datos del SO; la variable
//! `FRAMERUSH_DATA_DIR` cambia esa carpeta (tests). `power` lista los planes de energía y `power
//! set` activa uno como un apply más (journal, `undo`). Desde Agresivo, `apply` duplica el plan
//! del nivel como «FrameRush Max» (`custom-power-plan`; `--exclude` lo quita, y
//! `--include cpu-boost-off` le desactiva el turbo de la CPU para bajar la temperatura) y sube cada
//! monitor a su máxima frecuencia (`refresh-rate-max`). `sensors` llega
//! en M2.
//! `turbo` (solo Windows) lanza el juego de Steam, congela el fondo y lo deshace al salir.
//! `bench` (solo Windows) alterna capturas sin cambios (A) y con el plan de `apply` (B; con
//! `--only`, solo los ajustes indicados) en el juego abierto y da un veredicto según el ruido
//! entre capturas.
//!
//! Lo que pide admin lo hace `framerush-helper` (junto al ejecutable), que se abre con UAC solo
//! cuando hace falta: `apply --admin` con ajustes que lo piden, o `undo`/`revert` de cambios
//! hechos así. El helper termina al terminar la CLI.
//!
//! La salida es siempre UTF-8. PowerShell decodifica la salida capturada de un programa con
//! `[Console]::OutputEncoding` (en muchos equipos la página OEM, p. ej. 850), así que para
//! capturarla sin caracteres rotos hay que poner antes
//! `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new()`.
//!
//! El juego se indica con `--game <exe|pid>`: desde una terminal, la ventana en primer plano es
//! la propia terminal. Sin `--game` se usa el juego de Steam en marcha (`RunningAppID`).
//! Las opciones del adaptador del juego (`--tune`, `--lock`, `--fps-cap`, `--bench`) son opt-in
//! y van al juego de `--appid` (aunque esté cerrado) o al de Steam en marcha.

#[cfg(windows)]
mod bench;
mod only;
#[cfg(any(windows, target_os = "linux"))]
mod turbo;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use framerush_core::{
    Action, ApplyRequest, CUSTOM_POWER_PLAN_NAME, Change, EntryStatus, FileStore, GameBoost,
    JournalStore, Lang, Level, MemoryOp, Outcome, Plan, PlanItem, PlanOptions, RefreshRate, Report,
    Scope, Snapshot, StateLine, Subject, defaults, is_protected, persistent_priority_default, plan,
    status_lines, system_state, tweak_requires_reboot, tweak_scope,
};
use framerush_device::{CoreKind, DeviceProfile};
use framerush_platform::{
    DefenderExclusion, Os, PowerPlan, Priority, ProcessInfo, SavedData, SavedValue, Tweak,
    scan_processes,
};
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

/// Plataforma nativa con la que se aplica (en macOS aún no hay motor).
#[cfg(windows)]
type Native = framerush_platform::WindowsPlatform;
#[cfg(target_os = "linux")]
type Native = framerush_platform::LinuxPlatform;
#[cfg(any(windows, target_os = "linux"))]
use turbo::{TurboArgs, turbo};

/// Sube los FPS limitando procesos de fondo por niveles.
#[derive(Debug, Parser)]
#[command(name = "framerush", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Lista los procesos en ejecución.
    Scan,
    /// Muestra el plan de un nivel sin tocar el sistema (dry-run).
    Plan {
        /// normal, agresivo o extremo.
        #[arg(long, default_value_t = Level::default())]
        level: Level,
        /// Muestra el plan como si hubiera elevación (quita los candados del dry-run).
        #[arg(long)]
        admin: bool,
        #[command(flatten)]
        game: GameArgs,
    },
    /// Aplica el plan de un nivel. Sin `--yes` solo lo muestra.
    Apply(ApplyArgs),
    /// Deshace el último `apply`.
    Undo,
    /// Deshace toda la sesión (Restaurar).
    Revert,
    /// Vista Estado: lo que la sesión tiene aplicado, el valor actual de cada ajuste del
    /// sistema, VBS/HVCI, plan de energía, Hz y config de los juegos. No toca el sistema.
    Status {
        /// Salida en JSON (exportable).
        #[arg(long)]
        json: bool,
    },
    /// Temperaturas y ventiladores (R4). Lo que no se puede leer sale como "No disponible".
    Sensors {
        /// Sigue leyendo cada segundo hasta Ctrl+C.
        #[arg(long)]
        watch: bool,
        /// Abre el helper elevado (UAC) para las fuentes que solo se leen con admin, como el
        /// EC de los portátiles gaming de Acer (ventiladores de CPU y GPU).
        #[arg(long)]
        elevate: bool,
    },
    /// Planes de energía del equipo (R5). Sin subcomando, los lista.
    Power {
        #[command(subcommand)]
        command: Option<PowerCommand>,
    },
    /// Turbo (It5.2): lanza el juego de Steam si no está abierto, aplica el nivel congelando en
    /// vez de cerrar, congela cada `--rescan` lo nuevo y lo deshace al cerrar el juego o con
    /// Ctrl+C. Sin `--yes` solo muestra el plan.
    #[cfg(any(windows, target_os = "linux"))]
    Turbo(TurboArgs),
    /// Procesos congelados por otro programa: todos sus hilos suspendidos y no los congeló
    /// FrameRush (p. ej. un script «Turbo» que se cerró sin reanudarlos). Con `--resume` los
    /// reanuda. En Linux y macOS son los parados por una señal (estado `T` o `SSTOP`) y
    /// `--resume` les manda `SIGCONT`.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    Frozen {
        /// Reanudarlos.
        #[arg(long)]
        resume: bool,
    },
    /// Steam: juegos instalados y el que está en marcha (`RunningAppID` o la ventana en primer
    /// plano bajo la carpeta del juego). No toca el sistema.
    Steam,
    /// Mide los FPS de un juego con PresentMon (It3.1): FPS medio, 1 % low y frametime. Sin
    /// admin ni el grupo «Performance Log Users», abre el helper elevado (UAC). No toca el
    /// sistema. En Linux lee el log CSV que MangoHud ya está escribiendo.
    #[cfg(any(windows, target_os = "linux"))]
    Fps {
        /// PID o nombre del exe del juego.
        #[arg(long)]
        game: String,
        /// Duración en segundos (`perf-capture-window`).
        #[arg(long, default_value_t = 60)]
        seconds: u32,
    },
    /// Prueba A/B en el juego abierto: alterna capturas sin cambios (A, tras restaurar) y con
    /// el plan de `apply` (B, las mismas opciones; `--only` lo reduce a esos ajustes) durante
    /// `--rounds` rondas y da, para el FPS medio y el 1 % low, media ± desviación de cada lado, Δ y si es mejora, empeora o queda
    /// dentro del ruido. Necesita `--game` y no arranca con una sesión abierta. Sin `--yes`
    /// solo muestra lo que haría.
    #[cfg(windows)]
    Bench(bench::BenchArgs),
    /// Para el instalador: añade (o quita con `--remove`) la carpeta de este ejecutable al
    /// `PATH` del sistema. Pide admin.
    #[cfg(windows)]
    #[command(hide = true)]
    SystemPath {
        /// Quitarla en vez de añadirla.
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Debug, Subcommand)]
enum PowerCommand {
    /// Lista los planes y marca el activo.
    Get,
    /// Activa un plan durante la sesión (pasa por el journal: `undo` o `revert` lo devuelven).
    Set {
        /// Id del plan (GUID en Windows), como lo muestra `framerush power`.
        id: String,
        /// Confirma el cambio.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Args)]
struct ApplyArgs {
    /// normal, agresivo o extremo.
    #[arg(long, default_value_t = Level::default())]
    level: Level,
    /// Quita los candados de lo que pide admin. Con `--yes`, si algo marcado lo pide, abre el
    /// helper elevado (UAC).
    #[arg(long)]
    admin: bool,
    /// Marca además estas reglas (ids separados por comas), como en el checklist.
    #[arg(long, value_delimiter = ',')]
    include: Vec<String>,
    /// Desmarca estas reglas (ids separados por comas).
    #[arg(long, value_delimiter = ',')]
    exclude: Vec<String>,
    #[command(flatten)]
    game: GameArgs,
    /// Confirma `vbs-hvci-off` (Extremo): baja la seguridad de Windows y, hasta restaurarlo,
    /// dejan de funcionar WSL2, Docker, Hyper-V, Windows Sandbox y los emuladores con WHPX.
    #[arg(long)]
    confirm_compat: bool,
    /// Confirma que se apliquen los cambios.
    #[arg(long)]
    yes: bool,
}

#[derive(Debug, Args)]
struct GameArgs {
    /// Proceso del juego: nombre del ejecutable (cs2.exe) o PID. Sin él se usa el juego de Steam
    /// en marcha (`RunningAppID`), con todos sus procesos. El juego queda fuera del plan.
    #[arg(long)]
    game: Option<String>,
    /// Prioridad del juego (PLAN.md R3, P1).
    #[arg(long, value_enum, default_value_t = GamePriority::Alta)]
    game_priority: GamePriority,
    /// Segunda confirmación para `--game-priority realtime` (nunca se persiste).
    #[arg(long)]
    confirm_realtime: bool,
    /// Desactiva las optimizaciones de pantalla completa solo para el exe del juego (opt-in,
    /// persistente). Puede empeorar juegos DX12 (PLAN.md V10).
    #[arg(long)]
    fso_off: bool,
    /// No aplicar `gpu-preference = alto`, que por defecto hace que el exe del juego use la GPU
    /// de alto rendimiento (persistente, P13). Solo se ofrece en Windows con más de una GPU
    /// detectada (R8).
    #[arg(long)]
    no_gpu_alto: bool,
    /// No registrar el juego en Feral GameMode (`linux-gamemode`, de sesión), que por defecto se
    /// usa si está instalado. Solo Linux.
    #[arg(long)]
    no_gamemode: bool,
    /// `cpu-affinity` (opt-in, de sesión): CPU lógicas para el juego, como `2,3,6-11`, o `auto`
    /// para `cpu-affinity-cores` del equipo. Con anticheat se rechaza (P2).
    #[arg(long, value_name = "CPUS|auto")]
    affinity: Option<String>,
    /// Juego de Steam para las opciones del adaptador (`--tune`, `--lock`, `--fps-cap`,
    /// `--bench`), aunque esté cerrado. Sin él, el juego de Steam en marcha.
    #[arg(long)]
    appid: Option<u32>,
    /// `game-config-tune` (opt-in, persistente): ajustes de vídeo recomendados según el equipo.
    /// Mejor con el juego cerrado: al salir puede reescribir su config.
    #[arg(long)]
    tune: bool,
    /// `game-config-lock`: con `--tune`, la config de vídeo queda de solo lectura.
    #[arg(long)]
    lock: bool,
    /// `fps-cap`: escribe el cfg propio del juego con este tope (0 = sin tope). Se carga con
    /// las opciones de lanzamiento que muestra `plan`.
    #[arg(long, value_name = "FPS")]
    fps_cap: Option<u32>,
    /// `bench-cfg`: cfg de medición del juego.
    #[arg(long)]
    bench: bool,
    /// `resolution-override`: resolución del juego, como `1280x960`; tiene que ser un modo del
    /// monitor principal. Va a la config del juego (no cambia el escritorio).
    #[arg(long, value_name = "ANCHOxALTO")]
    resolution: Option<String>,
    /// `defender-exclusions` (opt-in, persistente, pide `--admin`): excluye de Microsoft
    /// Defender la carpeta del juego de Steam (`--appid` o el abierto) y sus exes en marcha.
    /// Solo con Defender como antivirus activo; nunca se desactiva Defender.
    #[arg(long)]
    defender_exclusions: bool,
}

impl GameArgs {
    /// Alguna opción del adaptador del juego (todas opt-in en la CLI).
    fn wants_adapter(&self) -> bool {
        self.tune || self.lock || self.fps_cap.is_some() || self.bench || self.resolution.is_some()
    }
}

/// Valores de `game-priority` (design/SETTINGS.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum GamePriority {
    Normal,
    Alta,
    Realtime,
}

impl From<GamePriority> for Priority {
    fn from(p: GamePriority) -> Self {
        match p {
            GamePriority::Normal => Priority::Normal,
            GamePriority::Alta => Priority::High,
            GamePriority::Realtime => Priority::Realtime,
        }
    }
}

/// Log de la CLI (It4.5): se añade a `<datos>/logs/framerush-cli.log` (cada orden es una
/// ejecución corta) y al pasar de este tamaño queda como `framerush-cli.old.log`.
const CLI_LOG_MAX: u64 = 1024 * 1024;

/// Log local en archivo (nivel `info`) y, como antes, en la consola con `RUST_LOG`. Sin carpeta
/// de datos solo queda la consola.
fn init_logs() {
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let file = data_dir().ok().and_then(|d| {
        let dir = d.join("logs");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("framerush-cli.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > CLI_LOG_MAX) {
            let _ = std::fs::rename(&path, dir.join("framerush-cli.old.log"));
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
    });
    let console = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(EnvFilter::from_default_env());
    let file = file.map(|f| {
        tracing_subscriber::fmt::layer()
            .with_writer(std::sync::Mutex::new(f))
            .with_ansi(false)
            .with_filter(EnvFilter::new("info"))
    });
    let _ = tracing_subscriber::registry()
        .with(console)
        .with(file)
        .try_init();
}

fn main() -> Result<()> {
    init_logs();
    let cli = Cli::parse();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), command = ?cli.command, "framerush");
    let result = run_command(cli.command);
    if let Err(e) = &result {
        tracing::error!(error = %format!("{e:#}"), "la orden falló");
    }
    result
}

fn run_command(command: Command) -> Result<()> {
    match command {
        Command::Scan => scan(),
        Command::Plan { level, admin, game } => show_plan(level, admin, &game),
        Command::Apply(args) => apply(&args),
        Command::Undo => undo(),
        Command::Revert => revert(),
        Command::Status { json } => status(json),
        Command::Sensors { watch, elevate } => sensors(watch, elevate),
        Command::Power { command } => match command {
            None | Some(PowerCommand::Get) => power_get(),
            Some(PowerCommand::Set { id, yes }) => power_set(&id, yes),
        },
        Command::Steam => steam(),
        #[cfg(any(windows, target_os = "linux"))]
        Command::Fps { game, seconds } => fps(&game, seconds),
        #[cfg(windows)]
        Command::Bench(args) => bench::bench(&args),
        #[cfg(any(windows, target_os = "linux"))]
        Command::Turbo(args) => turbo(&args),
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        Command::Frozen { resume } => frozen(resume),
        #[cfg(windows)]
        Command::SystemPath { remove } => system_path(remove),
    }
}

/// `framerush system-path`: la carpeta de la CLI en el `PATH` del sistema (instalador).
#[cfg(windows)]
fn system_path(remove: bool) -> Result<()> {
    let exe = std::env::current_exe().context("no se encontró el ejecutable de la CLI")?;
    let dir = exe
        .parent()
        .context("el ejecutable de la CLI no tiene carpeta")?;
    let changed = if remove {
        framerush_platform::remove_from_system_path(dir)
    } else {
        framerush_platform::add_to_system_path(dir)
    }
    .context("no se pudo cambiar el PATH del sistema")?;
    let what = match (remove, changed) {
        (false, true) => "añadida al",
        (false, false) => "ya estaba en el",
        (true, true) => "quitada del",
        (true, false) => "no estaba en el",
    };
    println!("{} {what} PATH del sistema", dir.display());
    tracing::info!(dir = %dir.display(), remove, changed, "PATH del sistema");
    Ok(())
}

/// `framerush fps`: mide el juego (PresentMon en Windows, el log de MangoHud en Linux) y muestra
/// las métricas.
#[cfg(any(windows, target_os = "linux"))]
fn fps(query: &str, seconds: u32) -> Result<()> {
    let processes = scan_processes().context("no se pudo listar los procesos")?;
    let game = find_game(&processes, query)?;
    let (frames, source) = capture_frames(&game, seconds)?;
    let Some(stats) = framerush_core::sample_stats(&frames) else {
        bail!(
            "{source} no registró ningún fotograma de {} en {seconds} s",
            game.name
        );
    };
    // FPS de cada segundo: muestra si una caída es al principio o dura toda la captura.
    let per_second: Vec<u32> = framerush_core::sample_windows(&frames, 1000.0)
        .iter()
        .map(|s| s.avg_fps.round() as u32)
        .collect();
    tracing::info!(game = %game.name, seconds, ?stats, ?per_second, "medición de FPS");
    let busy = |ms: Option<f64>| ms.map_or("No disponible".to_owned(), |ms| format!("{ms:.2} ms"));
    println!("Fotogramas:      {}", stats.frames);
    println!("FPS medio:       {:.1}", stats.avg_fps);
    println!("1 % low:         {:.1} FPS", stats.low1_fps);
    println!("0,1 % low:       {:.1} FPS", stats.low01_fps);
    println!("Frametime medio: {:.2} ms", stats.avg_frametime_ms);
    println!(
        "Tirones:         {} (frametime > {}× la mediana)",
        stats.stutters,
        framerush_core::STUTTER_FACTOR
    );
    println!("CPU ocupada:     {}", busy(stats.avg_cpu_busy_ms));
    println!("GPU ocupada:     {}", busy(stats.avg_gpu_busy_ms));
    println!(
        "Limita:          {}",
        match stats.bound {
            framerush_core::Bound::Cpu => "la CPU",
            framerush_core::Bound::Gpu => "la GPU",
            framerush_core::Bound::Unknown =>
                "no se sabe (faltan datos de CPU o GPU, o están igualadas)",
        }
    );
    let per_second: Vec<String> = per_second.iter().map(u32::to_string).collect();
    println!("FPS por segundo: {}", per_second.join(" "));
    let refresh_hz =
        Os::current().and_then(|os| framerush_core::game_refresh_hz(&native_device(os)));
    print_fps_cap(framerush_core::suggest_fps_cap(Some(&stats), refresh_hz));
    Ok(())
}

/// Fotogramas del juego con PresentMon; si la sesión ETW da acceso denegado, repite la medición
/// en el helper elevado.
#[cfg(windows)]
fn capture_frames(
    game: &ProcessInfo,
    seconds: u32,
) -> Result<(Vec<framerush_platform::FrameSample>, &'static str)> {
    use framerush_platform::{PlatformError, WindowsPlatform};

    let platform = WindowsPlatform::new();
    if !platform.frame_capture_available() {
        bail!("no se puede medir: PresentMon no está junto a FrameRush (reinstálalo)");
    }
    // Como en `bench`: la GUI pausa su contador en vivo para no medir con dos PresentMon.
    let _mark = mark_measuring();
    println!(
        "Midiendo {} (PID {}) durante {seconds} s con PresentMon…",
        game.name, game.target.pid
    );
    let frames = match platform.capture_frames(&game.target, seconds) {
        Err(PlatformError::AccessDenied(_)) => {
            println!("PresentMon pide admin: se abre el helper elevado (UAC) y se mide otra vez.");
            let helper = framerush_platform::Helper::launch(&helper_exe()?)
                .context("no se pudo abrir el helper")?;
            WindowsPlatform::with_helper(helper).capture_frames(&game.target, seconds)
        }
        other => other,
    }
    .context("la medición falló")?;
    Ok((frames, "PresentMon"))
}

/// Fotogramas del juego según el log que MangoHud ya está escribiendo.
#[cfg(target_os = "linux")]
fn capture_frames(
    game: &ProcessInfo,
    seconds: u32,
) -> Result<(Vec<framerush_platform::FrameSample>, &'static str)> {
    println!(
        "Midiendo {} (PID {}) durante {seconds} s con el log de MangoHud…",
        game.name, game.target.pid
    );
    let frames = framerush_platform::LinuxPlatform::new()
        .capture_frames(&game.target, seconds)
        .context("la medición falló")?;
    Ok((frames, "MangoHud"))
}

/// Sugerencia de `fps-cap` tras `framerush fps`: es una hipótesis y no se aplica sola.
#[cfg(any(windows, target_os = "linux"))]
fn print_fps_cap(advice: Result<framerush_core::FpsCapSuggestion, framerush_core::NoFpsCap>) {
    use framerush_core::{CapBasis, NoFpsCap};

    let s = match advice {
        Ok(s) => s,
        Err(reason) => {
            let why = match reason {
                NoFpsCap::NoMeasurement => "no hay una medición utilizable",
                NoFpsCap::GpuBound => "limita la GPU y la idea es para juegos limitados por la CPU",
                NoFpsCap::UnknownBound => "no se sabe si limita la CPU",
                NoFpsCap::NotLimiting => "un tope no quedaría por debajo del FPS medio",
                NoFpsCap::TooLow => "el 1 % low no llega a la mitad de los Hz del monitor",
            };
            println!("Tope de FPS:     sin sugerencia ({why})");
            return;
        }
    };
    let basis = match (s.basis, s.refresh_hz) {
        (CapBasis::RefreshRate, Some(hz)) => {
            format!("los Hz del monitor ({hz} Hz), que el 1 % low alcanza")
        }
        (_, Some(hz)) => format!("el 1 % low, por debajo de los {hz} Hz del monitor"),
        (_, None) => "el 1 % low; estimado: no se detectaron los Hz del monitor".to_owned(),
    };
    println!("Tope de FPS:     {} (sugerencia, según {basis})", s.cap);
    println!(
        "                 Hipótesis sin medir: con la CPU limitando, un tope algo por debajo de lo \
         que el equipo sostiene podría bajar su temperatura y estabilizar el 1 % low. No se \
         aplica sola: {}.",
        try_fps_cap(s.cap)
    );
}

/// Cómo probar el tope `cap` con lo que hay en este SO.
#[cfg(windows)]
fn try_fps_cap(cap: u32) -> String {
    format!(
        "pruébalo con framerush bench (p. ej. `framerush bench --game <exe> --appid <id> \
         --fps-cap {cap}` si el juego tiene adaptador)"
    )
}

/// Cómo probar el tope `cap` con lo que hay en este SO: `framerush bench` es solo de Windows.
#[cfg(target_os = "linux")]
fn try_fps_cap(cap: u32) -> String {
    format!(
        "pruébalo midiendo con `framerush fps` antes y después de poner un tope de {cap} FPS \
         en el juego, varias veces cada uno, y compara"
    )
}

/// `framerush frozen`: lista los congelados por otro programa y, con `resume`, los reanuda.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn frozen(resume: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    use framerush_platform::LinuxPlatform as Native;
    #[cfg(target_os = "macos")]
    use framerush_platform::MacosPlatform as Native;
    use framerush_platform::ProcessControl;
    #[cfg(windows)]
    use framerush_platform::WindowsPlatform as Native;

    let processes = scan_processes().context("no se pudo listar los procesos")?;
    let suspended = Native::new()
        .suspended()
        .context("no se pudo leer qué procesos están congelados")?;
    let journal = store()?.load()?;
    let found = framerush_core::foreign_frozen(&processes, &suspended, &journal);
    tracing::info!(count = found.len(), "congelados por otro programa");
    if found.is_empty() {
        println!("No hay procesos congelados por otro programa.");
        return Ok(());
    }
    println!("Congelados por otro programa (no los congeló FrameRush):");
    for p in &found {
        // P12: lo que no es propio pide admin.
        let admin = if p.own == Some(true) {
            ""
        } else {
            " · requiere admin"
        };
        println!(
            "{:>7}  {:>6.0} MB  {}{admin}",
            p.target.pid,
            mib(p.memory_bytes),
            p.name
        );
    }
    // Reanudar pasa por el motor, que en macOS aún no tiene una plataforma completa.
    if cfg!(not(any(windows, target_os = "linux"))) {
        println!("\nReanúdalos con `kill -CONT <PID>`.");
        if resume {
            bail!("`frozen --resume` solo está implementado en Windows y Linux por ahora");
        }
        return Ok(());
    }
    if !resume {
        println!("\nReanúdalos con `framerush frozen --resume`.");
        return Ok(());
    }
    let targets = found.iter().map(|p| p.target.clone()).collect();
    print_report(&run(Op::ResumeForeign(targets))?);
    Ok(())
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn scan() -> Result<()> {
    let procs = scan_processes().context("no se pudo listar los procesos")?;
    println!("{:>7}  {:>9}  {:<6}  NOMBRE", "PID", "MEMORIA", "PROPIO");
    for p in &procs {
        // P12: lo que no es propio (otro usuario, SYSTEM o elevado) pide admin.
        let own = match p.own {
            Some(true) => "sí",
            Some(false) => "no",
            None => "?",
        };
        println!(
            "{:>7}  {:>6.0} MB  {own:<6}  {}",
            p.target.pid,
            mib(p.memory_bytes),
            p.name
        );
    }
    println!("{} procesos", procs.len());
    Ok(())
}

/// Mismo criterio que la lista de protegidos: sin `.exe` y sin mayúsculas.
fn exe_stem(name: &str) -> String {
    let name = name.to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// Busca el juego por PID o por nombre. Varios procesos con el mismo nombre piden el PID.
fn find_game(processes: &[ProcessInfo], query: &str) -> Result<ProcessInfo> {
    let found: Vec<&ProcessInfo> = match query.parse::<u32>() {
        Ok(pid) => processes.iter().filter(|p| p.target.pid == pid).collect(),
        Err(_) => {
            let want = exe_stem(query);
            processes
                .iter()
                .filter(|p| exe_stem(&p.name) == want)
                .collect()
        }
    };
    let game = match found.as_slice() {
        [] => bail!("no hay ningún proceso `{query}` en ejecución"),
        [one] => *one,
        many => {
            let pids: Vec<String> = many.iter().map(|p| p.target.pid.to_string()).collect();
            bail!(
                "hay {} procesos `{query}` (PID {}): indica el PID con --game",
                many.len(),
                pids.join(", ")
            )
        }
    };
    if is_protected(&game.name) {
        bail!(
            "`{}` está en la lista de protegidos: no puede ser el juego",
            game.name
        );
    }
    Ok(game.clone())
}

/// El juego: lo que indica `--game` o, sin él, el juego de Steam en marcha.
#[derive(Debug)]
struct Game {
    /// Cómo se muestra: `cs2.exe (pid 123)` o `Counter-Strike 2 (730, Steam) · pid 123, 124`.
    label: String,
    processes: Vec<ProcessInfo>,
    /// `appid` si el juego salió de Steam.
    appid: Option<u32>,
}

fn resolve_game(processes: &[ProcessInfo], query: Option<&str>) -> Result<Option<Game>> {
    let Some(query) = query else {
        return Ok(steam_game(processes));
    };
    let p = find_game(processes, query)?;
    Ok(Some(Game {
        label: format!("{} (pid {})", p.name, p.target.pid),
        processes: vec![p],
        appid: None,
    }))
}

/// El juego que Steam tiene en marcha (`RunningAppID`) con todos sus procesos, salvo los
/// protegidos. Si Steam no se puede leer, se avisa y se sigue sin juego.
fn steam_game(processes: &[ProcessInfo]) -> Option<Game> {
    let read = || -> framerush_steam::Result<Option<(framerush_steam::App, Vec<ProcessInfo>)>> {
        let Some(root) = framerush_steam::locate()? else {
            return Ok(None);
        };
        let found = framerush_steam::installed_apps(&root)?;
        let running = framerush_steam::running_app_id()?;
        // Desde una terminal el primer plano es la terminal: solo cuenta `RunningAppID`.
        let Some((app, _)) = framerush_steam::detect(&found.apps, running, None) else {
            return Ok(None);
        };
        let procs = framerush_steam::game_processes(app, processes)
            .into_iter()
            .filter(|p| !is_protected(&p.name))
            .cloned()
            .collect();
        Ok(Some((app.clone(), procs)))
    };
    match read() {
        Ok(Some((app, procs))) if procs.is_empty() => {
            println!(
                "Aviso: Steam tiene «{}» en marcha pero no hay procesos bajo {}.",
                app.name,
                app.dir.display()
            );
            None
        }
        Ok(Some((app, procs))) => {
            let pids: Vec<String> = procs.iter().map(|p| p.target.pid.to_string()).collect();
            Some(Game {
                label: format!(
                    "{} ({}, detectado en Steam) · pid {}",
                    app.name,
                    app.appid,
                    pids.join(", ")
                ),
                processes: procs,
                appid: Some(app.appid),
            })
        }
        Ok(None) => None,
        Err(e) => {
            println!("Aviso: no se pudo leer Steam ({e}); sigue sin juego.");
            None
        }
    }
}

/// Las opciones del juego necesitan un juego (`--game` o uno de Steam en marcha).
fn require_game(args: &GameArgs, game: Option<&Game>) -> Result<()> {
    let wants = args.fso_off || args.affinity.is_some() || args.confirm_realtime;
    if wants && game.is_none() {
        bail!("esa opción necesita un juego: indica --game o abre el juego desde Steam");
    }
    Ok(())
}

fn build_plan(
    level: Level,
    admin: bool,
    game: Option<&str>,
    keep_alive: Option<&[String]>,
) -> Result<(Plan, Option<Game>, DeviceProfile)> {
    let Some(os) = Os::current() else {
        bail!("sistema operativo no admitido");
    };
    let device = native_device(os);
    let rules = installed_rules()?;
    let processes = scan_processes().context("no se pudo listar los procesos")?;
    let game = resolve_game(&processes, game)?;
    let (tweaks, admin_tweaks) = native_tweaks();
    let snapshot = Snapshot {
        processes,
        services: native_services(&rules, os),
        game: game
            .iter()
            .flat_map(|g| g.processes.iter().map(|p| p.target.clone()))
            .collect(),
        tweaks,
        admin_tweaks,
        memory: native_memory(),
    };
    let options = PlanOptions {
        elevated: admin,
        keep_alive: keep_alive
            .map_or_else(|| defaults::keep_alive(&device).value, <[String]>::to_vec),
        ..PlanOptions::default()
    };
    let plan = plan(level, &snapshot, &rules, &device, &options);
    Ok((plan, game, device))
}

/// Lo que escribe el adaptador del juego (persistente) y cómo mostrarlo.
struct AdapterPlan {
    name: &'static str,
    launch_options: &'static str,
    bench_command: &'static str,
    plan: framerush_games::GamePlan,
}

/// Opciones del adaptador: `None` si no se pidió ninguna. El juego es `--appid` o el de Steam
/// en marcha; sin adaptador o sin instalar en Steam es un error, no se ignora.
fn adapter_plan(
    args: &GameArgs,
    game: Option<&Game>,
    device: &DeviceProfile,
) -> Result<Option<AdapterPlan>> {
    if !args.wants_adapter() {
        if args.appid.is_some() && !args.defender_exclusions {
            bail!(
                "--appid solo sirve con --tune, --lock, --fps-cap, --bench, --resolution o \
                 --defender-exclusions"
            );
        }
        return Ok(None);
    }
    if args.lock && !args.tune && args.resolution.is_none() {
        bail!("--lock bloquea la config de vídeo: úsalo junto a --tune o --resolution");
    }
    let resolution = args
        .resolution
        .as_deref()
        .map(|spec| game_resolution(spec, device))
        .transpose()?;
    let Some(appid) = args.appid.or_else(|| game.and_then(|g| g.appid)) else {
        bail!(
            "las opciones del adaptador necesitan un juego de Steam: indica --appid \
             (`framerush steam` los lista) o abre el juego desde Steam"
        );
    };
    let Some(adapter) = framerush_games::adapter(appid) else {
        bail!(
            "el juego {appid} no tiene adaptador: --tune, --lock, --fps-cap, --bench y --resolution no aplican"
        );
    };
    let Some(root) = framerush_steam::locate().context("no se pudo buscar Steam")? else {
        bail!("Steam no está instalado");
    };
    let found = framerush_steam::installed_apps(&root).context("no se pudo leer Steam")?;
    let Some(app) = found.apps.iter().find(|a| a.appid == appid) else {
        bail!("{} ({appid}) no está instalado en Steam", adapter.name());
    };
    let install = framerush_games::Install {
        dir: &app.dir,
        steam_root: &root,
    };
    let options = framerush_games::GameOptions {
        tune: args.tune,
        lock: args.lock,
        fps_cap: args.fps_cap,
        bench: args.bench,
        resolution,
        lang: framerush_core::Lang::Es,
    };
    let mut plan = adapter
        .plan(install, device, options)
        .with_context(|| format!("no se pudo leer la config de {}", adapter.name()))?;
    // El juego reescribe su config al salir (referencia CS2-FPS-Boost): sin bloqueo se pierde.
    let running = game.is_some_and(|g| g.appid == Some(appid) && !g.processes.is_empty());
    if running && args.tune && !args.lock {
        plan.notes.push(format!(
            "{} está abierto: al cerrarse puede reescribir su config de vídeo (ciérralo antes o usa --lock)",
            adapter.name()
        ));
    }
    Ok(Some(AdapterPlan {
        name: adapter.name(),
        launch_options: adapter.launch_options(),
        bench_command: adapter.bench_command(),
        plan,
    }))
}

/// `--resolution 1280x960`: tiene que ser un modo del monitor principal (R8).
fn game_resolution(spec: &str, device: &DeviceProfile) -> Result<(u32, u32)> {
    let parsed = spec
        .split_once(['x', 'X'])
        .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)));
    let Some((width, height)) = parsed else {
        bail!("--resolution: usa ANCHOxALTO, por ejemplo 1280x960");
    };
    let Some(display) = device
        .displays
        .iter()
        .find(|d| d.primary)
        .or(device.displays.first())
    else {
        bail!("no se detectaron los modos del monitor: --resolution no se puede comprobar");
    };
    if !display
        .modes
        .iter()
        .any(|m| m.width == width && m.height == height)
    {
        bail!(
            "el monitor principal ({}) no admite {width}x{height}",
            display.id
        );
    }
    Ok((width, height))
}

/// `--defender-exclusions`: la carpeta del juego de Steam y los exes en marcha que hay dentro.
fn defender_plan(
    args: &GameArgs,
    game: Option<&Game>,
    device: &DeviceProfile,
) -> Result<Vec<DefenderExclusion>> {
    if !args.defender_exclusions {
        return Ok(vec![]);
    }
    if device.defender_active != Some(true) {
        bail!("--defender-exclusions: Microsoft Defender no es el antivirus activo");
    }
    let Some(appid) = args.appid.or_else(|| game.and_then(|g| g.appid)) else {
        bail!(
            "--defender-exclusions necesita un juego de Steam: indica --appid              (`framerush steam` los lista) o abre el juego desde Steam"
        );
    };
    let Some(root) = framerush_steam::locate().context("no se pudo buscar Steam")? else {
        bail!("Steam no está instalado");
    };
    let found = framerush_steam::installed_apps(&root).context("no se pudo leer Steam")?;
    let Some(app) = found.apps.into_iter().find(|a| a.appid == appid) else {
        bail!("el juego {appid} no está instalado en Steam");
    };
    // Windows no distingue mayúsculas en las rutas; Steam y el SO pueden escribirlas distinto.
    let dir = format!("{}\\", app.dir.to_string_lossy().to_lowercase());
    let mut exes: Vec<PathBuf> = game
        .filter(|g| g.appid == Some(appid))
        .map(|g| {
            g.processes
                .iter()
                .map(|p| p.target.exe_path.clone())
                .collect()
        })
        .unwrap_or_default();
    exes.retain(|e| e.to_string_lossy().to_lowercase().starts_with(&dir));
    exes.sort();
    exes.dedup();
    Ok(std::iter::once(DefenderExclusion::Path(app.dir))
        .chain(exes.into_iter().map(DefenderExclusion::Process))
        .collect())
}

fn print_defender(exclusions: &[DefenderExclusion], admin: bool) {
    if exclusions.is_empty() {
        return;
    }
    let lock = if admin { "" } else { " · requiere --admin" };
    println!("Exclusiones de Defender (persistentes, las quita `revert`{lock}):");
    for e in exclusions {
        match e {
            DefenderExclusion::Path(p) => println!("  carpeta  {}", p.display()),
            DefenderExclusion::Process(p) => println!("  proceso  {}", p.display()),
        }
    }
    if !exclusions
        .iter()
        .any(|e| matches!(e, DefenderExclusion::Process(_)))
    {
        println!("  (el juego no está en marcha: solo se excluye su carpeta)");
    }
    println!();
}

fn print_adapter(adapter: Option<&AdapterPlan>, args: &GameArgs) {
    let Some(a) = adapter else {
        return;
    };
    println!("Config de {} (persistente, la deshace `revert`):", a.name);
    for w in &a.plan.writes {
        let lock = if w.read_only { " · solo lectura" } else { "" };
        println!("[x] {}{lock}", w.path.display());
    }
    if let Some(r) = &args.resolution {
        println!("    Resolución del juego: {r} (en su config; el escritorio no cambia)");
    }
    if args.fps_cap.is_some() {
        println!("    Opciones de lanzamiento en Steam: {}", a.launch_options);
    }
    if args.bench {
        println!(
            "    Para medir, en la consola del juego: {}",
            a.bench_command
        );
    }
    for n in &a.plan.notes {
        println!("Aviso: {n}");
    }
    println!();
}

/// `gpu-preference` para este juego, o `None` si no se ofrece: sin juego, fuera de Windows o con
/// una sola GPU (PLAN.md It6: no hay nada que elegir). Por defecto `alto` (P13);
/// `--no-gpu-alto` lo desmarca.
fn gpu_mark(args: &GameArgs, device: &DeviceProfile, has_game: bool) -> Option<Mark> {
    let offered = has_game
        && device.os == framerush_platform::Os::Windows
        && defaults::gpu_preference(device).is_some();
    offered.then_some(if args.no_gpu_alto {
        Mark::Off
    } else {
        Mark::On
    })
}

/// `linux-gamemode` para este juego, o `None` si no se ofrece: sin juego o sin Feral GameMode
/// en el bus de sesión. Por defecto activo; `--no-gamemode` lo desmarca.
fn gamemode_mark(args: &GameArgs, has_game: bool) -> Option<Mark> {
    (has_game && native_gamemode()).then_some(if args.no_gamemode {
        Mark::Off
    } else {
        Mark::On
    })
}

/// Feral GameMode está en el bus de sesión o se puede activar.
#[cfg(target_os = "linux")]
fn native_gamemode() -> bool {
    use framerush_platform::GameTuning;
    Native::new().gamemode_available()
}

#[cfg(not(target_os = "linux"))]
fn native_gamemode() -> bool {
    false
}

/// CPU de `--affinity`, o `None` si no se pidió. Falla con anticheat (P2) o si `auto` no tiene
/// topología con la que elegir (R8: no se inventa una).
fn game_affinity(
    args: &GameArgs,
    plan: &Plan,
    device: &DeviceProfile,
) -> Result<Option<Vec<usize>>> {
    let Some(spec) = args.affinity.as_deref() else {
        return Ok(None);
    };
    if !plan.game_tuning_allowed() {
        bail!(
            "anticheat en ejecución ({}): la afinidad del juego queda desactivada (P2)",
            plan.anticheats.join(", ")
        );
    }
    if !native_affinity() {
        bail!("este sistema no permite fijar la afinidad de un proceso");
    }
    let cpus = if spec == "auto" {
        let cores = defaults::affinity_cpus(device).value;
        if cores.is_empty() {
            bail!(
                "no se pudo detectar la topología de la CPU: indica las CPU, \
                 por ejemplo --affinity 2-7"
            );
        }
        cores
    } else {
        parse_cpus(spec)?
    };
    if defaults::affinity_warning(device) == Some(true) {
        println!("Aviso: con 4 núcleos físicos o menos la afinidad manual suele empeorar (V18).");
    }
    Ok(Some(cpus))
}

/// `2,3,6-11` → `[2, 3, 6, 7, 8, 9, 10, 11]`, ordenado y sin repetir.
fn parse_cpus(spec: &str) -> Result<Vec<usize>> {
    let mut cpus = Vec::new();
    for part in spec.split(',').map(str::trim) {
        let number = |s: &str| {
            s.trim()
                .parse::<usize>()
                .with_context(|| format!("`{s}` no es un número de CPU"))
        };
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (number(a)?, number(b)?);
                if a > b {
                    bail!("rango de CPU al revés: `{part}`");
                }
                cpus.extend(a..=b);
            }
            None => cpus.push(number(part)?),
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    Ok(cpus)
}

/// Id de design/SETTINGS.md de la prioridad persistente del juego.
const PERSISTENT_PRIORITY: &str = "game-priority-persistent";
/// Id de design/SETTINGS.md del plan de energía del nivel.
const POWER_PLAN: &str = "power-plan";

/// Id de design/SETTINGS.md del plan propio "FrameRush Max".
const CUSTOM_POWER_PLAN: &str = "custom-power-plan";

/// Id de design/SETTINGS.md de los C-states desactivados (dentro del plan propio).
const CSTATES_OFF: &str = "cstates-off";

/// Id de design/SETTINGS.md del turbo de la CPU desactivado (dentro del plan propio, opt-in).
const CPU_BOOST_OFF: &str = "cpu-boost-off";

/// Id de design/SETTINGS.md del refresco al máximo.
const REFRESH_RATE_MAX: &str = "refresh-rate-max";

/// Frecuencias del nivel, salvo con `--exclude refresh-rate-max`. Vacío si no se ofrece.
fn level_refresh(level: Level, device: &DeviceProfile, exclude: &[String]) -> Vec<RefreshRate> {
    if exclude.iter().any(|id| id == REFRESH_RATE_MAX) {
        return vec![];
    }
    defaults::refresh_rate_max(level, device)
        .into_iter()
        .map(|(d, hz)| RefreshRate {
            display: d.id.clone(),
            hz,
        })
        .collect()
}

/// Se oculta si todos los monitores ya están al máximo (It6).
fn print_refresh(level: Level, device: &DeviceProfile, rates: &[RefreshRate]) {
    for (d, hz) in defaults::refresh_rate_max(level, device) {
        let mark = if rates.iter().any(|r| r.display == d.id) {
            "x"
        } else {
            " "
        };
        println!(
            "[{mark}] {REFRESH_RATE_MAX:<32} sesión · {} {} → {hz} Hz",
            d.id, d.current.hz
        );
    }
}

/// Energía del nivel (P3): el plan del nivel y, si `custom-power-plan` está marcado, la base
/// que se duplica (entonces sustituye al plan del nivel).
#[derive(Debug, Default)]
struct LevelPower {
    plan: Option<PowerPlan>,
    /// `Some` si el plan propio se ofrece en este equipo y nivel.
    custom_base: Option<PowerPlan>,
    custom_checked: bool,
    /// `cstates-off`: `Some` si se ofrece (Extremo con el plan propio marcado) y si está marcado.
    cstates_off: Option<bool>,
    /// `cpu-boost-off`: `Some` si se ofrece (el plan propio marcado) y si está marcado. Opt-in
    /// en todos los niveles: solo lo marca `--include cpu-boost-off`.
    cpu_boost_off: Option<bool>,
}

/// `--exclude power-plan` quita los dos (no hay base); `--exclude custom-power-plan` deja solo
/// el plan del nivel.
fn level_power(
    level: Level,
    device: &DeviceProfile,
    include: &[String],
    exclude: &[String],
) -> LevelPower {
    let excluded = |id: &str| exclude.iter().any(|e| e == id);
    if excluded(POWER_PLAN) {
        return LevelPower::default();
    }
    let custom_base = defaults::custom_power_plan_base(level, device).cloned();
    let custom_checked = custom_base.is_some() && !excluded(CUSTOM_POWER_PLAN);
    let included = include.iter().any(|id| id == CPU_BOOST_OFF);
    LevelPower {
        plan: defaults::power_plan_for(level, device).cloned(),
        cstates_off: (custom_checked && level == Level::Extremo).then(|| !excluded(CSTATES_OFF)),
        cpu_boost_off: custom_checked.then(|| included && !excluded(CPU_BOOST_OFF)),
        custom_checked,
        custom_base,
    }
}

fn print_power(power: &LevelPower, device: &DeviceProfile) {
    match (&power.plan, &power.custom_base) {
        (_, Some(base)) if power.custom_checked => {
            println!("[x] {POWER_PLAN:<32} base · «{}»", base.name)
        }
        (Some(p), _) => println!("[x] {POWER_PLAN:<32} sesión · «{}»", p.name),
        (None, _) => {
            let active = device
                .active_power_plan
                .as_deref()
                .and_then(|id| device.power_plans.iter().find(|p| p.id == id));
            match active {
                Some(a) => println!("[ ] {POWER_PLAN:<32} sin cambio · «{}»", a.name),
                None => println!("[ ] {POWER_PLAN:<32} no disponible"),
            }
        }
    }
    if power.custom_base.is_some() {
        let mark = if power.custom_checked { "x" } else { " " };
        println!(
            "[{mark}] {CUSTOM_POWER_PLAN:<32} sesión · «{CUSTOM_POWER_PLAN_NAME}» (solo CA; se borra al restaurar)"
        );
        if let Some(checked) = power.cstates_off {
            let mark = if checked { "x" } else { " " };
            println!(
                "[{mark}] {CSTATES_OFF:<32} sesión · dentro de «{CUSTOM_POWER_PLAN_NAME}» (más calor; vigila la temperatura)"
            );
        }
        if let Some(checked) = power.cpu_boost_off {
            let mark = if checked { "x" } else { " " };
            println!(
                "[{mark}] {CPU_BOOST_OFF:<32} sesión · dentro de «{CUSTOM_POWER_PLAN_NAME}» (CA y CC; menos calor y menos rendimiento)"
            );
        }
    }
    println!();
}

/// Cómo sale una opción en el checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    On,
    Off,
    /// Pide admin y no se pasó `--admin` (P14).
    Locked,
}

/// `game-priority-persistent` para este juego, o `None` si no aplica (sin juego, fuera de
/// Windows, por el nivel o por la prioridad, P1). Escribe el IFEO del exe, que solo existe en
/// Windows (SETTINGS.md); en Linux y macOS la GUI tampoco lo ofrece.
/// `--exclude game-priority-persistent` lo desmarca.
fn persistent_mark(
    level: Level,
    admin: bool,
    args: &GameArgs,
    has_game: bool,
    exclude: &[String],
    device: &DeviceProfile,
) -> Option<Mark> {
    if !has_game
        || device.os != framerush_platform::Os::Windows
        || !persistent_priority_default(level, args.game_priority.into())
    {
        return None;
    }
    Some(if !admin {
        Mark::Locked
    } else if exclude.iter().any(|id| id == PERSISTENT_PRIORITY) {
        Mark::Off
    } else {
        Mark::On
    })
}

/// `--fso-off` y `--include game-priority-persistent` escriben ajustes del exe que solo existen
/// en Windows (SETTINGS.md): en Linux y macOS se rechazan en vez de imprimirse y fallar al
/// aplicarlos, igual que la GUI los oculta.
fn windows_only_game_args(fso_off: bool, include: &[String], device: &DeviceProfile) -> Result<()> {
    if device.os == framerush_platform::Os::Windows {
        return Ok(());
    }
    if fso_off {
        bail!("`--fso-off` solo existe en Windows (PLAN.md It5.4)");
    }
    if include.iter().any(|id| id == PERSISTENT_PRIORITY) {
        bail!("`{PERSISTENT_PRIORITY}` solo existe en Windows (IFEO, PLAN.md P1)");
    }
    Ok(())
}

/// Perfil de hardware detectado (R8). Lo que falta sale como "no detectado".
fn print_device(device: &DeviceProfile) {
    let mut system = vec![match device.windows_11 {
        Some(true) => "Windows 11".to_owned(),
        Some(false) => "Windows anterior a 11".to_owned(),
        None => format!("{:?}", device.os),
    }];
    if let Some(build) = &device.os_build {
        system.push(format!("build {build}"));
    }
    if let Some(maker) = &device.manufacturer {
        system.push(maker.clone());
    }
    match device.laptop {
        Some(true) => system.push("portátil".into()),
        Some(false) => system.push("no es portátil".into()),
        None => {}
    }
    if let Some(bytes) = device.memory_bytes {
        system.push(format!(
            "{:.1} GB de RAM",
            bytes as f64 / f64::from(1u32 << 30)
        ));
    }
    match device.vbs_hvci_enabled {
        Some(true) => system.push("VBS en ejecución".into()),
        Some(false) => system.push("VBS desactivado".into()),
        None => {}
    }
    if !device.installed_apps.is_empty() {
        system.push(format!("{} apps instaladas", device.installed_apps.len()));
    }
    println!("Sistema: {}", system.join(" · "));
    match &device.cpu {
        Some(cpu) => {
            let cores = cpu.physical_cores().map_or("¿?".into(), |n| n.to_string());
            let e = cpu
                .cores
                .iter()
                .filter(|c| c.kind == CoreKind::Efficiency)
                .count();
            let hybrid = if e > 0 {
                format!(", {e} E-cores")
            } else {
                String::new()
            };
            println!(
                "CPU: {} · {cores} núcleos físicos, {} lógicos{hybrid}",
                cpu.model, cpu.logical_cpus
            );
        }
        None => println!("CPU: no detectada (los valores por defecto son estimados)"),
    }
    for g in &device.gpus {
        let vram = g.dedicated_vram_bytes.map_or(String::new(), |b| {
            format!(" · {} MB dedicados", b / (1024 * 1024))
        });
        let slowdown = g
            .slowdown_c
            .map_or(String::new(), |c| format!(" · slowdown a {c:.0} °C"));
        println!("GPU: {}{vram}{slowdown}", g.name);
    }
    if device.gpus.is_empty() {
        println!("GPU: no detectada");
    }
    match device.hags_supported {
        Some(true) => println!("HAGS: admitido"),
        Some(false) => println!("HAGS: no admitido"),
        None => {}
    }
    if !device.antivirus.is_empty() {
        println!("Antivirus registrado: {}", device.antivirus.join(", "));
    }
    match device.defender_active {
        Some(true) => println!("Microsoft Defender: activo"),
        Some(false) => println!("Microsoft Defender: no es el antivirus activo"),
        None => {}
    }
    if !device.virtualization.is_empty() {
        println!(
            "Usa el hipervisor: {} (se rompe si se desactiva)",
            device.virtualization.join(", ")
        );
    }
    match device.battery {
        Some(b) if b.discharging => println!("Batería: descargándose (desenchufado)"),
        Some(_) => println!("Batería: enchufado"),
        None => println!("Batería: no hay o no se pudo leer"),
    }
    if defaults::battery_warning(device) {
        println!(
            "AVISO (battery-warning): el equipo está con batería; enchúfalo para jugar. \
             Aplicar sigue disponible."
        );
    }
    println!();
}

fn print_game(
    game: Option<&Game>,
    args: &GameArgs,
    persistent: Option<Mark>,
    gpu: Option<Mark>,
    gamemode: Option<Mark>,
    affinity: Option<&[usize]>,
) {
    match game {
        Some(g) => {
            println!("Juego: {} → prioridad {:?}", g.label, args.game_priority);
            let adapter = g.appid.and_then(framerush_games::adapter);
            if let Some(ac) = adapter.and_then(|a| a.anticheat()) {
                println!("Anticheat del juego: {ac} (sin proceso propio; no limita ningún ajuste)");
            }
            let mut exes: Vec<String> = g
                .processes
                .iter()
                .map(|p| p.target.exe_path.display().to_string())
                .collect();
            exes.sort();
            exes.dedup();
            let exes = exes.join(", ");
            if args.fso_off {
                println!("[x] fullscreen-optimizations-off   persistente · {exes}");
            }
            match gpu {
                Some(Mark::On) => {
                    println!("[x] gpu-preference = alto          persistente · {exes}")
                }
                Some(_) => println!("[ ] gpu-preference = alto          persistente · {exes}"),
                None => {}
            }
            match gamemode {
                Some(Mark::On) => {
                    println!("[x] linux-gamemode                   sesión · Feral GameMode")
                }
                Some(_) => println!("[ ] linux-gamemode                   sesión · Feral GameMode"),
                None => {}
            }
            if let Some(cpus) = affinity {
                let list: Vec<String> = cpus.iter().map(ToString::to_string).collect();
                println!(
                    "[x] cpu-affinity                     sesión · CPU {}",
                    list.join(",")
                );
            }
            match persistent {
                Some(Mark::On) => println!("[x] {PERSISTENT_PRIORITY:<32} persistente"),
                Some(Mark::Off) => println!("[ ] {PERSISTENT_PRIORITY:<32} persistente"),
                Some(Mark::Locked) => {
                    println!("[ ] {PERSISTENT_PRIORITY:<32} persistente · requiere admin")
                }
                None => {}
            }
            println!();
        }
        None => {
            println!("Juego: ni --game ni juego de Steam en marcha; su prioridad no se toca.\n")
        }
    }
}

fn show_plan(level: Level, admin: bool, args: &GameArgs) -> Result<()> {
    notify_open_session();
    let (plan, game, device) = build_plan(level, admin, args.game.as_deref(), None)?;
    require_game(args, game.as_ref())?;
    let affinity = game_affinity(args, &plan, &device)?;
    let adapter = adapter_plan(args, game.as_ref(), &device)?;
    let defender = defender_plan(args, game.as_ref(), &device)?;
    windows_only_game_args(args.fso_off, &[], &device)?;
    println!("Plan para el nivel {level} (dry-run: no se toca nada)");
    print_device(&device);
    print_game(
        game.as_ref(),
        args,
        persistent_mark(level, admin, args, game.is_some(), &[], &device),
        gpu_mark(args, &device, game.is_some()),
        gamemode_mark(args, game.is_some()),
        affinity.as_deref(),
    );
    print_adapter(adapter.as_ref(), args);
    print_defender(&defender, admin);
    print_refresh(level, &device, &level_refresh(level, &device, &[]));
    print_power(&level_power(level, &device, &[], &[]), &device);
    let checked: Vec<&PlanItem> = plan.checked().collect();
    print_plan(&plan, &checked, &plan.tweaks, &plan.memory, &device);
    Ok(())
}

/// Lo marcado en el plan: filas, ajustes y operaciones de memoria.
type Selection<'a> = (Vec<&'a PlanItem>, Vec<Tweak>, Vec<MemoryOp>);

/// Filas, ajustes y memoria marcados por el nivel, más `include` y menos `exclude`. Lo que
/// tiene candado no se puede marcar.
/// `id` es una regla con nombres para este SO, aunque ahora no tenga procesos ni servicios.
fn is_rule_of_this_os(id: &str) -> Result<bool> {
    let Some(os) = Os::current() else {
        return Ok(false);
    };
    let rules = installed_rules()?;
    Ok(rules
        .iter()
        .any(|r| r.id == id && !r.matches.for_os(os).is_empty()))
}

/// Fila marcada, como en el checklist: la marca el nivel o `--include`, y `--exclude` la quita.
fn marked(item: &PlanItem, include: &[String], exclude: &[String]) -> bool {
    !item.locked
        && (item.default_checked || include.contains(&item.rule_id))
        && !exclude.contains(&item.rule_id)
}

fn select<'a>(plan: &'a Plan, include: &[String], exclude: &[String]) -> Result<Selection<'a>> {
    for id in include.iter().chain(exclude) {
        let known = plan.items.iter().any(|i| &i.rule_id == id)
            || plan
                .tweaks
                .iter()
                .chain(&plan.optional_tweaks)
                .chain(&plan.locked_tweaks)
                .chain(plan.blocked_tweaks.iter().map(|(t, _)| t))
                .any(|t| t.id() == id)
            || plan
                .memory
                .iter()
                .chain(&plan.locked_memory)
                .any(|m| m.id() == id);
        // Una regla sin procesos abiertos no es un error: no hace nada ahora y Turbo la
        // recoge en el re-escaneo si aparecen.
        if !known && !is_rule_of_this_os(id)? {
            bail!("`{id}` no es una regla, un ajuste ni una acción de memoria de este SO");
        }
    }
    if let Some(i) = plan
        .items
        .iter()
        .find(|i| i.locked && include.contains(&i.rule_id))
    {
        bail!("la regla `{}` requiere admin: usa --admin", i.rule_id);
    }
    if let Some(t) = plan
        .locked_tweaks
        .iter()
        .find(|t| include.iter().any(|id| id == t.id()))
    {
        bail!("el ajuste `{}` requiere admin: usa --admin", t.id());
    }
    if let Some((t, why)) = plan
        .blocked_tweaks
        .iter()
        .find(|(t, _)| include.iter().any(|id| id == t.id()))
    {
        bail!("el ajuste `{}` está bloqueado: {why}", t.id());
    }
    if let Some(m) = plan
        .locked_memory
        .iter()
        .find(|m| include.iter().any(|id| id == m.id()))
    {
        bail!("`{}` requiere admin: usa --admin", m.id());
    }
    let items = plan
        .items
        .iter()
        .filter(|i| marked(i, include, exclude))
        .collect();
    let wanted = |t: &Tweak| include.iter().any(|id| id == t.id());
    let tweaks = plan
        .tweaks
        .iter()
        .chain(plan.optional_tweaks.iter().filter(|t| wanted(t)))
        .copied()
        .filter(|t| !exclude.iter().any(|id| id == t.id()))
        .collect();
    let memory = plan
        .memory
        .iter()
        .copied()
        .filter(|m| !exclude.iter().any(|id| id == m.id()))
        .collect();
    Ok((items, tweaks, memory))
}

fn apply(args: &ApplyArgs) -> Result<()> {
    apply_with(args, None, None, true, run).map(drop)
}

/// Turbo (It5.2, P6): en su `apply`, cerrar pasa a congelar y `keep-alive-list` puede venir de
/// la línea de órdenes.
struct TurboApply<'a> {
    keep_alive: Option<&'a [String]>,
}

/// Lo que Turbo vigila tras aplicar: las reglas congeladas y los procesos del juego.
#[cfg_attr(
    not(any(windows, target_os = "linux")),
    expect(dead_code, reason = "Turbo solo existe en Windows y Linux")
)]
struct Applied {
    suspended: Vec<String>,
    game: Vec<framerush_platform::Target>,
}

/// En Turbo, cerrar pasa a congelar (P6): se reanuda al salir y cerrar no se deshace.
fn freeze_instead_of_kill(mut item: PlanItem) -> PlanItem {
    if item.action == Action::Kill {
        item.action = Action::Suspend;
    }
    item
}

/// `apply` con `exec` como ejecutor del motor. Devuelve `None` si no aplicó nada (sin `--yes`
/// o sin nada marcado). `undo_hint` dice al final cómo deshacer lo aplicado; Turbo y bench no lo
/// piden porque deshacen solos. `only` (`bench --only`) deja solo esos ajustes: todo lo demás
/// del plan se excluye (ver [`only::pick`]).
fn apply_with(
    args: &ApplyArgs,
    turbo: Option<&TurboApply<'_>>,
    only: Option<&[String]>,
    undo_hint: bool,
    exec: impl FnOnce(Op<'_>) -> Result<Report>,
) -> Result<Option<Applied>> {
    notify_open_session();
    let level = args.level;
    let keep_alive = turbo.and_then(|t| t.keep_alive);
    let (plan, game, device) =
        build_plan(level, args.admin, args.game.game.as_deref(), keep_alive)?;
    require_game(&args.game, game.as_ref())?;
    let picked = match only {
        Some(ids) => {
            let base = level_power(level, &device, &[], &[]);
            let offered = only::Offered {
                level_plan: base.plan.is_some(),
                custom_plan: base.custom_base.is_some(),
                cstates: base.cstates_off.is_some(),
                refresh: !level_refresh(level, &device, &[]).is_empty(),
            };
            let flags = only::Flags {
                affinity: args.game.affinity.is_some(),
                defender: args.game.defender_exclusions,
                fso_off: args.game.fso_off,
                adapter: args.game.wants_adapter(),
            };
            Some(only::pick(ids, &plan, offered, flags)?)
        }
        None => None,
    };
    let (include, exclude) = match &picked {
        Some(p) => (&p.include, &p.exclude),
        None => (&args.include, &args.exclude),
    };
    // Con `--only` el juego solo recibe su prioridad si `game-priority` está en la lista, y los
    // ajustes del exe (que bench no puede medir) no se aplican.
    let boost_game = picked.as_ref().is_none_or(|p| p.game_priority);
    let affinity = game_affinity(&args.game, &plan, &device)?;
    let gpu = gpu_mark(&args.game, &device, game.is_some()).filter(|_| picked.is_none());
    let gamemode = gamemode_mark(&args.game, game.is_some()).filter(|_| picked.is_none());
    // En Turbo, `--appid` elige el juego aunque no se toque su config.
    let adapter = if turbo.is_some() && !args.game.wants_adapter() {
        None
    } else {
        adapter_plan(&args.game, game.as_ref(), &device)?
    };
    let defender = defender_plan(&args.game, game.as_ref(), &device)?;
    if !defender.is_empty() && !args.admin && args.yes {
        bail!("--defender-exclusions requiere admin: usa --admin");
    }
    let persistent = persistent_mark(
        level,
        args.admin,
        &args.game,
        game.is_some(),
        exclude,
        &device,
    );
    windows_only_game_args(args.game.fso_off, include, &device)?;
    if include.iter().any(|id| id == PERSISTENT_PRIORITY) {
        match persistent {
            None => bail!(
                "`{PERSISTENT_PRIORITY}` necesita un juego (--game o Steam) y el nivel agresivo o extremo"
            ),
            Some(Mark::Locked) => bail!("`{PERSISTENT_PRIORITY}` requiere admin: usa --admin"),
            Some(_) => {}
        }
    }
    if include.iter().any(|id| id == POWER_PLAN) {
        bail!("`{POWER_PLAN}` lo marca el nivel; para elegir otro plan usa `framerush power set`");
    }
    if include.iter().any(|id| id == CUSTOM_POWER_PLAN) {
        bail!("`{CUSTOM_POWER_PLAN}` lo marca el nivel (agresivo o extremo, solo Windows)");
    }
    if include.iter().any(|id| id == CSTATES_OFF) {
        bail!("`{CSTATES_OFF}` lo marca el nivel extremo con `{CUSTOM_POWER_PLAN}` (solo Windows)");
    }
    if include.iter().any(|id| id == REFRESH_RATE_MAX) {
        bail!("`{REFRESH_RATE_MAX}` lo marca el nivel (agresivo o extremo, solo Windows)");
    }
    let power = level_power(level, &device, include, exclude);
    if include.iter().any(|id| id == CPU_BOOST_OFF) && power.cpu_boost_off != Some(true) {
        bail!(
            "`{CPU_BOOST_OFF}` va dentro de `{CUSTOM_POWER_PLAN}` (agresivo o extremo, solo Windows)"
        );
    }
    let refresh = level_refresh(level, &device, exclude);
    let others = |ids: &[String]| -> Vec<String> {
        ids.iter()
            .filter(|id| {
                ![
                    PERSISTENT_PRIORITY,
                    POWER_PLAN,
                    CUSTOM_POWER_PLAN,
                    CSTATES_OFF,
                    CPU_BOOST_OFF,
                    REFRESH_RATE_MAX,
                ]
                .contains(&id.as_str())
            })
            .cloned()
            .collect()
    };
    let (checked, tweaks, memory) = select(&plan, &others(include), &others(exclude))?;
    let frozen: Vec<PlanItem> = match turbo {
        Some(_) => checked
            .iter()
            .map(|i| freeze_instead_of_kill((*i).clone()))
            .collect(),
        None => vec![],
    };
    let checked: Vec<&PlanItem> = match turbo {
        Some(_) => frozen.iter().collect(),
        None => checked,
    };
    if args.game.game_priority == GamePriority::Realtime && !args.game.confirm_realtime {
        bail!("Tiempo real puede congelar el equipo: confírmalo con --confirm-realtime");
    }
    if args.yes && tweaks.contains(&Tweak::VbsHvciOff) && !args.confirm_compat {
        bail!(
            "`vbs-hvci-off` baja la seguridad de Windows y, hasta restaurarlo, deja sin: {}.              Confírmalo con --confirm-compat o quítalo con --exclude vbs-hvci-off",
            compat_list(&device)
        );
    }
    if !args.yes {
        println!("Plan para el nivel {level} (no se aplica sin --yes)");
        print_device(&device);
        match &game {
            Some(g) if !boost_game => {
                println!(
                    "Juego: {} → prioridad sin cambios (fuera de --only)\n",
                    g.label
                )
            }
            _ => print_game(
                game.as_ref(),
                &args.game,
                persistent,
                gpu,
                gamemode,
                affinity.as_deref(),
            ),
        }
        print_adapter(adapter.as_ref(), &args.game);
        print_defender(&defender, args.admin);
        print_refresh(level, &device, &refresh);
        print_power(&power, &device);
        print_plan(&plan, &checked, &tweaks, &memory, &device);
        println!("\nRevisa las filas y repite con --yes para aplicarlas.");
        return Ok(None);
    }
    if checked.is_empty()
        && tweaks.is_empty()
        && memory.is_empty()
        && (game.is_none() || !boost_game)
        && power.plan.is_none()
        && !power.custom_checked
        && refresh.is_empty()
        && adapter.as_ref().is_none_or(|a| a.plan.writes.is_empty())
        && defender.is_empty()
    {
        println!("No hay filas ni ajustes marcados ni juego: no se toca nada.");
        return Ok(None);
    }
    let applied = Applied {
        suspended: checked
            .iter()
            .filter(|i| i.action == Action::Suspend)
            .map(|i| i.rule_id.clone())
            .collect(),
        game: game
            .iter()
            .flat_map(|g| g.processes.iter().map(|p| p.target.clone()))
            .collect(),
    };
    let request = ApplyRequest {
        memory,
        custom_power_plan: power.custom_base.filter(|_| power.custom_checked),
        cstates_off: power.cstates_off == Some(true),
        cpu_boost_off: power.cpu_boost_off == Some(true),
        refresh_rates: refresh,
        power_plan: power.plan,
        items: checked,
        tweaks,
        game: game.filter(|_| boost_game).map(|g| GameBoost {
            targets: g.processes.into_iter().map(|p| p.target).collect(),
            priority: args.game.game_priority.into(),
            realtime_confirmed: args.game.confirm_realtime,
            fullscreen_optimizations_off: args.game.fso_off,
            affinity,
            high_performance_gpu: gpu == Some(Mark::On),
            persistent_priority: persistent == Some(Mark::On),
            gamemode: gamemode == Some(Mark::On),
        }),
        game_files: adapter.map(|a| a.plan.writes).unwrap_or_default(),
        defender_exclusions: defender,
    };
    let report = exec(Op::Apply(Box::new(request)))?;
    print_report(&report);
    // Lo que no deja estado (memoria) no abre sesión: entonces no hay nada que deshacer.
    let journal = FileStore::new(data_dir()?.join("session.json")).load()?;
    if undo_hint && journal.is_open() {
        println!(
            "Deshacer: `framerush undo` (último apply) o `framerush revert` (toda la sesión)."
        );
    }
    Ok(Some(applied))
}

/// Dónde publica Steam el `appid` del juego en marcha: la clave `RunningAppID` del registro en
/// Windows y la variable `SteamAppId` del entorno del juego en Linux (PLAN.md §6, V12).
#[cfg(windows)]
const APPID_SOURCE: &str = "RunningAppID";
#[cfg(target_os = "linux")]
const APPID_SOURCE: &str = "SteamAppId";
#[cfg(not(any(windows, target_os = "linux")))]
const APPID_SOURCE: &str = "el appid de Steam";

/// Aclaración cuando Steam no está instalado: macOS aún no busca sus rutas.
#[cfg(target_os = "macos")]
const NOT_SEARCHED_NOTE: &str = " (en macOS aún no se busca)";
#[cfg(not(target_os = "macos"))]
const NOT_SEARCHED_NOTE: &str = "";

fn power_get() -> Result<()> {
    let (plans, active) = native_power()?;
    for p in &plans {
        let mark = if p.id == active.id { "*" } else { " " };
        println!("{mark} {}  {}", p.id, p.name);
    }
    println!("(* = activo)");
    Ok(())
}

fn steam() -> Result<()> {
    let Some(root) = framerush_steam::locate().context("no se pudo buscar Steam")? else {
        println!("Steam no está instalado{NOT_SEARCHED_NOTE}");
        return Ok(());
    };
    println!("Steam: {}", root.display());
    let found = framerush_steam::installed_apps(&root).context("no se pudo leer Steam")?;
    for app in &found.apps {
        println!("{:>8}  {}  {}", app.appid, app.name, app.dir.display());
    }
    for e in &found.errors {
        println!("aviso: {e}");
    }
    let running = framerush_steam::running_app_id()
        .with_context(|| format!("no se pudo leer {APPID_SOURCE}"))?;
    let foreground = foreground_exe()?;
    let Some((app, source)) = framerush_steam::detect(&found.apps, running, foreground.as_deref())
    else {
        println!("Juego en marcha: ninguno");
        return Ok(());
    };
    let source = match source {
        framerush_steam::Source::RunningAppId => APPID_SOURCE,
        framerush_steam::Source::Foreground => "primer plano",
    };
    println!(
        "Juego en marcha: {} ({}), según {source}",
        app.name, app.appid
    );
    let processes = scan_processes().context("no se pudo listar los procesos")?;
    for p in framerush_steam::game_processes(app, &processes) {
        println!("  {:>6}  {}", p.target.pid, p.target.exe_path.display());
    }
    Ok(())
}

/// Exe de la ventana en primer plano (desde una terminal, la propia terminal).
#[cfg(windows)]
fn foreground_exe() -> Result<Option<PathBuf>> {
    use framerush_platform::ProcessControl;
    let w = framerush_platform::WindowsPlatform::new();
    Ok(w.foreground()
        .context("no se pudo leer la ventana en primer plano")?
        .map(|t| t.exe_path))
}

#[cfg(not(windows))]
fn foreground_exe() -> Result<Option<PathBuf>> {
    Ok(None)
}

fn power_set(id: &str, yes: bool) -> Result<()> {
    let (plans, active) = native_power()?;
    let Some(plan) = plans.into_iter().find(|p| p.id.eq_ignore_ascii_case(id)) else {
        bail!("no hay ningún plan `{id}` en este equipo (`framerush power` los lista)");
    };
    if plan.id == active.id {
        println!("«{}» ya es el plan activo.", plan.name);
        return Ok(());
    }
    if !yes {
        println!(
            "Se activaría «{}» en lugar de «{}» (sesión). Repite con --yes.",
            plan.name, active.name
        );
        return Ok(());
    }
    let request = ApplyRequest {
        power_plan: Some(plan),
        ..ApplyRequest::default()
    };
    print_report(&run(Op::Apply(Box::new(request)))?);
    println!("Deshacer: `framerush undo` (último apply) o `framerush revert` (toda la sesión).");
    Ok(())
}

/// Fuentes de sensores del equipo (`framerush_sensors::detect`; el tacómetro de la GPU por
/// NVAPI es el último recurso). Se dice cuáles se consultaron.
fn sensor_providers(elevate: bool) -> Result<Vec<Box<dyn framerush_sensors::SensorProvider>>> {
    match framerush_sensors::NvidiaGpus::open() {
        Ok(gpus) => {
            for g in gpus.gpus() {
                match g.slowdown_c {
                    Some(c) => println!("{}: slowdown a {c:.0} °C", g.name),
                    None => println!("{}: umbral de slowdown no disponible", g.name),
                }
            }
        }
        Err(e) => println!("{e}"),
    }
    let mut sources = framerush_sensors::detect();
    if !sources.needs_admin.is_empty() {
        let names = sources.needs_admin.join(", ");
        if elevate {
            sources = elevated_sources(&names)?;
        } else {
            println!("{names} solo se lee con admin: repite con `--elevate` (UAC).");
        }
    }
    println!("Fuentes consultadas: {}", sources.checked.join(", "));
    Ok(sources.providers)
}

#[cfg(windows)]
fn elevated_sources(names: &str) -> Result<framerush_sensors::Sources> {
    println!("Se abre el helper elevado (UAC) para leer {names}.");
    let helper =
        framerush_platform::Helper::launch(&helper_exe()?).context("no se pudo abrir el helper")?;
    Ok(framerush_sensors::detect_elevated(helper))
}

/// Fuera de Windows ninguna fuente pide admin todavía.
#[cfg(not(windows))]
fn elevated_sources(names: &str) -> Result<framerush_sensors::Sources> {
    bail!("{names} pide admin y en este sistema no hay helper")
}

fn print_sensors(sensors: &[framerush_sensors::Sensor]) {
    if sensors.is_empty() {
        println!("No se encontró ningún sensor de CPU, GPU ni ventiladores.");
    }
    for s in sensors {
        println!("{s}");
    }
}

fn sensors(watch: bool, elevate: bool) -> Result<()> {
    let mut providers = sensor_providers(elevate)?;
    if !watch {
        let sensors: Vec<_> = providers.iter_mut().flat_map(|p| p.read()).collect();
        print_sensors(&sensors);
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let _poller = framerush_sensors::Poller::spawn(
        providers,
        framerush_sensors::POLL_INTERVAL,
        move |sensors| {
            let _ = tx.send(sensors);
        },
    );
    for sensors in rx {
        println!();
        print_sensors(&sensors);
    }
    Ok(())
}

/// Perfil del equipo con la plataforma nativa (R8).
#[cfg(windows)]
fn native_device(os: Os) -> DeviceProfile {
    let mut device = framerush_device::detect(&framerush_platform::WindowsPlatform::new(), os);
    // El umbral de slowdown viene de NVML (sensores), no de la plataforma.
    if let Ok(nvidia) = framerush_sensors::NvidiaGpus::open() {
        nvidia.fill_slowdown(&mut device.gpus);
    }
    device
}

/// Perfil del equipo con sysfs y procfs (R8).
#[cfg(target_os = "linux")]
fn native_device(_os: Os) -> DeviceProfile {
    let mut device = framerush_device::linux::detect();
    // El umbral de slowdown viene de NVML (sensores), como en Windows.
    if let Ok(nvidia) = framerush_sensors::NvidiaGpus::open() {
        nvidia.fill_slowdown(&mut device.gpus);
    }
    device
}

/// Perfil del equipo con sysctl, Metal e IOKit (R8).
#[cfg(target_os = "macos")]
fn native_device(os: Os) -> DeviceProfile {
    framerush_device::detect(&framerush_platform::MacosPlatform::new(), os)
}

/// En otros SO no hay plataforma nativa: solo el SO.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn native_device(os: Os) -> DeviceProfile {
    DeviceProfile::undetected(os)
}

/// Planes de energía de la plataforma nativa y el activo.
#[cfg(any(windows, target_os = "linux"))]
fn native_power() -> Result<(Vec<PowerPlan>, PowerPlan)> {
    use framerush_platform::PowerControl;
    let w = Native::new();
    let plans = w
        .power_plans()
        .context("no se pudo leer los planes de energía")?;
    let active = w
        .active_power_plan()
        .context("no se pudo leer el plan de energía activo")?;
    Ok((plans, active))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn native_power() -> Result<(Vec<PowerPlan>, PowerPlan)> {
    bail!("los planes de energía solo están implementados en Windows y Linux por ahora")
}

fn undo() -> Result<()> {
    print_report(&run(Op::Undo)?);
    Ok(())
}

fn revert() -> Result<()> {
    print_report(&run(Op::Revert)?);
    Ok(())
}

/// Vista Estado (PLAN.md It5.6). Solo lee: el journal y el valor actual de cada ajuste.
fn status(json: bool) -> Result<()> {
    let path = data_dir()?.join("session.json");
    let journal = FileStore::new(&path)
        .load()
        .with_context(|| format!("no se pudo leer el journal {}", path.display()))?;
    let session = status_lines(&journal, Lang::Es);
    let applied = |tweak: Tweak| {
        journal.entries.iter().any(|e| {
            e.status == EntryStatus::Done
                && matches!(e.change, Change::Tweak { tweak: t, .. } if t == tweak)
        })
    };
    let tweaks = tweak_states()?;
    let os = Os::current().context("sistema operativo no admitido")?;
    let mut system = system_state(&native_device(os), Lang::Es);
    system.extend(game_configs());
    if json {
        let tweaks: Vec<_> = tweaks
            .iter()
            .map(|(t, values)| {
                serde_json::json!({ "tweak": t, "values": values, "applied": applied(*t) })
            })
            .collect();
        let out = serde_json::json!({ "session": session, "tweaks": tweaks, "system": system });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    if session.is_empty() {
        println!("Sesión: no hay sesión abierta.");
    } else {
        println!("Sesión: abierta ({} cambios)", session.len());
        for l in &session {
            let scope = match l.scope {
                Scope::Session => "sesión",
                Scope::Persistent => "persistente",
            };
            let state = match l.status {
                EntryStatus::Done => "hecho",
                EntryStatus::Pending => "pendiente",
                EntryStatus::Failed => "fallido",
            };
            println!("  lote {:<3} {scope:<11} {state:<9} {}", l.batch, l.what);
        }
    }
    println!(
        "
Equipo (ahora):"
    );
    for l in &system {
        println!("  {:<28} {}", l.label, l.value);
    }
    if !tweaks.is_empty() {
        println!("\nAjustes del sistema (valor actual):");
        for (t, values) in &tweaks {
            let mark = if applied(*t) {
                " · aplicado por FrameRush"
            } else {
                ""
            };
            let unread = if values.is_empty() {
                " · solo se lee como administrador"
            } else {
                ""
            };
            println!("  {}{mark}{unread}", t.id());
            for v in values {
                let value = match &v.value {
                    Some(SavedData::Number(n)) => n.to_string(),
                    Some(SavedData::Text(s)) => format!("\"{s}\""),
                    None => "(no existe)".to_owned(),
                };
                println!("      {} = {value}", v.location);
            }
        }
    }
    Ok(())
}

/// Config de cada juego de Steam instalado que tiene adaptador (`game-config-lock`). Sin Steam,
/// nada.
#[cfg(windows)]
fn game_configs() -> Vec<StateLine> {
    let w = framerush_platform::WindowsPlatform::new();
    let Ok(Some(root)) = framerush_steam::locate() else {
        return vec![];
    };
    let Ok(found) = framerush_steam::installed_apps(&root) else {
        return vec![];
    };
    found
        .apps
        .iter()
        .filter_map(|app| framerush_games::adapter(app.appid).map(|a| (a, app)))
        .flat_map(|(adapter, app)| {
            let install = framerush_games::Install {
                dir: &app.dir,
                steam_root: &root,
            };
            framerush_core::game_config_state(
                &w,
                adapter.name(),
                &adapter.config_files(install),
                Lang::Es,
            )
        })
        .collect()
}

#[cfg(not(windows))]
fn game_configs() -> Vec<StateLine> {
    vec![]
}

/// Valor actual de cada ajuste que admite la plataforma nativa. Leer no pide admin, salvo el
/// arranque de `vbs-hvci-off` (sale sin valores).
#[cfg(windows)]
fn tweak_states() -> Result<Vec<(Tweak, Vec<SavedValue>)>> {
    use framerush_platform::SystemTweaks;
    let w = framerush_platform::WindowsPlatform::new();
    w.supported_tweaks()
        .into_iter()
        .map(|t| {
            // El arranque de `vbs-hvci-off` solo se lee elevado: sin admin, sin valores.
            let values = match w.read_tweak(t) {
                Err(framerush_platform::PlatformError::AccessDenied(_)) => vec![],
                other => other.with_context(|| format!("no se pudo leer {}", t.id()))?,
            };
            Ok((t, values))
        })
        .collect()
}

#[cfg(not(windows))]
fn tweak_states() -> Result<Vec<(Tweak, Vec<SavedValue>)>> {
    Ok(vec![])
}

/// Operación del motor sobre la plataforma nativa.
#[derive(Debug)]
#[cfg_attr(
    not(any(windows, target_os = "linux")),
    expect(dead_code, reason = "en macOS `run` todavía no ejecuta nada")
)]
enum Op<'a> {
    Apply(Box<ApplyRequest<'a>>),
    Undo,
    Revert,
    /// Lo de sesión (Turbo al cerrarse el juego, `auto-revert-on-exit`).
    RevertSession,
    /// Solo reanudar lo congelado (Turbo sin `auto-revert-on-exit`, P5).
    ResumeFrozen,
    /// Reanudar lo que congeló otro programa (`framerush frozen --resume`).
    ResumeForeign(Vec<framerush_platform::Target>),
}

#[cfg(windows)]
fn run(op: Op<'_>) -> Result<Report> {
    let platform = platform_for(&op)?;
    run_on(&platform, op)
}

/// Plataforma para `op`: con el helper elevado (UAC) si algo lo pide. Turbo la guarda para toda
/// la sesión y así no pide UAC en cada re-escaneo.
#[cfg(windows)]
fn platform_for(op: &Op<'_>) -> Result<framerush_platform::WindowsPlatform> {
    use framerush_platform::{Helper, WindowsPlatform};

    Ok(if needs_helper(op)? {
        println!("Hay cambios que piden admin: se abre el helper elevado (UAC).");
        let helper = Helper::launch(&helper_exe()?).context("no se pudo abrir el helper")?;
        WindowsPlatform::with_helper(helper)
    } else {
        WindowsPlatform::new()
    })
}

/// `true` si `op` toca algo que pide admin, y por tanto el helper elevado.
#[cfg(windows)]
fn needs_helper(op: &Op<'_>) -> Result<bool> {
    use framerush_platform::{SystemTweaks, WindowsPlatform};

    let store = store()?;
    let unelevated = WindowsPlatform::new();
    let admin = |t: Tweak| unelevated.tweak_requires_admin(t);
    Ok(match &op {
        Op::Apply(request) => {
            request.tweaks.iter().any(|t| admin(*t))
                || !request.memory.is_empty()
                || !request.defender_exclusions.is_empty()
                || request.game.as_ref().is_some_and(|g| g.persistent_priority)
                || request.items.iter().any(|i| match &i.subject {
                    Subject::Processes(ps) => ps.iter().any(|p| p.own != Some(true)),
                    // Detener un servicio siempre pide admin.
                    Subject::Services(names) => !names.is_empty(),
                })
                || foreign(request.game.iter().flat_map(|g| &g.targets))?
        }
        Op::Undo | Op::Revert | Op::RevertSession | Op::ResumeFrozen => {
            let pending = pending_changes(op, &store)?;
            pending.iter().any(|c| match c {
                Change::Tweak { tweak, .. } => admin(*tweak),
                Change::PersistentPriority { .. }
                | Change::StopService { .. }
                | Change::DefenderExclusion { .. } => true,
                _ => false,
            }) || foreign(pending.iter().filter_map(|c| c.target()))?
        }
        Op::ResumeForeign(targets) => foreign(targets.iter())?,
    })
}

#[cfg(target_os = "linux")]
fn run(op: Op<'_>) -> Result<Report> {
    let platform = platform_for(&op)?;
    run_on(&platform, op)
}

/// Plataforma para `op`: con el helper (`pkexec`) si algo pide privilegios. En Linux los piden
/// los servicios (polkit de systemd), los procesos de otro usuario (P12) y bajar el `nice`
/// (setpriority(2)): subir la prioridad del juego o devolver la suya a un proceso al que se le
/// bajó.
#[cfg(target_os = "linux")]
fn platform_for(op: &Op<'_>) -> Result<Native> {
    let needs_helper = match &op {
        Op::Apply(request) => {
            request.items.iter().any(|i| match &i.subject {
                Subject::Processes(ps) => ps.iter().any(|p| p.own != Some(true)),
                Subject::Services(names) => !names.is_empty(),
            }) || request
                .game
                .as_ref()
                .is_some_and(|g| !g.targets.is_empty() && g.priority > Priority::Normal)
                || foreign(request.game.iter().flat_map(|g| &g.targets))?
        }
        Op::Undo | Op::Revert | Op::RevertSession | Op::ResumeFrozen => {
            let pending = pending_changes(op, &store()?)?;
            pending.iter().any(|c| match c {
                Change::StopService { .. } => true,
                Change::Priority {
                    previous, applied, ..
                } => previous > applied,
                _ => false,
            }) || foreign(pending.iter().filter_map(|c| c.target()))?
        }
        Op::ResumeForeign(targets) => foreign(targets.iter())?,
    };
    Ok(if needs_helper {
        println!("Hay cambios que piden privilegios: se abre el helper con pkexec (polkit).");
        let helper = framerush_platform::Helper::launch(&helper_exe()?)
            .context("no se pudo abrir el helper")?;
        Native::with_helper(helper)
    } else {
        Native::new()
    })
}

/// Cambios del journal que tocaría `op` (deshacer, restaurar o reanudar), sin los fallidos.
#[cfg(any(windows, target_os = "linux"))]
fn pending_changes(op: &Op<'_>, store: &FileStore) -> Result<Vec<Change>> {
    let journal = store.load()?;
    let last = journal.last_batch();
    Ok(journal
        .entries
        .into_iter()
        .filter(|e| e.status != EntryStatus::Failed)
        .filter(|e| !matches!(op, Op::Undo) || Some(e.batch) == last)
        .map(|e| e.change)
        .collect())
}

/// Ejecuta `op` con el journal de la CLI sobre `platform`.
#[cfg(any(windows, target_os = "linux"))]
fn run_on(platform: &Native, op: Op<'_>) -> Result<Report> {
    let store = store()?;
    let engine = framerush_core::Engine::new(platform, &store);
    Ok(match op {
        Op::Apply(request) => engine.apply(&request).context("no se pudo aplicar")?,
        Op::Undo => engine.undo_last().context("no se pudo deshacer")?,
        Op::Revert => engine.revert_all().context("no se pudo restaurar")?,
        Op::RevertSession => engine
            .revert_session()
            .context("no se pudo deshacer lo de sesión")?,
        Op::ResumeFrozen => engine
            .resume_frozen()
            .context("no se pudo reanudar lo congelado")?,
        Op::ResumeForeign(targets) => engine
            .resume_foreign(&targets)
            .context("no se pudo reanudar lo congelado por otro programa")?,
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run(_op: Op<'_>) -> Result<Report> {
    bail!("apply, undo y revert solo están implementados en Windows y Linux por ahora")
}

/// P12: alguno de `targets` sigue vivo y no es propio (otro usuario, SYSTEM o elevado), así
/// que solo el helper puede tocarlo.
#[cfg(any(windows, target_os = "linux"))]
fn foreign<'a>(mut targets: impl Iterator<Item = &'a framerush_platform::Target>) -> Result<bool> {
    let running = scan_processes().context("no se pudo listar los procesos")?;
    Ok(targets.any(|t| {
        running
            .iter()
            .any(|p| p.target == *t && p.own != Some(true))
    }))
}

/// `framerush-helper`, junto al ejecutable de la CLI.
#[cfg(any(windows, target_os = "linux"))]
fn helper_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("no se encontró el ejecutable de la CLI")?;
    let helper = exe.with_file_name(format!("framerush-helper{}", std::env::consts::EXE_SUFFIX));
    if !helper.is_file() {
        bail!(
            "falta {} (compílalo con `cargo build --workspace`)",
            helper.display()
        );
    }
    Ok(helper)
}

/// Ajustes que admite la plataforma nativa y, de ellos, los que piden admin.
#[cfg(any(windows, target_os = "linux"))]
fn native_tweaks() -> (Vec<Tweak>, Vec<Tweak>) {
    use framerush_platform::SystemTweaks;
    let w = Native::new();
    let all = w.supported_tweaks();
    let admin = all
        .iter()
        .copied()
        .filter(|t| w.tweak_requires_admin(*t))
        .collect();
    (all, admin)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn native_tweaks() -> (Vec<Tweak>, Vec<Tweak>) {
    (vec![], vec![])
}

/// Servicios de las reglas que existen en este equipo, con su estado (SCM en Windows, systemd
/// en Linux). Los que no se pudieron leer se avisan y no se listan.
#[cfg(any(windows, target_os = "linux"))]
fn native_services(
    rules: &[framerush_core::Rule],
    os: Os,
) -> Vec<(String, framerush_platform::ServiceState)> {
    let w = Native::new();
    let (found, errors) = framerush_core::scan_services(&w, rules, os);
    for e in errors {
        println!("Aviso: no se pudo leer el servicio {e}");
    }
    found
}

#[cfg(not(any(windows, target_os = "linux")))]
fn native_services(
    _rules: &[framerush_core::Rule],
    _os: Os,
) -> Vec<(String, framerush_platform::ServiceState)> {
    vec![]
}

/// La plataforma nativa puede fijar la afinidad de un proceso (macOS no: `Capabilities`).
fn native_affinity() -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        use framerush_platform::Capabilities;
        Native::new().capabilities().affinity
    }
    #[cfg(target_os = "macos")]
    {
        use framerush_platform::Capabilities;
        framerush_platform::MacosPlatform::new()
            .capabilities()
            .affinity
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    false
}

/// Operaciones de memoria que admite la plataforma nativa.
fn native_memory() -> Vec<MemoryOp> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        use framerush_platform::Capabilities;
        if Native::new().capabilities().memory {
            return MemoryOp::ALL.to_vec();
        }
    }
    vec![]
}

/// Avisa en la carpeta de datos de que esta CLI mide ([`framerush_platform::BenchMark`]): la
/// GUI pausa su contador de FPS en vivo mientras dure. `None` si no se pudo; la medición sigue.
#[cfg(windows)]
fn mark_measuring() -> Option<framerush_platform::BenchMark> {
    let mark = scan_processes()
        .context("no se pudo listar los procesos")
        .and_then(|ps| {
            let me = ps
                .into_iter()
                .find(|p| p.target.pid == std::process::id())
                .context("este proceso no aparece en la lista")?;
            let dir = data_dir()?;
            Ok(framerush_platform::BenchMark::create(&dir, &me.target)?)
        });
    mark.inspect_err(|e| {
        tracing::warn!(error = %format!("{e:#}"), "no se pudo avisar a la GUI de que se mide");
    })
    .ok()
}

/// Reglas embebidas más el paquete firmado de la carpeta de datos (PLAN.md It4.2). Si el
/// paquete se ignora, se avisa y quedan las embebidas.
fn installed_rules() -> Result<Vec<framerush_core::Rule>> {
    let (rules, pack) = framerush_rules::installed(framerush_platform::data_dir().as_deref())
        .context("las reglas embebidas no son válidas")?;
    match pack {
        framerush_rules::PackStatus::Absent => {}
        framerush_rules::PackStatus::Loaded { .. } => tracing::info!("{pack}"),
        framerush_rules::PackStatus::Ignored(_) => eprintln!("Aviso: {pack}."),
    }
    Ok(rules)
}

/// Carpeta de datos (PLAN.md It1.1): `FRAMERUSH_DATA_DIR` o la del SO
/// ([`framerush_platform::data_dir`]).
fn data_dir() -> Result<PathBuf> {
    framerush_platform::data_dir()
        .context("no hay carpeta de datos para el journal: fija FRAMERUSH_DATA_DIR")
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn store() -> Result<FileStore> {
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("no se pudo crear {}", dir.display()))?;
    Ok(FileStore::new(dir.join("session.json")))
}

/// Aviso de "Restaurar sesión anterior" (PLAN.md It1.1).
fn notify_open_session() {
    let Ok(dir) = data_dir() else { return };
    let path = dir.join("session.json");
    if !path.exists() {
        return;
    }
    match FileStore::new(&path).load() {
        Ok(j) if j.is_open() => {
            println!("Hay una sesión sin cerrar: `framerush revert` la restaura.\n")
        }
        Ok(_) => {}
        Err(e) => println!("El journal {} no se puede leer: {e}\n", path.display()),
    }
}

fn print_plan(
    plan: &Plan,
    checked: &[&PlanItem],
    tweaks: &[Tweak],
    memory_ops: &[MemoryOp],
    device: &DeviceProfile,
) {
    if !plan.game_tuning_allowed() {
        println!(
            "Anticheat en ejecución: {}. Al juego solo se le toca la prioridad; \
             afinidad y timer quedan desactivados.\n",
            plan.anticheats.join(", ")
        );
    }
    if plan.items.is_empty() {
        println!("Ninguna regla coincide con lo que está en ejecución.");
    }
    for item in &plan.items {
        let on = checked.iter().any(|c| c.rule_id == item.rule_id);
        print_item(item, on);
    }
    let memory: u64 = checked.iter().map(|i| i.memory_bytes()).sum();
    println!(
        "\n{} de {} filas marcadas · {:.0} MB de RAM en procesos marcados",
        checked.len(),
        plan.items.len(),
        mib(memory)
    );
    if !(plan.tweaks.is_empty()
        && plan.optional_tweaks.is_empty()
        && plan.locked_tweaks.is_empty()
        && plan.blocked_tweaks.is_empty())
    {
        println!(
            "\nAjustes del sistema (sesión: vuelve al cerrar el juego; persistente: solo `revert`):"
        );
        for t in plan.tweaks.iter().chain(&plan.optional_tweaks) {
            let mark = if tweaks.contains(t) { "x" } else { " " };
            println!("[{mark}] {:<28} {}", t.id(), scope_name(*t));
        }
        for t in &plan.locked_tweaks {
            println!("[ ] {:<28} {} · requiere admin", t.id(), scope_name(*t));
        }
        for (t, why) in &plan.blocked_tweaks {
            println!("[ ] {:<28} bloqueado: {why}", t.id());
        }
        if plan
            .tweaks
            .iter()
            .chain(&plan.optional_tweaks)
            .any(|t| *t == Tweak::VbsHvciOff)
        {
            println!(
                "    vbs-hvci-off: con --yes pide --confirm-compat; deja sin {}",
                compat_list(device)
            );
        }
    }
    if !(plan.memory.is_empty() && plan.locked_memory.is_empty()) {
        println!("\nMemoria (antes de todo lo demás; no hay nada que revertir):");
        for m in &plan.memory {
            let mark = if memory_ops.contains(m) { "x" } else { " " };
            println!("[{mark}] {}", m.id());
        }
        for m in &plan.locked_memory {
            println!("[ ] {:<28} requiere admin", m.id());
        }
    }
}

fn scope_name(tweak: Tweak) -> &'static str {
    match (tweak_scope(tweak), tweak_requires_reboot(tweak)) {
        (Scope::Session, _) => "sesión",
        (Scope::Persistent, false) => "persistente",
        (Scope::Persistent, true) => "persistente · requiere reinicio",
    }
}

/// `compat-warning` (PLAN.md V6): lo instalado que deja de funcionar sin el hipervisor.
fn compat_list(device: &DeviceProfile) -> String {
    if device.virtualization.is_empty() {
        "nada de lo detectado (WSL2, Docker, Hyper-V, Sandbox ni emuladores con WHPX)".into()
    } else {
        device.virtualization.join(", ")
    }
}

fn print_item(item: &PlanItem, checked: bool) {
    let mark = if checked { "x" } else { " " };
    let lock = if item.locked {
        " · requiere admin"
    } else {
        ""
    };
    let what = match &item.subject {
        Subject::Processes(ps) => format!(
            "{} proceso(s), {:.0} MB",
            ps.len(),
            mib(item.memory_bytes())
        ),
        Subject::Services(names) => names.join(", "),
    };
    println!(
        "[{mark}] {:<20} {:<14} {:?}/{:?} desde {}{lock}\n      {} — {what}",
        item.rule_id,
        format!("{:?}", item.action),
        item.category,
        item.risk,
        item.min_level,
        item.description,
    );
}

fn print_report(report: &Report) {
    if report.lines.is_empty() {
        println!("No había nada que hacer.");
        return;
    }
    for line in &report.lines {
        let (mark, why) = match &line.outcome {
            Outcome::Done => ("ok", String::new()),
            Outcome::Skipped(why) => ("--", format!(" ({why})")),
            Outcome::Failed(e) => {
                tracing::warn!(what = %line.what, error = %e, "acción fallida");
                ("!!", format!(" ({e})"))
            }
        };
        println!("[{mark}] {}{why}", line.what);
    }
    tracing::info!(
        done = report.done(),
        failed = report.failed(),
        total = report.lines.len(),
        "resultado"
    );
    println!(
        "{} hechos · {} fallidos · {} en total",
        report.done(),
        report.failed(),
        report.lines.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use framerush_platform::{StartTime, Target};

    #[test]
    fn reboot_and_compat_are_spelled_out() {
        assert_eq!(
            scope_name(Tweak::VbsHvciOff),
            "persistente · requiere reinicio"
        );
        assert_eq!(scope_name(Tweak::GameDvrOff), "persistente");
        let mut device = DeviceProfile::undetected(framerush_platform::Os::Windows);
        device.virtualization = vec!["WSL2".into(), "Docker Desktop".into()];
        assert_eq!(compat_list(&device), "WSL2, Docker Desktop");
        device.virtualization.clear();
        assert!(compat_list(&device).starts_with("nada de lo detectado"));
    }

    fn proc(pid: u32, name: &str) -> ProcessInfo {
        ProcessInfo {
            target: Target {
                pid,
                start_time: StartTime(1),
                exe_path: PathBuf::from(name),
            },
            name: name.into(),
            memory_bytes: 0,
            cpu_percent: None,
            own: Some(true),
            framerush: false,
            packaged: false,
        }
    }

    /// `--include edge` vale aunque Edge esté cerrado (Turbo lo recoge en el re-escaneo); una
    /// errata sigue siendo un error.
    #[cfg(windows)]
    #[test]
    fn a_rule_without_processes_is_known_but_a_typo_is_not() {
        assert!(is_rule_of_this_os("edge").unwrap());
        assert!(!is_rule_of_this_os("edgee").unwrap());
    }

    /// Lo que marca el checklist de la CLI, y por tanto lo que vigila el re-escaneo de Turbo:
    /// el nivel o `--include`, sin `--exclude` ni candados.
    #[test]
    fn a_row_is_marked_by_the_level_or_include_unless_excluded_or_locked() {
        let row = |id: &str, default_checked, locked| PlanItem {
            rule_id: id.into(),
            category: framerush_core::Category::Updater,
            subject: Subject::Processes(vec![proc(1, "x.exe")]),
            action: Action::Suspend,
            risk: framerush_core::Risk::Low,
            min_level: Level::Normal,
            description: String::new(),
            requires_admin: false,
            locked,
            default_checked,
        };
        let (include, exclude) = (vec!["edge".to_owned()], vec!["onedrive".to_owned()]);
        assert!(marked(&row("chrome", true, false), &include, &exclude));
        assert!(marked(&row("edge", false, false), &include, &exclude));
        assert!(!marked(&row("firefox", false, false), &include, &exclude));
        assert!(!marked(&row("onedrive", true, false), &include, &exclude));
        assert!(!marked(&row("edge", true, true), &include, &exclude));
    }

    /// P6: en Turbo solo cerrar pasa a congelar; las demás acciones (bajar prioridad, detener
    /// un servicio) siguen su propia fila.
    #[test]
    fn p6_turbo_turns_kill_into_freeze_only() {
        let row = |action, subject| PlanItem {
            rule_id: "r".into(),
            category: framerush_core::Category::Updater,
            subject,
            action,
            risk: framerush_core::Risk::Low,
            min_level: Level::Normal,
            description: String::new(),
            requires_admin: false,
            locked: false,
            default_checked: true,
        };
        let procs = || Subject::Processes(vec![proc(1, "updater.exe")]);
        let cases = [
            (Action::Kill, procs(), Action::Suspend),
            (Action::Suspend, procs(), Action::Suspend),
            (Action::LowerPriority, procs(), Action::LowerPriority),
            (
                Action::StopService,
                Subject::Services(vec!["WSearch".into()]),
                Action::StopService,
            ),
        ];
        for (action, subject, expected) in cases {
            let item = row(action, subject);
            let frozen = freeze_instead_of_kill(item.clone());
            assert_eq!(frozen.action, expected, "{action:?}");
            assert_eq!(frozen.subject, item.subject, "mismos objetivos");
        }
    }

    #[test]
    fn finds_the_game_by_name_or_pid() {
        let ps = [proc(1, "Game.exe"), proc(2, "other.exe")];
        assert_eq!(find_game(&ps, "game").unwrap().target.pid, 1);
        assert_eq!(find_game(&ps, "GAME.EXE").unwrap().target.pid, 1);
        assert_eq!(find_game(&ps, "2").unwrap().target.pid, 2);
        assert!(find_game(&ps, "missing.exe").is_err());
    }

    #[test]
    fn duplicated_names_ask_for_the_pid() {
        let ps = [proc(1, "game.exe"), proc(2, "game.exe")];
        let err = find_game(&ps, "game.exe").unwrap_err().to_string();
        assert!(err.contains("PID 1, 2"), "{err}");
    }

    #[test]
    fn a_protected_process_cannot_be_the_game() {
        let ps = [proc(1, "dwm.exe")];
        assert!(find_game(&ps, "dwm.exe").is_err());
    }
}
