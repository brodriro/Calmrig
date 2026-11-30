//! Aplicar, deshacer y restaurar desde la GUI con `core::Engine`, como la CLI.
//!
//! La UI manda lo que el usuario dejó marcado (ids de reglas y de ajustes) y aquí se vuelve a
//! planificar con el equipo de ahora: nunca se aplica una lista vieja del snapshot. Lo que la
//! UI marca y aún no está conectado (juego, Turbo, ajustes sin backend) vuelve en `not_wired`
//! para que la UI lo diga en vez de darlo por hecho.

use crate::snapshot::{Inputs, data_dir, game_targets, inputs, session_targets, steam_install};
use anyhow::{Context, Result};
use framerush_core::{
    Action, ApplyRequest, FileStore, GameBoost, Lang, Level, OnProgress, Outcome, PlanItem,
    PlanOptions, RefreshRate, Report, Subject, defaults, persistent_priority_default, plan,
};
use framerush_platform::{DefenderExclusion, PlatformError, Priority, Target};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// Ids de design/SETTINGS.md que no son reglas ni ajustes de `Tweak`/`MemoryOp`.
const POWER_PLAN: &str = "power-plan";
const CUSTOM_POWER_PLAN: &str = "custom-power-plan";
const CSTATES_OFF: &str = "cstates-off";
const CPU_BOOST_OFF: &str = "cpu-boost-off";
const REFRESH_RATE_MAX: &str = "refresh-rate-max";
/// Ajustes del exe del juego que llegan como ids de `settings`.
const PERSISTENT_PRIORITY: &str = "game-priority-persistent";
const FSO_OFF: &str = "fullscreen-optimizations-off";
/// `linux-gamemode`: registrar el juego en Feral GameMode durante la sesión (P16).
const GAMEMODE: &str = "linux-gamemode";
/// `defender-exclusions`: opt-in, carpeta y exe del juego (It5.9).
const DEFENDER_EXCLUSIONS: &str = "defender-exclusions";
/// `game-config-lock` llega en `settings` (es del nivel); lo aplica el adaptador.
const GAME_CONFIG_LOCK: &str = "game-config-lock";

/// Lo que el usuario dejó marcado en la UI.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    /// 1 = Normal, 2 = Agresivo, 3 = Extremo.
    level: u8,
    /// `rule_id` de las filas marcadas.
    rows: Vec<String>,
    /// `data-setting` de los ajustes marcados del nivel.
    settings: Vec<String>,
    /// Índice del plan de energía elegido en `device.power.plans`.
    power_plan: Option<usize>,
    /// El juego elegido en `game-target` y su panel; `null` sin juegos.
    game: Option<GameSelection>,
    /// `auto-revert-on-exit`: al cerrarse el juego, el watchdog revierte lo de sesión (P5).
    auto_revert: bool,
    /// Sesión Turbo (`launch-game`, It5.2); `null` en un Aplicar normal.
    #[serde(default)]
    turbo: Option<TurboSelection>,
    /// `keep-alive-list` tal como la dejó el usuario (P7); `null` = la del equipo.
    #[serde(default)]
    keep_alive: Option<Vec<String>>,
    /// Idioma de la UI: el informe, las notas y los errores salen en él.
    #[serde(default)]
    pub lang: Lang,
}

/// `keep-alive-list`: la de la UI o, sin ella, la del equipo (R8: la UI arranca con esa).
fn keep_alive(list: Option<&[String]>, device: &framerush_device::DeviceProfile) -> Vec<String> {
    list.map_or_else(|| defaults::keep_alive(device).value, <[String]>::to_vec)
}

/// Opciones de Turbo de la UI.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurboSelection {
    /// `turbo-rescan`: segundos entre escaneos (30 / 60 / 120).
    rescan_secs: u64,
}

/// Turbo en marcha (P6): las filas marcadas que congelar, también en cada `turbo-rescan`.
#[derive(Debug, Clone)]
pub struct Turbo {
    appid: u32,
    level: Level,
    /// Filas marcadas con acción congelar o cerrar (en Turbo, cerrar pasa a congelar).
    rows: Vec<String>,
    /// `keep-alive-list` del Aplicar: también vale en cada re-escaneo (P7).
    keep_alive: Vec<String>,
    pub every: Duration,
    /// Idioma del Aplicar, también para cada re-escaneo.
    lang: Lang,
}

/// Lo que vigila el watchdog tras un Aplicar.
#[derive(Debug, Clone)]
pub struct WatchPlan {
    pub game: Vec<Target>,
    /// `auto-revert-on-exit`: al salir se revierte lo de sesión; si no, solo se reanudan los
    /// congelados de Turbo (P5).
    pub revert_session: bool,
    pub turbo: Option<Turbo>,
    /// Idioma del Aplicar: el informe de `game-exited` sale en él.
    pub lang: Lang,
}

/// Panel del juego (R3).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSelection {
    appid: u32,
    priority: GamePriority,
    /// Segunda confirmación de Tiempo real (It1.5).
    realtime_confirmed: bool,
    /// CPU lógicas de `cpu-affinity-cores` si `cpu-affinity` está marcado.
    affinity: Option<Vec<usize>>,
    /// `gpu-preference = alto`.
    high_performance_gpu: bool,
    /// Panel del adaptador (It5.1); `null` si el juego no tiene.
    adapter: Option<AdapterSelection>,
}

/// Panel del adaptador del juego. `game-config-lock` va en `settings`.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterSelection {
    /// `game-config-tune` (opt-in).
    tune: bool,
    /// `fps-cap`: 0 = sin tope.
    fps_cap: u32,
    /// `bench-cfg`.
    bench: bool,
    /// `resolution-override`: (ancho, alto) de un modo del monitor principal; `null` = nativa.
    #[serde(default)]
    resolution: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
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

/// Resultado para la UI: una línea por acción.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcomes {
    lines: Vec<Line>,
    done: usize,
    failed: usize,
    /// Marcados que la app todavía no sabe aplicar.
    not_wired: Vec<String>,
    /// Marcados que piden admin y no hay helper elevado.
    needs_admin: Vec<String>,
    /// Lo que se pidió y no se aplicó, con el motivo (juego sin procesos, anticheat...).
    notes: Vec<String>,
    /// Queda una sesión que deshacer.
    session_open: bool,
    /// El watchdog vigila el juego para revertir lo de sesión cuando se cierre.
    watching: bool,
    /// Qué vigilar al cerrar el juego (solo para el backend).
    #[serde(skip)]
    watch: Option<WatchPlan>,
}

impl Outcomes {
    /// Lo que el watchdog debe vigilar; `None` si no hay nada.
    pub fn take_watch(&mut self) -> Option<WatchPlan> {
        self.watch.take()
    }

    pub fn set_watching(&mut self, watching: bool) {
        self.watching = watching;
    }

    /// Deja en el log de diagnóstico el resumen de `op` y cada acción fallida.
    pub fn log(&self, op: &str) {
        tracing::info!(
            op,
            done = self.done,
            failed = self.failed,
            not_wired = ?self.not_wired,
            needs_admin = ?self.needs_admin,
            notes = ?self.notes,
            "resultado"
        );
        for line in self.lines.iter().filter(|l| l.outcome == "failed") {
            tracing::warn!(op, what = %line.what, detail = ?line.detail, "acción fallida");
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    what: String,
    /// `done`, `skipped` o `failed`.
    outcome: &'static str,
    detail: Option<String>,
    /// Falló por falta de permisos: sin el helper, la UI pide pulsar el botón de administrador.
    access_denied: bool,
}

fn store(lang: Lang) -> Result<FileStore> {
    let dir = data_dir().context(lang.pick(
        "no hay carpeta de datos: fija FRAMERUSH_DATA_DIR",
        "no data folder: set FRAMERUSH_DATA_DIR",
    ))?;
    Ok(FileStore::new(dir.join("session.json")))
}

fn level(n: u8, lang: Lang) -> Result<Level> {
    Level::ALL
        .get(usize::from(n).wrapping_sub(1))
        .copied()
        .with_context(|| {
            lang.pick(
                format!("nivel desconocido: {n}"),
                format!("unknown level: {n}"),
            )
        })
}

/// Aplica lo marcado. `helper` es el helper elevado si el usuario lo abrió; `progress` recibe
/// cada paso terminado.
pub fn apply(
    selection: &Selection,
    helper: Option<Elevated>,
    progress: OnProgress<'_>,
) -> Result<Outcomes> {
    let lang = selection.lang;
    let level = level(selection.level, lang)?;
    let Inputs {
        device,
        rules,
        processes,
        mut snapshot,
        ..
    } = inputs(lang)?;
    // El juego elegido (si está en marcha) queda fuera del plan aunque Steam no lo dé como el
    // juego en marcha.
    let game_targets = match &selection.game {
        Some(g) => game_targets(g.appid, &processes, lang)?,
        None => vec![],
    };
    if !game_targets.is_empty() {
        snapshot.game = game_targets.clone();
    }
    let keep_alive = keep_alive(selection.keep_alive.as_deref(), &device);
    let options = PlanOptions {
        elevated: helper.is_some(),
        keep_alive: keep_alive.clone(),
        lang,
    };
    let plan = plan(level, &snapshot, &rules, &device, &options);
    let wanted = |id: &str| selection.settings.iter().any(|s| s == id);

    let owned: Vec<PlanItem> = plan
        .items
        .iter()
        .filter(|i| !i.locked && selection.rows.contains(&i.rule_id))
        .cloned()
        .map(|i| {
            if selection.turbo.is_some() {
                freeze_instead_of_kill(i)
            } else {
                i
            }
        })
        .collect();
    let items: Vec<&PlanItem> = owned.iter().collect();
    let mut needs_admin: Vec<String> = plan
        .items
        .iter()
        .filter(|i| i.locked && selection.rows.contains(&i.rule_id))
        .map(|i| i.rule_id.clone())
        .collect();
    let tweaks: Vec<_> = plan
        .tweaks
        .iter()
        .chain(&plan.optional_tweaks)
        .copied()
        .filter(|t| wanted(t.id()))
        .collect();
    needs_admin.extend(
        plan.locked_tweaks
            .iter()
            .filter(|t| wanted(t.id()))
            .map(|t| t.id().to_owned()),
    );
    let memory: Vec<_> = plan
        .memory
        .iter()
        .copied()
        .filter(|m| wanted(m.id()))
        .collect();
    needs_admin.extend(
        plan.locked_memory
            .iter()
            .filter(|m| wanted(m.id()))
            .map(|m| m.id().to_owned()),
    );
    let custom_power_plan = wanted(CUSTOM_POWER_PLAN)
        .then(|| defaults::custom_power_plan_base(level, &device).cloned())
        .flatten();
    // El plan elegido solo se activa si no es el que ya está.
    let power_plan = selection
        .power_plan
        .and_then(|i| device.power_plans.get(i))
        .filter(|p| device.active_power_plan.as_deref() != Some(p.id.as_str()))
        .filter(|_| custom_power_plan.is_none())
        .cloned();
    // Solo dentro del plan propio (la UI lo desactiva sin él).
    let cstates_off = wanted(CSTATES_OFF) && custom_power_plan.is_some();
    let cpu_boost_off = wanted(CPU_BOOST_OFF) && custom_power_plan.is_some();
    let refresh_rates: Vec<RefreshRate> = if wanted(REFRESH_RATE_MAX) {
        defaults::refresh_rate_max(level, &device)
            .into_iter()
            .map(|(d, hz)| RefreshRate {
                display: d.id.clone(),
                hz,
            })
            .collect()
    } else {
        vec![]
    };

    let mut notes = vec![];
    let game = selection.game.as_ref().and_then(|g| {
        if game_targets.is_empty() {
            notes.push(
                lang.pick(
                    "el juego elegido no está en marcha: su prioridad no se toca",
                    "the chosen game is not running: its priority is left alone",
                )
                .to_owned(),
            );
            return None;
        }
        let priority = Priority::from(g.priority);
        let affinity = g.affinity.clone().filter(|_| {
            let allowed = plan.game_tuning_allowed();
            if !allowed {
                let names = plan.anticheats.join(", ");
                notes.push(lang.pick(
                    format!("anticheat en ejecución ({names}): afinidad desactivada (P2)"),
                    format!("anticheat running ({names}): affinity turned off (P2)"),
                ));
            }
            allowed
        });
        let persistent =
            wanted(PERSISTENT_PRIORITY) && persistent_priority_default(level, priority);
        if persistent && helper.is_none() {
            needs_admin.push(PERSISTENT_PRIORITY.to_owned());
        }
        Some(GameBoost {
            targets: game_targets.clone(),
            priority,
            realtime_confirmed: g.realtime_confirmed,
            fullscreen_optimizations_off: wanted(FSO_OFF),
            affinity,
            high_performance_gpu: g.high_performance_gpu
                && defaults::gpu_preference(&device).is_some(),
            persistent_priority: persistent && helper.is_some(),
            gamemode: wanted(GAMEMODE),
        })
    });
    if game.is_none() {
        for id in [FSO_OFF, PERSISTENT_PRIORITY, GAMEMODE] {
            if wanted(id) {
                notes.push(lang.pick(
                    format!("{id}: no hay juego en marcha"),
                    format!("{id}: no game is running"),
                ));
            }
        }
    }

    let game_files = match selection
        .game
        .as_ref()
        .zip(selection.game.as_ref().and_then(|g| g.adapter))
    {
        Some((g, a)) => {
            let options = framerush_games::GameOptions {
                tune: a.tune,
                lock: wanted(GAME_CONFIG_LOCK),
                // La GUI siempre deja el cfg propio (`+exec framerush`); 0 = sin tope.
                fps_cap: Some(a.fps_cap),
                bench: a.bench,
                resolution: a.resolution,
                lang,
            };
            adapter_files(
                g.appid,
                &device,
                options,
                !game_targets.is_empty(),
                &mut notes,
                lang,
            )?
        }
        None => vec![],
    };

    let defender_exclusions = if wanted(DEFENDER_EXCLUSIONS) {
        defender_exclusions(
            selection.game.as_ref().map(|g| g.appid),
            &game_targets,
            &device,
            helper.is_some(),
            &mut needs_admin,
            &mut notes,
            lang,
        )?
    } else {
        vec![]
    };

    let handled = |id: &str| {
        id == POWER_PLAN
            || id == DEFENDER_EXCLUSIONS
            || id == GAME_CONFIG_LOCK
            || id == CUSTOM_POWER_PLAN
            || id == CSTATES_OFF
            || id == CPU_BOOST_OFF
            || id == REFRESH_RATE_MAX
            || id == FSO_OFF
            || id == PERSISTENT_PRIORITY
            || tweaks.iter().any(|t| t.id() == id)
            || memory.iter().any(|m| m.id() == id)
            || needs_admin.iter().any(|n| n == id)
    };
    let not_wired: Vec<String> = selection
        .settings
        .iter()
        .filter(|id| !handled(id))
        .cloned()
        .collect();

    let request = ApplyRequest {
        items,
        tweaks,
        game,
        memory,
        power_plan,
        custom_power_plan,
        cstates_off,
        cpu_boost_off,
        refresh_rates,
        game_files,
        defender_exclusions,
    };
    let report = run(helper, Op::Apply(Box::new(request)), Some(progress), lang)?;
    let mut out = outcomes(report, not_wired, needs_admin, notes, lang)?;
    let turbo = selection
        .turbo
        .zip(selection.game.as_ref())
        .map(|(t, g)| Turbo {
            appid: g.appid,
            level,
            rows: owned
                .iter()
                .filter(|i| i.action == Action::Suspend)
                .map(|i| i.rule_id.clone())
                .collect(),
            keep_alive,
            every: Duration::from_secs(t.rescan_secs.max(1)),
            lang,
        });
    // Solo hay algo que vigilar si el juego está en marcha y quedó una sesión abierta. Turbo
    // vigila siempre: sus congelados se reanudan al salir (P5).
    if (selection.auto_revert || turbo.is_some()) && out.session_open && !game_targets.is_empty() {
        out.watch = Some(WatchPlan {
            game: game_targets,
            revert_session: selection.auto_revert,
            turbo,
            lang,
        });
    }
    Ok(out)
}

/// `defender-exclusions` (It5.9): la carpeta del juego de Steam y los exes en marcha que hay
/// dentro. Pide admin (sin helper va a `needs_admin`) y Defender como antivirus activo.
fn defender_exclusions(
    appid: Option<u32>,
    game_targets: &[Target],
    device: &framerush_device::DeviceProfile,
    elevated: bool,
    needs_admin: &mut Vec<String>,
    notes: &mut Vec<String>,
    lang: Lang,
) -> Result<Vec<DefenderExclusion>> {
    let mut note =
        |es: &str, en: &str| notes.push(format!("{DEFENDER_EXCLUSIONS}: {}", lang.pick(es, en)));
    if device.defender_active != Some(true) {
        note(
            "Microsoft Defender no es el antivirus activo",
            "Microsoft Defender is not the active antivirus",
        );
        return Ok(vec![]);
    }
    let Some((_, app)) = appid.map(|a| steam_install(a, lang)).transpose()?.flatten() else {
        note(
            "elige un juego de Steam instalado",
            "choose an installed Steam game",
        );
        return Ok(vec![]);
    };
    if !elevated {
        needs_admin.push(DEFENDER_EXCLUSIONS.to_owned());
        return Ok(vec![]);
    }
    // Windows no distingue mayúsculas en las rutas; Steam y el SO pueden escribirlas distinto.
    let dir = format!("{}\\", app.dir.to_string_lossy().to_lowercase());
    let mut exes: Vec<&Path> = game_targets
        .iter()
        .map(|t| t.exe_path.as_path())
        .filter(|exe| exe.to_string_lossy().to_lowercase().starts_with(&dir))
        .collect();
    exes.sort();
    exes.dedup();
    if exes.is_empty() {
        note(
            "el juego no está en marcha; solo se excluye su carpeta",
            "the game is not running; only its folder is excluded",
        );
    }
    Ok(std::iter::once(DefenderExclusion::Path(app.dir))
        .chain(
            exes.into_iter()
                .map(|e| DefenderExclusion::Process(e.to_path_buf())),
        )
        .collect())
}

/// En Turbo, cerrar pasa a congelar (P6): se reanuda al salir y cerrar no se deshace.
fn freeze_instead_of_kill(mut item: PlanItem) -> PlanItem {
    if item.action == Action::Kill {
        item.action = Action::Suspend;
    }
    item
}

/// `turbo-rescan`: congela las instancias nuevas de las filas de Turbo. Lo ya congelado se
/// salta (el journal lo tiene).
pub fn turbo_rescan(turbo: &Turbo, helper: Option<Elevated>) -> Result<Outcomes> {
    let lang = turbo.lang;
    let Inputs {
        device,
        rules,
        processes,
        mut snapshot,
        ..
    } = inputs(lang)?;
    let game = game_targets(turbo.appid, &processes, lang)?;
    if !game.is_empty() {
        snapshot.game = game;
    }
    let options = PlanOptions {
        elevated: helper.is_some(),
        keep_alive: turbo.keep_alive.clone(),
        lang: turbo.lang,
    };
    let owned: Vec<PlanItem> = plan(turbo.level, &snapshot, &rules, &device, &options)
        .items
        .into_iter()
        .filter(|i| !i.locked && turbo.rows.contains(&i.rule_id))
        .map(freeze_instead_of_kill)
        .filter(|i| i.action == Action::Suspend)
        .collect();
    if owned.is_empty() {
        return outcomes(Report::default(), vec![], vec![], vec![], lang);
    }
    let request = ApplyRequest {
        items: owned.iter().collect(),
        ..ApplyRequest::default()
    };
    let report = run(helper, Op::Apply(Box::new(request)), None, turbo.lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

/// Turbo sin `auto-revert-on-exit`: al cerrar el juego solo se reanudan los congelados (P5).
pub fn resume_frozen(helper: Option<Elevated>, lang: Lang) -> Result<Outcomes> {
    let report = run(helper, Op::ResumeFrozen, None, lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

/// «Jugar ahora»: si el juego ya está en marcha devuelve `true` y no lo lanza (Turbo se aplica
/// ya); si no, pide a Steam que lo lance y devuelve `false` (Turbo se aplica cuando arranca: la
/// UI espera el evento `game-launched`). Se mira ahora, no con el dato del snapshot, que puede
/// haberse quedado viejo.
pub fn launch_game(appid: u32, lang: Lang) -> Result<bool> {
    let processes = framerush_platform::scan_processes().context(lang.pick(
        "no se pudo listar los procesos",
        "could not list the processes",
    ))?;
    if !game_targets(appid, &processes, lang)?.is_empty() {
        return Ok(true);
    }
    steam_launch(appid, lang)?;
    Ok(false)
}

#[cfg(any(windows, target_os = "linux"))]
fn steam_launch(appid: u32, lang: Lang) -> Result<()> {
    framerush_platform::steam_launch(appid).context(lang.pick(
        "no se pudo lanzar el juego desde Steam",
        "could not launch the game from Steam",
    ))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn steam_launch(_appid: u32, lang: Lang) -> Result<()> {
    anyhow::bail!(lang.pick(
        "lanzar juegos de Steam solo está implementado en Windows y Linux por ahora",
        "launching Steam games is only implemented on Windows and Linux for now",
    ))
}

/// Lo que el adaptador del juego quiere escribir. Sin adaptador o sin Steam, nada.
fn adapter_files(
    appid: u32,
    device: &framerush_device::DeviceProfile,
    options: framerush_games::GameOptions,
    running: bool,
    notes: &mut Vec<String>,
    lang: Lang,
) -> Result<Vec<framerush_core::GameFileWrite>> {
    let Some(adapter) = framerush_games::adapter(appid) else {
        return Ok(vec![]);
    };
    let Some((root, app)) = steam_install(appid, lang)? else {
        let name = adapter.name();
        notes.push(lang.pick(
            format!("{name}: no está instalado en Steam"),
            format!("{name}: not installed in Steam"),
        ));
        return Ok(vec![]);
    };
    let install = framerush_games::Install {
        dir: &app.dir,
        steam_root: &root,
    };
    let plan = adapter.plan(install, device, options).with_context(|| {
        let name = adapter.name();
        lang.pick(
            format!("no se pudo leer la config de {name}"),
            format!("could not read the config of {name}"),
        )
    })?;
    notes.extend(plan.notes);
    // El juego reescribe su config al salir (referencia CS2-FPS-Boost): sin bloqueo se pierde.
    if running && options.tune && !options.lock {
        let name = adapter.name();
        notes.push(lang.pick(
            format!(
                "{name} está abierto: al cerrarse puede reescribir su config de vídeo (ciérralo antes o marca «Bloquear config»)"
            ),
            format!(
                "{name} is open: when it closes it may rewrite its video config (close it first or tick “Lock config”)"
            ),
        ));
    }
    Ok(plan.writes)
}

/// Resultado de una captura de «Medir» (`perf-measure`, It3.1).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Measurement {
    /// Incluye el 0,1 % low, los tirones, la CPU y GPU ocupadas y qué limita (`bound`).
    stats: framerush_core::FrameStats,
    /// Múltiplo de la mediana del frametime a partir del que un fotograma es un tirón.
    stutter_factor: f64,
    /// Un tramo por segundo, para el gráfico.
    series: Vec<framerush_core::FrameStats>,
    /// `false` si el juego no estuvo en primer plano en alguna comprobación de la captura (o
    /// no se pudo leer): como en `framerush bench`, esa captura se descarta. `None` si en este
    /// SO no se comprueba (Linux): la captura cuenta y la UI lo avisa.
    focused: Option<bool>,
    /// Tope de `fps-cap` que sugiere esta captura (hipótesis sin medir: hay que probarla, nunca
    /// se aplica sola); `None` si no hay sugerencia.
    fps_cap: Option<framerush_core::FpsCapSuggestion>,
}

/// Cada cuánto se mira, durante una captura, si el juego sigue en primer plano y si se canceló.
#[cfg(any(windows, target_os = "linux"))]
const FOCUS_EVERY: Duration = Duration::from_millis(500);

/// Con qué se miden los FPS en este SO, para los mensajes.
#[cfg(windows)]
const FPS_SOURCE: &str = "PresentMon";
#[cfg(target_os = "linux")]
const FPS_SOURCE: &str = "MangoHud";

/// Plataforma que captura los fotogramas: PresentMon pasa por el helper si la sesión ETW pide
/// admin.
#[cfg(windows)]
fn frame_platform(helper: Option<Elevated>) -> framerush_platform::WindowsPlatform {
    match helper {
        Some(h) => framerush_platform::WindowsPlatform::with_helper(h),
        None => framerush_platform::WindowsPlatform::new(),
    }
}

/// Plataforma que captura los fotogramas: el log de MangoHud lo escribe el juego del usuario,
/// así que se lee sin el helper.
#[cfg(target_os = "linux")]
fn frame_platform(_helper: Option<Elevated>) -> framerush_platform::LinuxPlatform {
    framerush_platform::LinuxPlatform::new()
}

/// Si el proceso `pid` tiene la ventana en primer plano. Una lectura fallida cuenta como fuera
/// de primer plano (como en `framerush bench`).
#[cfg(windows)]
fn in_front(watch: &framerush_platform::WindowsPlatform, pid: u32) -> Option<bool> {
    use framerush_platform::ProcessControl;
    Some(matches!(watch.foreground(), Ok(Some(t)) if t.pid == pid))
}

/// En Linux no se comprueba (`None`): no hay una forma general documentada de saber la ventana
/// en primer plano. EWMH define `_NET_ACTIVE_WINDOW` solo para X11
/// (https://specifications.freedesktop.org/wm/latest/ar01s03.html); en Wayland el protocolo
/// base no deja a un cliente normal saber el foco de otro (https://wayland.app/protocols/wayland)
/// y `ext-foreign-toplevel-list-v1` no da ni el foco ni el PID
/// (https://wayland.app/protocols/ext-foreign-toplevel-list-v1).
#[cfg(target_os = "linux")]
fn in_front(_watch: &framerush_platform::LinuxPlatform, _pid: u32) -> Option<bool> {
    None
}

/// El error de la captura, con qué hacer si es un permiso que da el helper.
#[cfg(windows)]
fn capture_error(e: PlatformError, elevated: bool, lang: Lang) -> anyhow::Error {
    match e {
        PlatformError::AccessDenied(_) if !elevated => anyhow::anyhow!(lang.pick(
            "medir los FPS pide admin: pulsa el botón de administrador y vuelve a medir",
            "measuring FPS needs admin: press the administrator button and measure again",
        )),
        e => anyhow::anyhow!(e.message(lang)),
    }
}

/// El error de la captura; si MangoHud no registra, el de la plataforma ya dice cómo activarlo.
#[cfg(target_os = "linux")]
fn capture_error(e: PlatformError, _elevated: bool, lang: Lang) -> anyhow::Error {
    anyhow::anyhow!(e.message(lang))
}

/// Mide el juego `appid` durante `seconds` con PresentMon (Windows) o con el log que MangoHud
/// ya está escribiendo (Linux). El proceso medido es, de los que están bajo la carpeta del
/// juego, el que más memoria usa (PLAN.md, `perf-measure`). En Windows, sin privilegios para la
/// sesión ETW pasa por el helper si está abierto. Mientras dura la captura mira si `cancel` se
/// marcó y, donde se puede (Windows), si el juego sigue en primer plano; al cancelar da `None`
/// sin esperar a la captura (termina sola al acabar su tiempo) y se tira.
/// `refresh_hz` son los Hz del monitor del juego para la sugerencia de `fps-cap`.
#[cfg(any(windows, target_os = "linux"))]
pub fn measure_fps(
    appid: u32,
    seconds: u32,
    refresh_hz: Option<u32>,
    cancel: &std::sync::atomic::AtomicBool,
    helper: Option<Elevated>,
    lang: Lang,
) -> Result<Option<Measurement>> {
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;

    let processes = framerush_platform::scan_processes().context(lang.pick(
        "no se pudo listar los procesos",
        "could not list the processes",
    ))?;
    let targets = game_targets(appid, &processes, lang)?;
    let game = processes
        .iter()
        .filter(|p| targets.contains(&p.target))
        .max_by_key(|p| p.memory_bytes)
        .context(lang.pick("el juego no está abierto", "the game is not running"))?;
    let elevated = helper.is_some();
    let platform = frame_platform(helper);
    tracing::info!(game = %game.name, pid = game.target.pid, seconds, source = FPS_SOURCE, "medición de FPS");
    let target = game.target.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(platform.capture_frames(&target, seconds));
    });
    let watch = frame_platform(None);
    let pid = game.target.pid;
    let mut focused = in_front(&watch, pid);
    let captured = loop {
        match rx.recv_timeout(FOCUS_EVERY) {
            Ok(frames) => break frames,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::SeqCst) {
                    tracing::info!(game = %game.name, "medición de FPS cancelada");
                    return Ok(None);
                }
                focused = focused.zip(in_front(&watch, pid)).map(|(a, b)| a && b);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!(lang.pick(
                "la medición se cortó sin resultado",
                "the measurement stopped without a result",
            )),
        }
    };
    let frames = captured.map_err(|e| capture_error(e, elevated, lang))?;
    let stats = framerush_core::sample_stats(&frames).with_context(|| {
        lang.pick(
            format!(
                "{FPS_SOURCE} no registró ningún fotograma de {} en {seconds} s",
                game.name
            ),
            format!(
                "{FPS_SOURCE} recorded no frames of {} in {seconds} s",
                game.name
            ),
        )
    })?;
    let series = framerush_core::sample_windows(&frames, 1000.0);
    // FPS de cada segundo, para ver en el log si una caída es al principio o dura toda la captura.
    let per_second: Vec<u32> = series.iter().map(|s| s.avg_fps.round() as u32).collect();
    let fps_cap = framerush_core::suggest_fps_cap(Some(&stats), refresh_hz).ok();
    tracing::info!(
        ?stats,
        ?per_second,
        ?focused,
        ?fps_cap,
        "medición de FPS hecha"
    );
    Ok(Some(Measurement {
        stats,
        stutter_factor: framerush_core::STUTTER_FACTOR,
        series,
        focused,
        fps_cap,
    }))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn measure_fps(
    _appid: u32,
    _seconds: u32,
    _refresh_hz: Option<u32>,
    _cancel: &std::sync::atomic::AtomicBool,
    _helper: Option<Elevated>,
    lang: Lang,
) -> Result<Option<Measurement>> {
    anyhow::bail!(lang.pick(
        "medir los FPS solo está implementado en Windows y Linux por ahora",
        "measuring FPS is only implemented on Windows and Linux for now",
    ))
}

/// Watchdog: el juego se cerró y se deshace lo de sesión (lo persistente queda hasta
/// Restaurar, P5).
pub fn revert_session(helper: Option<Elevated>, lang: Lang) -> Result<Outcomes> {
    let report = run(helper, Op::RevertSession, None, lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

/// Deshace el último `apply`.
pub fn undo(helper: Option<Elevated>, progress: OnProgress<'_>, lang: Lang) -> Result<Outcomes> {
    let report = run(helper, Op::Undo, Some(progress), lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

/// Plan de la fila `id` con el equipo de ahora (el juego queda fuera, como en `apply`).
fn row_item(
    id: &str,
    level: Level,
    elevated: bool,
    keep_alive_list: Option<&[String]>,
    lang: Lang,
) -> Result<PlanItem> {
    let Inputs {
        device,
        rules,
        snapshot,
        ..
    } = inputs(lang)?;
    let options = PlanOptions {
        elevated,
        keep_alive: keep_alive(keep_alive_list, &device),
        ..PlanOptions::default()
    };
    plan(level, &snapshot, &rules, &device, &options)
        .items
        .into_iter()
        .find(|i| i.rule_id == id)
        .with_context(|| {
            lang.pick(
                format!("{id}: no hay procesos de esta fila en marcha"),
                format!("{id}: no processes of this row are running"),
            )
        })
}

/// Ids de las filas con algún proceso limitado por la sesión (la UI lo pide tras cada acción,
/// porque el snapshot solo se carga al abrir).
pub fn limited_rows(lang: Lang) -> Result<Vec<String>> {
    let limited = session_targets();
    if limited.is_empty() {
        return Ok(vec![]);
    }
    let Inputs {
        device,
        rules,
        snapshot,
        ..
    } = inputs(lang)?;
    let options = PlanOptions {
        elevated: true,
        keep_alive: defaults::keep_alive(&device).value,
        ..PlanOptions::default()
    };
    Ok(plan(Level::Extremo, &snapshot, &rules, &device, &options)
        .items
        .into_iter()
        .filter(|i| match &i.subject {
            Subject::Processes(ps) => ps.iter().any(|p| limited.contains(&p.target)),
            Subject::Services(_) => false,
        })
        .map(|i| i.rule_id)
        .collect())
}

/// Reanuda los procesos de una fila y deja el resto de la sesión como está.
pub fn release_row(id: &str, helper: Option<Elevated>, lang: Lang) -> Result<Outcomes> {
    let item = row_item(id, Level::Extremo, helper.is_some(), None, lang)?;
    let targets: Vec<Target> = match &item.subject {
        Subject::Processes(ps) => ps.iter().map(|p| p.target.clone()).collect(),
        Subject::Services(_) => vec![],
    };
    let report = run(helper, Op::RevertProcesses(targets), None, lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

/// Vuelve a limitar una fila reanudada, con la acción de `level`. Nunca cierra: un kill pasa a
/// congelar, porque «Limitar» se puede deshacer y cerrar no.
/// Con `keep-alive-list` (P7) una fila de una app de voz baja de prioridad en vez de congelarse.
pub fn limit_row(
    id: &str,
    level_n: u8,
    keep_alive_list: Option<&[String]>,
    helper: Option<Elevated>,
    lang: Lang,
) -> Result<Outcomes> {
    let mut item = row_item(
        id,
        level(level_n, lang)?,
        helper.is_some(),
        keep_alive_list,
        lang,
    )?;
    if item.locked {
        return outcomes(Report::default(), vec![], vec![id.to_owned()], vec![], lang);
    }
    item = freeze_instead_of_kill(item);
    let request = ApplyRequest {
        items: vec![&item],
        ..ApplyRequest::default()
    };
    let report = run(helper, Op::Apply(Box::new(request)), None, lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

/// Proceso congelado por otro programa (`foreign-frozen`), para el aviso de Procesos.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Frozen {
    pid: u32,
    name: String,
    memory_bytes: u64,
    /// No es propio (P12): reanudarlo pide el helper elevado.
    admin: bool,
}

/// Congelados por otro programa ahora mismo: todos sus hilos suspendidos, sin las apps de la
/// Store, los protegidos ni lo que congeló FrameRush. En Linux y macOS, los parados por una señal.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn foreign_frozen_now(lang: Lang) -> Result<Vec<framerush_platform::ProcessInfo>> {
    use framerush_core::JournalStore;
    #[cfg(target_os = "linux")]
    use framerush_platform::LinuxPlatform as Native;
    #[cfg(target_os = "macos")]
    use framerush_platform::MacosPlatform as Native;
    use framerush_platform::ProcessControl;
    #[cfg(windows)]
    use framerush_platform::WindowsPlatform as Native;

    let processes = framerush_platform::scan_processes().context(lang.pick(
        "no se pudo listar los procesos",
        "could not list the processes",
    ))?;
    let suspended = Native::new().suspended().context(lang.pick(
        "no se pudo leer qué procesos están congelados",
        "could not read which processes are frozen",
    ))?;
    let journal = store(lang)?.load()?;
    Ok(
        framerush_core::foreign_frozen(&processes, &suspended, &journal)
            .into_iter()
            .cloned()
            .collect(),
    )
}

/// En los demás SO aún no se detectan.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn foreign_frozen_now(_lang: Lang) -> Result<Vec<framerush_platform::ProcessInfo>> {
    Ok(vec![])
}

pub fn frozen(lang: Lang) -> Result<Vec<Frozen>> {
    Ok(foreign_frozen_now(lang)?
        .into_iter()
        .map(|p| Frozen {
            pid: p.target.pid,
            name: p.name,
            memory_bytes: p.memory_bytes,
            admin: p.own != Some(true),
        })
        .collect())
}

/// Reanuda los congelados por otro programa de `pids` (todos si está vacío). Se vuelven a
/// buscar ahora: un PID que ya no está congelado o es otro proceso no se toca.
pub fn resume_foreign(pids: &[u32], helper: Option<Elevated>, lang: Lang) -> Result<Outcomes> {
    let targets: Vec<Target> = foreign_frozen_now(lang)?
        .into_iter()
        .filter(|p| pids.is_empty() || pids.contains(&p.target.pid))
        .map(|p| p.target)
        .collect();
    let report = run(helper, Op::ResumeForeign(targets), None, lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

/// Deshace toda la sesión (Restaurar).
pub fn revert(helper: Option<Elevated>, progress: OnProgress<'_>, lang: Lang) -> Result<Outcomes> {
    let report = run(helper, Op::Revert, Some(progress), lang)?;
    outcomes(report, vec![], vec![], vec![], lang)
}

fn outcomes(
    report: Report,
    not_wired: Vec<String>,
    needs_admin: Vec<String>,
    notes: Vec<String>,
    lang: Lang,
) -> Result<Outcomes> {
    let session_open = framerush_core::JournalStore::load(&store(lang)?)
        .map(|j| j.is_open())
        .unwrap_or(false);
    Ok(Outcomes {
        done: report.done(),
        failed: report.failed(),
        lines: report.lines.into_iter().map(|l| line(l, lang)).collect(),
        not_wired,
        needs_admin,
        notes,
        session_open,
        watching: false,
        watch: None,
    })
}

/// Línea del informe para la UI, con el motivo en `lang`.
fn line(l: framerush_core::ReportLine, lang: Lang) -> Line {
    let (outcome, detail, access_denied) = match l.outcome {
        Outcome::Done => ("done", None, false),
        Outcome::Skipped(why) => ("skipped", Some(why), false),
        Outcome::Failed(e) => (
            "failed",
            Some(e.message(lang)),
            matches!(e, PlatformError::AccessDenied(_)),
        ),
    };
    Line {
        what: l.what,
        outcome,
        detail,
        access_denied,
    }
}

/// Lo que mantiene abierto el helper elevado (UAC en Windows, `pkexec` en Linux).
#[cfg(any(windows, target_os = "linux"))]
pub type Elevated = framerush_platform::Helper;
/// En macOS aún no hay helper: el tipo no tiene valores y `Option<Elevated>` siempre es `None`.
#[cfg(not(any(windows, target_os = "linux")))]
#[derive(Clone)]
pub enum Elevated {}

// En macOS `run` no las ejecuta, así que no se leen.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
enum Op<'a> {
    Apply(Box<ApplyRequest<'a>>),
    Undo,
    Revert,
    RevertSession,
    RevertProcesses(Vec<Target>),
    ResumeFrozen,
    ResumeForeign(Vec<Target>),
}

/// Sin helper, lo que pide privilegios falla con «acceso denegado» y el informe pide el botón de
/// administrador.
#[cfg(any(windows, target_os = "linux"))]
fn run(
    helper: Option<Elevated>,
    op: Op<'_>,
    progress: Option<OnProgress<'_>>,
    lang: Lang,
) -> Result<Report> {
    #[cfg(windows)]
    let platform = match helper {
        Some(h) => framerush_platform::WindowsPlatform::with_helper(h),
        None => framerush_platform::WindowsPlatform::new(),
    };
    #[cfg(target_os = "linux")]
    let platform = match helper {
        Some(h) => framerush_platform::LinuxPlatform::with_helper(h),
        None => framerush_platform::LinuxPlatform::new(),
    };
    let store = store(lang)?;
    let mut engine = framerush_core::Engine::new(&platform, &store).with_lang(lang);
    if let Some(on) = progress {
        engine = engine.with_progress(on);
    }
    Ok(match op {
        Op::Apply(request) => engine
            .apply(&request)
            .context(lang.pick("no se pudo aplicar", "could not apply"))?,
        Op::Undo => engine
            .undo_last()
            .context(lang.pick("no se pudo deshacer", "could not undo"))?,
        Op::Revert => engine
            .revert_all()
            .context(lang.pick("no se pudo restaurar", "could not restore"))?,
        Op::RevertSession => engine.revert_session().context(lang.pick(
            "no se pudo revertir la sesión",
            "could not revert the session",
        ))?,
        Op::RevertProcesses(targets) => engine
            .revert_processes(&targets)
            .context(lang.pick("no se pudo reanudar", "could not resume"))?,
        Op::ResumeFrozen => engine.resume_frozen().context(lang.pick(
            "no se pudo reanudar lo congelado",
            "could not resume the frozen processes",
        ))?,
        Op::ResumeForeign(targets) => engine.resume_foreign(&targets).context(lang.pick(
            "no se pudo reanudar lo congelado por otro programa",
            "could not resume what another program froze",
        ))?,
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run(
    _helper: Option<Elevated>,
    _op: Op<'_>,
    _progress: Option<OnProgress<'_>>,
    lang: Lang,
) -> Result<Report> {
    anyhow::bail!(lang.pick(
        "aplicar, deshacer y restaurar solo están implementados en Windows y Linux por ahora",
        "apply, undo and restore are only implemented on Windows and Linux for now",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sin Defender activo o sin juego de Steam no se pide nada, y se dice por qué.
    #[test]
    fn defender_exclusions_need_defender_and_a_game() {
        let mut device =
            framerush_device::DeviceProfile::undetected(framerush_platform::Os::Windows);
        let (mut admin, mut notes) = (vec![], vec![]);
        let none = defender_exclusions(
            Some(730),
            &[],
            &device,
            true,
            &mut admin,
            &mut notes,
            Lang::Es,
        );
        assert!(none.unwrap().is_empty());
        assert!(notes[0].contains("no es el antivirus activo"), "{notes:?}");

        device.defender_active = Some(true);
        notes.clear();
        let none = defender_exclusions(None, &[], &device, true, &mut admin, &mut notes, Lang::Es);
        assert!(none.unwrap().is_empty());
        assert!(notes[0].contains("juego de Steam"), "{notes:?}");
        assert!(admin.is_empty());

        notes.clear();
        let en = defender_exclusions(None, &[], &device, true, &mut admin, &mut notes, Lang::En);
        assert!(en.unwrap().is_empty());
        assert_eq!(
            notes,
            ["defender-exclusions: choose an installed Steam game"]
        );
    }

    /// El JSON que manda `api.apply` en app.js.
    #[test]
    fn reads_the_ui_selection() {
        let s: Selection = serde_json::from_str(
            r#"{"level":2,"rows":["sync-onedrive"],"settings":["game-dvr-off"],"powerPlan":null,
                "game":{"appid":70,"priority":"realtime","realtimeConfirmed":true,
                        "affinity":[2,3],"highPerformanceGpu":false},
                "autoRevert":true,"keepAlive":["discord"," teams"],"lang":"en"}"#,
        )
        .unwrap();
        assert_eq!(level(s.level, Lang::Es).unwrap(), Level::Agresivo);
        assert_eq!(s.rows, ["sync-onedrive"]);
        assert_eq!(
            s.keep_alive.as_deref(),
            Some(&["discord".to_owned(), " teams".to_owned()][..])
        );
        assert_eq!(s.settings, ["game-dvr-off"]);
        assert_eq!(s.power_plan, None);
        assert!(s.auto_revert);
        assert_eq!(s.lang, Lang::En);
        let g = s.game.unwrap();
        assert_eq!(
            (g.appid, Priority::from(g.priority)),
            (70, Priority::Realtime)
        );
        assert!(g.realtime_confirmed && !g.high_performance_gpu);
        assert_eq!(g.affinity, Some(vec![2, 3]));
    }

    #[test]
    fn a_failure_for_lack_of_permissions_is_flagged_for_the_ui() {
        let failed = |e| framerush_core::ReportLine {
            what: "ajuste".into(),
            outcome: Outcome::Failed(e),
        };
        let denied = line(failed(PlatformError::AccessDenied("HKLM".into())), Lang::En);
        assert!(denied.access_denied);
        assert_eq!(denied.detail.as_deref(), Some("access denied: HKLM"));
        assert!(!line(failed(PlatformError::Os("x".into())), Lang::Es).access_denied);
    }

    #[test]
    fn levels_are_one_based() {
        assert_eq!(level(1, Lang::Es).unwrap(), Level::Normal);
        assert_eq!(level(3, Lang::Es).unwrap(), Level::Extremo);
        assert!(level(0, Lang::Es).is_err());
        assert!(level(4, Lang::Es).is_err());
    }
}
