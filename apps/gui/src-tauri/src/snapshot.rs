//! Snapshot del equipo para la UI (comando `snapshot`, design/README.md "Shared backend
//! contract"). Todo sale de este equipo: `device`, `scan`, `plan` y el journal (R8). Lo que no
//! se puede leer va como `null` o lista vacía y la UI lo oculta o muestra "No disponible"; aquí
//! no hay ningún valor de muestra.

use anyhow::{Context, Result, bail};
use base64::prelude::{BASE64_STANDARD, Engine};
use calmrig_core::{
    Category, EntryStatus, FileStore, JournalStore, Lang, Level, MemoryOp, Plan, PlanOptions,
    ProtectedReason, Snapshot, Subject, defaults, plan, protected_reason,
};
use calmrig_device::{CoreKind, DeviceProfile, Sourced};
use calmrig_platform::{Os, ProcessInfo, Target, scan_processes};
use calmrig_sensors::{Kind, Label, Reading, Sensor};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// `win`, `lin` o `mac`: la clave que usa la UI para sus textos por SO.
    os: &'static str,
    caps: Caps,
    /// Ids de design/SETTINGS.md que este equipo y esta plataforma pueden aplicar (P15). La UI
    /// oculta los demás ajustes del sistema.
    available: Vec<&'static str>,
    device: Device,
    processes: Vec<Row>,
    /// Anticheats en ejecución (`plan.anticheats`): cuentan para cualquier juego (It1.3).
    anticheats: Vec<String>,
    /// P10: por qué `vbs-hvci-off` está bloqueado (Vanguard o FACEIT), o `null`.
    vbs_blocked: Option<String>,
    /// Procesos protegidos que están en ejecución ahora mismo.
    protected: Vec<Protected>,
    /// Fuentes de sensores consultadas, encontraran algo o no (para explicar lo que falta).
    sensor_sources: Vec<&'static str>,
    /// Fuentes del equipo que solo se leen con el helper elevado (p. ej. el EC de Acer).
    sensor_needs_admin: Vec<&'static str>,
    /// Juegos de Steam instalados, por nombre (`game-target`).
    games: Vec<GameView>,
    /// Recomendaciones manuales de este equipo que no dependen del juego (It5.8).
    recommendations: Vec<RecView>,
    /// Por qué no hay juegos (Steam no instalado o ilegible); `null` si se leyó Steam.
    games_note: Option<String>,
    /// Journal sin cerrar (restore-after-crash).
    pending_session: Option<Pending>,
    /// Hay un helper elevado abierto. La GUI sigue sin privilegios; de momento el helper solo
    /// lee sensores (aplicar aún no está conectado).
    elevated: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Caps {
    windows: bool,
    affinity: bool,
    /// `timer-resolution` todavía no está implementado.
    timer: bool,
    /// `write` si se puede fijar la GPU del exe; `null` si no hay nada que elegir.
    gpu: Option<&'static str>,
    /// Fuente de FPS: `presentmon` si está instalado junto a la app, `mangohud` en Linux;
    /// `null` sin medición (macOS).
    fps: Option<&'static str>,
}

/// Con qué se miden los FPS en este equipo (`perf-measure`). En Linux no se puede saber antes
/// de medir si MangoHud registra el juego: si no, la medición da el error con cómo activarlo.
fn fps_source() -> Option<&'static str> {
    #[cfg(windows)]
    {
        calmrig_platform::WindowsPlatform::new()
            .frame_capture_available()
            .then_some("presentmon")
    }
    #[cfg(target_os = "linux")]
    {
        Some("mangohud")
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    cpu: Option<CpuView>,
    gpus: Vec<GpuView>,
    manufacturer: Option<String>,
    /// `null` si el SO no dice si es un portátil.
    laptop: Option<bool>,
    displays: Vec<DisplayView>,
    /// Hz del monitor en el que se supone el juego (`core::game_refresh_hz`); `null` si no se
    /// sabe (la sugerencia de `fps-cap` sale entonces como estimada).
    refresh_hz: Option<u32>,
    /// `null` sin batería o si no se pudo leer.
    battery: Option<BatteryView>,
    battery_warning: bool,
    power: Option<Power>,
    vbs_active: Option<bool>,
    hags_supported: Option<bool>,
    windows11: Option<bool>,
    antivirus: Vec<String>,
    virtualization: Vec<String>,
    keep_alive: Estimate<Vec<String>>,
    thermal_alert: Estimate<f32>,
    thermal_warn: Estimate<f32>,
    affinity: Estimate<Vec<usize>>,
    affinity_warning: Option<bool>,
}

/// Valor con su origen: `estimated` = fallback porque la detección falló (R8).
#[derive(Debug, Serialize)]
struct Estimate<T> {
    value: T,
    estimated: bool,
}

impl<T> From<Sourced<T>> for Estimate<T> {
    fn from(s: Sourced<T>) -> Self {
        let estimated = s.is_estimated();
        Self {
            value: s.value,
            estimated,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CpuView {
    model: String,
    threads: usize,
    tjmax: Option<f32>,
    /// Núcleos físicos con sus CPU lógicas; vacío si no se conoce la topología.
    cores: Vec<CoreView>,
}

#[derive(Debug, Serialize)]
struct CoreView {
    efficiency: bool,
    logical: Vec<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GpuView {
    name: String,
    vram_bytes: Option<u64>,
    slowdown: Option<f32>,
    /// La que elige `gpu-preference = alto` (más VRAM dedicada, con más de una GPU).
    preferred: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DisplayView {
    id: String,
    width: u32,
    height: u32,
    hz: u32,
    /// Máximo con la resolución actual.
    max_hz: Option<u32>,
    /// Monitor principal (`resolution-override` sale de sus modos).
    primary: bool,
    /// Resoluciones que admite (ancho, alto), sin repetir, de mayor a menor.
    resolutions: Vec<(u32, u32)>,
}

/// Resoluciones distintas de los modos del monitor, de mayor a menor.
fn resolutions(d: &calmrig_platform::Display) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = d.modes.iter().map(|m| (m.width, m.height)).collect();
    out.sort_unstable_by(|a, b| b.cmp(a));
    out.dedup();
    out
}

#[derive(Debug, Serialize)]
struct BatteryView {
    discharging: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Power {
    /// Nombre de cada plan; los repetidos llevan el principio de su id ([`plan_labels`]).
    plans: Vec<String>,
    /// Índice del plan activo en `plans`.
    current: Option<usize>,
    /// Plan que deja cada nivel (Normal, Agresivo, Extremo): el del nivel o el actual.
    for_level: [Option<usize>; 3],
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: String,
    name: String,
    desc: String,
    category: &'static str,
    /// Acción en Extremo; la UI la degrada a suspender en los demás niveles (SETTINGS §4.2).
    action: calmrig_core::Action,
    risk: calmrig_core::Risk,
    min_level: Level,
    ram_bytes: u64,
    /// `null` si el SO no da el uso de CPU.
    cpu: Option<f32>,
    locked: bool,
    /// Marcada por defecto en Normal, Agresivo y Extremo.
    checked: [bool; 3],
    /// Algún proceso de la fila tiene un cambio de la sesión (congelado, prioridad): se puede
    /// reanudar sin tocar el resto.
    limited: bool,
}

#[derive(Debug, Serialize)]
struct Protected {
    name: String,
    reason: &'static str,
}

#[derive(Debug, Serialize)]
struct Pending {
    changes: usize,
}

/// Estado de las fuentes de sensores para el snapshot.
#[derive(Debug, Clone, Default)]
pub struct SensorInfo {
    pub checked: Vec<&'static str>,
    pub needs_admin: Vec<&'static str>,
    pub elevated: bool,
}

/// Lo que hace falta para planificar en este equipo, leído en el momento.
pub(crate) struct Inputs {
    pub os: Os,
    pub device: DeviceProfile,
    pub rules: Vec<calmrig_core::Rule>,
    pub processes: Vec<ProcessInfo>,
    pub snapshot: Snapshot,
    pub tweaks: Tweaks,
    pub caps: calmrig_platform::CapabilitySet,
}

/// Fases de la carga, en orden: cada una se avisa al terminar (`progress` en la GUI).
pub const LOAD_PHASES: usize = 4;

/// Equipo, reglas, procesos y ajustes de ahora mismo. Tarda: fuera del hilo de la UI.
pub(crate) fn inputs(lang: Lang) -> Result<Inputs> {
    inputs_with(&|_| {}, lang)
}

/// Como [`inputs`], avisando a `phase` al terminar `device`, `rules` y `processes`.
fn inputs_with(phase: &dyn Fn(&'static str), lang: Lang) -> Result<Inputs> {
    let Some(os) = Os::current() else {
        bail!(lang.pick(
            "sistema operativo no admitido",
            "unsupported operating system"
        ));
    };
    let device = native_device(os);
    phase("device");
    // Más el paquete firmado de la carpeta de datos (It4.2); si se ignora, queda en el log.
    let (rules, pack) =
        calmrig_rules::installed(calmrig_platform::data_dir().as_deref()).context(lang.pick(
            "las reglas embebidas no son válidas",
            "the embedded rules are not valid",
        ))?;
    match pack {
        calmrig_rules::PackStatus::Absent => {}
        calmrig_rules::PackStatus::Loaded { .. } => tracing::info!("{pack}"),
        calmrig_rules::PackStatus::Ignored(_) => tracing::warn!("{pack}"),
    }
    phase("rules");
    let processes = scan_processes().context(lang.pick(
        "no se pudo listar los procesos",
        "could not list the processes",
    ))?;
    let (tweaks, admin_tweaks, caps) = native_caps();
    let snapshot = Snapshot {
        processes: processes.clone(),
        // Un servicio que no se pudo leer no se lista (P15), como uno que no existe.
        services: native_services(&rules, os),
        game: running_game(&processes),
        tweaks: tweaks.clone(),
        admin_tweaks,
        memory: if caps.memory {
            MemoryOp::ALL.to_vec()
        } else {
            vec![]
        },
    };
    phase("processes");
    Ok(Inputs {
        os,
        device,
        rules,
        processes,
        snapshot,
        tweaks,
        caps,
    })
}

/// Lee el equipo y arma el snapshot. Tarda (WMI, NVML, escaneo de procesos): se llama fuera
/// del hilo de la UI. `phase` recibe cada una de las [`LOAD_PHASES`] fases al terminarla.
/// Los textos (descripciones, recomendaciones, motivos) salen en `lang`.
pub fn build(sensors: SensorInfo, phase: &dyn Fn(&'static str), lang: Lang) -> Result<View> {
    let Inputs {
        os,
        device,
        rules,
        processes,
        snapshot,
        tweaks,
        caps,
    } = inputs_with(phase, lang)?;
    // Con el helper abierto lo que pide admin no lleva candado y el nivel lo marca como
    // cualquier otra fila (servicios, procesos ajenos).
    let options = PlanOptions {
        elevated: sensors.elevated,
        keep_alive: defaults::keep_alive(&device).value,
        lang,
    };
    let plans: Vec<Plan> = Level::ALL
        .iter()
        .map(|l| plan(*l, &snapshot, &rules, &device, &options))
        .collect();

    let gpu_pref = defaults::gpu_preference(&device).map(|g| g.id.clone());
    let windows = os == Os::Windows;
    let mut available: Vec<&'static str> = tweaks.iter().map(|t| t.id()).collect();
    if caps.memory {
        available.extend(MemoryOp::ALL.iter().map(|m| m.id()));
    }
    if caps.power_plans && !device.power_plans.is_empty() {
        available.push("power-plan");
    }
    if caps.custom_power_plan {
        // `cstates-off` y `cpu-boost-off` van dentro del plan propio.
        available.extend(["custom-power-plan", "cstates-off", "cpu-boost-off"]);
    }
    if caps.refresh_rate && !defaults::refresh_rate_max(Level::Extremo, &device).is_empty() {
        available.push("refresh-rate-max");
    }
    if caps.affinity {
        available.push("cpu-affinity");
    }
    if windows {
        available.extend(["game-priority-persistent", "fullscreen-optimizations-off"]);
    }
    if windows && gpu_pref.is_some() {
        available.push("gpu-preference");
    }
    if native_gamemode() {
        available.push("linux-gamemode");
    }
    // Solo con Defender como antivirus activo: con otro, excluir en Defender no sirve (P15).
    if caps.defender_exclusions && device.defender_active == Some(true) {
        available.push("defender-exclusions");
    }
    let (mut games, games_note) = steam_games(&processes, lang);
    phase("steam");
    let recs = calmrig_rules::recommendations().context(lang.pick(
        "las recomendaciones embebidas no son válidas",
        "the embedded recommendations are not valid",
    ))?;
    for g in &mut games {
        g.recommendations = calmrig_core::recommendations_for(&recs, &device, Some(g.appid))
            .into_iter()
            .filter(|r| r.when.appid.is_some())
            .map(|r| RecView::new(r, lang))
            .collect();
    }
    let recommendations = calmrig_core::recommendations_for(&recs, &device, None)
        .into_iter()
        .map(|r| RecView::new(r, lang))
        .collect();

    Ok(View {
        os: match os {
            Os::Windows => "win",
            Os::Linux => "lin",
            Os::Macos => "mac",
        },
        caps: Caps {
            windows,
            affinity: caps.affinity,
            timer: false,
            gpu: (windows && gpu_pref.is_some()).then_some("write"),
            fps: fps_source(),
        },
        available,
        processes: rows(&plans, &session_targets()),
        anticheats: plans[0].anticheats.clone(),
        vbs_blocked: plans.iter().find_map(|p| {
            p.blocked_tweaks
                .iter()
                .find(|(t, _)| *t == calmrig_platform::Tweak::VbsHvciOff)
                .map(|(_, why)| why.clone())
        }),
        protected: protected(&processes),
        sensor_sources: sensors.checked,
        sensor_needs_admin: sensors.needs_admin,
        pending_session: pending_session(),
        elevated: sensors.elevated,
        games,
        recommendations,
        games_note,
        device: device_view(&device, gpu_pref.as_deref()),
    })
}

/// Nombres para el selector. Si varios planes se llaman igual (copias de «Alto rendimiento»,
/// por ejemplo), cada uno lleva los 8 primeros caracteres de su id (el GUID en Windows) o,
/// si también coinciden, el id entero.
fn plan_labels(plans: &[calmrig_platform::PowerPlan]) -> Vec<String> {
    const SHORT: usize = 8;
    let short = |p: &calmrig_platform::PowerPlan| p.id.chars().take(SHORT).collect::<String>();
    plans
        .iter()
        .map(|p| {
            let same_name: Vec<_> = plans.iter().filter(|q| q.name == p.name).collect();
            if same_name.len() < 2 {
                return p.name.clone();
            }
            let suffix = if same_name.iter().filter(|q| short(q) == short(p)).count() > 1 {
                p.id.clone()
            } else {
                short(p)
            };
            format!("{} · {suffix}", p.name)
        })
        .collect()
}

/// Planes de energía del equipo; `None` si no se pudieron leer.
fn power_view(d: &DeviceProfile) -> Option<Power> {
    (!d.power_plans.is_empty()).then(|| {
        let index = |id: &str| d.power_plans.iter().position(|p| p.id == id);
        let current = d.active_power_plan.as_deref().and_then(index);
        let for_level = Level::ALL.map(|l| {
            defaults::power_plan_for(l, d)
                .and_then(|p| index(&p.id))
                .or(current)
        });
        Power {
            plans: plan_labels(&d.power_plans),
            current,
            for_level,
        }
    })
}

/// Planes de energía leídos ahora: tras aplicar o deshacer, el plan activo cambia.
pub fn power(lang: Lang) -> Result<Option<Power>> {
    let os = Os::current().context(lang.pick(
        "sistema operativo no admitido",
        "unsupported operating system",
    ))?;
    Ok(power_view(&native_device(os)))
}

fn device_view(d: &DeviceProfile, gpu_pref: Option<&str>) -> Device {
    let power = power_view(d);
    Device {
        cpu: d.cpu.as_ref().map(|c| CpuView {
            model: c.model.clone(),
            threads: c.logical_cpus,
            tjmax: c.tjmax_c,
            cores: c
                .cores
                .iter()
                .map(|k| CoreView {
                    efficiency: k.kind == CoreKind::Efficiency,
                    logical: k.logical.clone(),
                })
                .collect(),
        }),
        gpus: d
            .gpus
            .iter()
            .map(|g| GpuView {
                name: g.name.clone(),
                vram_bytes: g.dedicated_vram_bytes,
                slowdown: g.slowdown_c,
                preferred: gpu_pref == Some(g.id.as_str()),
            })
            .collect(),
        manufacturer: d.manufacturer.clone(),
        laptop: d.laptop,
        displays: d
            .displays
            .iter()
            .map(|x| DisplayView {
                id: x.id.clone(),
                width: x.current.width,
                height: x.current.height,
                hz: x.current.hz,
                max_hz: x.max_hz_at_current_resolution(),
                primary: x.primary,
                resolutions: resolutions(x),
            })
            .collect(),
        refresh_hz: calmrig_core::game_refresh_hz(d),
        battery: d.battery.map(|b| BatteryView {
            discharging: b.discharging,
        }),
        battery_warning: defaults::battery_warning(d),
        power,
        vbs_active: d.vbs_running,
        hags_supported: d.hags_supported,
        windows11: d.windows_11,
        antivirus: d.antivirus.clone(),
        virtualization: d.virtualization.clone(),
        keep_alive: defaults::keep_alive(d).into(),
        thermal_alert: defaults::thermal_alert_c(d).into(),
        thermal_warn: defaults::thermal_warn_c(d).into(),
        affinity: defaults::affinity_cpus(d).into(),
        affinity_warning: defaults::affinity_warning(d),
    }
}

/// Filas del checklist: las de Extremo (el plan solo decide qué viene marcado en cada nivel).
fn rows(plans: &[Plan], limited: &[Target]) -> Vec<Row> {
    let Some(extremo) = plans.last() else {
        return vec![];
    };
    extremo
        .items
        .iter()
        .map(|item| {
            let names: Vec<String> = match &item.subject {
                Subject::Processes(ps) => ps.iter().map(|p| p.name.clone()).collect(),
                Subject::Services(s) => s.clone(),
            };
            let mut unique = names.clone();
            unique.sort_unstable();
            unique.dedup();
            let name = match (unique.as_slice(), names.len()) {
                ([one], n) if n > 1 => format!("{one} ×{n}"),
                _ => unique.join(" · "),
            };
            let cpu = match &item.subject {
                Subject::Processes(ps) => {
                    ps.iter().filter_map(|p| p.cpu_percent).reduce(|a, b| a + b)
                }
                Subject::Services(_) => None,
            };
            let checked = [0, 1, 2].map(|i| {
                plans[i]
                    .items
                    .iter()
                    .any(|x| x.rule_id == item.rule_id && x.default_checked)
            });
            Row {
                id: item.rule_id.clone(),
                name,
                desc: item.description.clone(),
                category: category(item.category, item.min_level),
                action: item.action,
                risk: item.risk,
                min_level: item.min_level,
                ram_bytes: item.memory_bytes(),
                cpu,
                locked: item.locked,
                checked,
                limited: match &item.subject {
                    Subject::Processes(ps) => ps.iter().any(|p| limited.contains(&p.target)),
                    Subject::Services(_) => false,
                },
            }
        })
        .collect()
}

/// Grupo del checklist. Los servicios se parten en A (Agresivo) y B (Extremo) por `min_level`.
fn category(c: Category, min_level: Level) -> &'static str {
    match c {
        Category::Telemetry => "telemetry",
        Category::Launcher => "launcher",
        Category::Updater => "updater",
        Category::Overlay => "overlay",
        Category::Sync => "sync",
        Category::Peripheral => "peripheral",
        Category::Browser => "browser",
        Category::Service if min_level == Level::Extremo => "service_b",
        Category::Service => "service_a",
    }
}

fn protected(processes: &[ProcessInfo]) -> Vec<Protected> {
    let mut out: Vec<Protected> = processes
        .iter()
        .filter_map(|p| {
            let reason = match protected_reason(&p.name)? {
                ProtectedReason::OsCritical => "os_critical",
                ProtectedReason::Compositor => "compositor",
                ProtectedReason::Audio => "audio",
                ProtectedReason::GpuDriver => "gpu_driver",
                ProtectedReason::AntiCheat => "anti_cheat",
                ProtectedReason::SelfApp => "self_app",
            };
            Some(Protected {
                name: p.name.clone(),
                reason,
            })
        })
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    out
}

/// Carpeta de datos, la misma que la CLI: `CALMRIG_DATA_DIR` o la del SO
/// ([`calmrig_platform::data_dir`]).
pub(crate) fn data_dir() -> Option<PathBuf> {
    calmrig_platform::data_dir()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GameView {
    appid: u32,
    name: String,
    /// Icono como `data:image/jpeg`; sin él, la UI pinta la inicial del juego.
    icon: Option<String>,
    /// Exe en ejecución o, si no lo está, la carpeta del juego.
    exe: String,
    /// Steam lo da como juego en marcha (`RunningAppID`) o tiene procesos bajo su carpeta.
    running: bool,
    /// Procesos bajo la carpeta del juego.
    pids: Vec<u32>,
    /// Adaptador del juego (It5.1); sin él, sus ajustes se ocultan (SETTINGS.md §4.11).
    adapter: Option<AdapterView>,
    /// Recomendaciones manuales solo para este juego (las generales van en `View`).
    recommendations: Vec<RecView>,
}

/// Recomendación manual para la UI (`manual-recommendations`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecView {
    title: String,
    steps: Vec<String>,
    source: String,
}

impl RecView {
    fn new(r: &calmrig_core::Recommendation, lang: Lang) -> Self {
        Self {
            title: r.title_in(lang).to_owned(),
            steps: r.steps_in(lang).to_vec(),
            source: r.source.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdapterView {
    name: &'static str,
    /// Archivos de config que toca, de este equipo.
    cfg: String,
    bench: String,
    launch_options: &'static str,
    /// Anticheat sin proceso propio (p. ej. VAC): solo se muestra, no activa P2 ni P10.
    anticheat: Option<&'static str>,
}

fn adapter_view(
    root: &std::path::Path,
    app: &calmrig_steam::App,
    lang: Lang,
) -> Option<AdapterView> {
    let adapter = calmrig_games::adapter(app.appid)?;
    let files = adapter.config_files(calmrig_games::Install {
        dir: &app.dir,
        steam_root: root,
    });
    // Un nombre por archivo; los que se repiten (uno por cuenta de Steam) con cuántos hay.
    let mut names: Vec<(String, usize)> = vec![];
    for f in &files {
        let name = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        match names.iter_mut().find(|(n, _)| *n == name) {
            Some((_, count)) => *count += 1,
            None => names.push((name, 1)),
        }
    }
    let cfg = names
        .iter()
        .map(|(n, c)| {
            if *c > 1 {
                format!("{n} ×{c}")
            } else {
                n.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    Some(AdapterView {
        name: adapter.name(),
        cfg,
        bench: lang.pick(
            format!("{} en la consola", adapter.bench_command()),
            format!("{} in the console", adapter.bench_command()),
        ),
        launch_options: adapter.launch_options(),
        anticheat: adapter.anticheat(),
    })
}

/// Dónde publica Steam el `appid` del juego en marcha: `RunningAppID` en el registro de Windows
/// y `SteamAppId` en el entorno del juego en Linux (PLAN.md §6, V12).
#[cfg(windows)]
const APPID_SOURCE: &str = "RunningAppID";
#[cfg(target_os = "linux")]
const APPID_SOURCE: &str = "SteamAppId";
#[cfg(not(any(windows, target_os = "linux")))]
const APPID_SOURCE: &str = "Steam";

/// Juegos instalados en Steam, o `None` si Steam no está instalado.
fn steam_apps() -> calmrig_steam::Result<Option<Vec<calmrig_steam::App>>> {
    Ok(steam_library()?.map(|(_, apps)| apps))
}

/// Carpeta de Steam y sus juegos.
fn steam_library() -> calmrig_steam::Result<Option<(PathBuf, Vec<calmrig_steam::App>)>> {
    let Some(root) = calmrig_steam::locate()? else {
        return Ok(None);
    };
    let apps = calmrig_steam::installed_apps(&root)?.apps;
    Ok(Some((root, apps)))
}

/// Carpeta de Steam y el juego `appid`, para su adaptador.
pub(crate) fn steam_install(
    appid: u32,
    lang: Lang,
) -> Result<Option<(PathBuf, calmrig_steam::App)>> {
    let Some((root, apps)) =
        steam_library().context(lang.pick("no se pudo leer Steam", "could not read Steam"))?
    else {
        return Ok(None);
    };
    Ok(apps
        .into_iter()
        .find(|a| a.appid == appid)
        .map(|app| (root, app)))
}

/// Procesos de la carpeta del juego, salvo los protegidos (su anticheat puede vivir ahí).
fn targets(app: &calmrig_steam::App, processes: &[ProcessInfo]) -> Vec<Target> {
    calmrig_steam::game_processes(app, processes)
        .into_iter()
        .filter(|p| protected_reason(&p.name).is_none())
        .map(|p| p.target.clone())
        .collect()
}

/// Procesos del juego de Steam en marcha (`RunningAppID`, todos los de su carpeta): quedan
/// fuera del plan. Si Steam no se puede leer no hay juego; el motivo ya va en `gamesNote`.
fn running_game(processes: &[ProcessInfo]) -> Vec<Target> {
    let read = || -> calmrig_steam::Result<Vec<Target>> {
        let apps = steam_apps()?.unwrap_or_default();
        let running = calmrig_steam::running_app_id()?;
        Ok(calmrig_steam::detect(&apps, running, None)
            .map(|(app, _)| targets(app, processes))
            .unwrap_or_default())
    };
    read().unwrap_or_default()
}

/// Juego de Steam en marcha y sus procesos, para detectar el lanzamiento (It3.2): por
/// `RunningAppID` o, si Steam no lo da, por el exe en primer plano bajo su carpeta (V12). Sin
/// procesos todavía (Steam ya lo marca pero aún no arrancó), no hay juego.
pub(crate) fn detected_game(
    processes: &[ProcessInfo],
    lang: Lang,
) -> Result<Option<(u32, Vec<Target>)>> {
    let apps = steam_apps()
        .context(lang.pick("no se pudo leer Steam", "could not read Steam"))?
        .unwrap_or_default();
    let running = calmrig_steam::running_app_id().with_context(|| {
        lang.pick(
            format!("no se pudo leer {APPID_SOURCE}"),
            format!("could not read {APPID_SOURCE}"),
        )
    })?;
    let foreground = foreground_exe();
    Ok(
        calmrig_steam::detect(&apps, running, foreground.as_deref()).and_then(|(app, _)| {
            let t = targets(app, processes);
            (!t.is_empty()).then_some((app.appid, t))
        }),
    )
}

#[cfg(windows)]
fn foreground_exe() -> Option<PathBuf> {
    use calmrig_platform::ProcessControl;
    // Sin ventana en primer plano (o sin permiso para leerla) solo queda `RunningAppID`.
    calmrig_platform::WindowsPlatform::new()
        .foreground()
        .ok()
        .flatten()
        .map(|t| t.exe_path)
}

/// macOS: la ventana delantera de la capa normal de CoreGraphics (`macos/foreground.rs`).
#[cfg(target_os = "macos")]
fn foreground_exe() -> Option<PathBuf> {
    use calmrig_platform::ProcessControl;
    calmrig_platform::MacosPlatform::new()
        .foreground()
        .ok()
        .flatten()
        .map(|t| t.exe_path)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn foreground_exe() -> Option<PathBuf> {
    None
}

/// Procesos del juego `appid` (el que eligió el usuario), vacío si no está en marcha.
pub(crate) fn game_targets(
    appid: u32,
    processes: &[ProcessInfo],
    lang: Lang,
) -> Result<Vec<Target>> {
    let apps = steam_apps()
        .context(lang.pick("no se pudo leer Steam", "could not read Steam"))?
        .unwrap_or_default();
    Ok(apps
        .iter()
        .find(|a| a.appid == appid)
        .map(|app| targets(app, processes))
        .unwrap_or_default())
}

fn icon_url(root: &Path, appid: u32) -> Option<String> {
    let jpeg = std::fs::read(calmrig_steam::icon(root, appid)?).ok()?;
    let data = BASE64_STANDARD.encode(jpeg);
    Some(format!("data:image/jpeg;base64,{data}"))
}

/// Juegos de Steam y, si no hay, el motivo. La GUI está en primer plano cuando se pide el
/// snapshot, así que aquí solo cuenta `RunningAppID`.
fn steam_games(processes: &[ProcessInfo], lang: Lang) -> (Vec<GameView>, Option<String>) {
    let read = || -> calmrig_steam::Result<Option<Vec<GameView>>> {
        let Some((root, apps)) = steam_library()? else {
            return Ok(None);
        };
        let running = calmrig_steam::running_app_id()?;
        let detected = calmrig_steam::detect(&apps, running, None).map(|(a, _)| a.appid);
        let mut games: Vec<GameView> = apps
            .iter()
            .map(|app| {
                let procs = calmrig_steam::game_processes(app, processes);
                GameView {
                    appid: app.appid,
                    name: app.name.clone(),
                    icon: icon_url(&root, app.appid),
                    exe: procs
                        .first()
                        .map_or(&app.dir, |p| &p.target.exe_path)
                        .display()
                        .to_string(),
                    running: detected == Some(app.appid) || !procs.is_empty(),
                    pids: procs.iter().map(|p| p.target.pid).collect(),
                    adapter: adapter_view(&root, app, lang),
                    recommendations: vec![],
                }
            })
            .collect();
        games.sort_by_key(|g| g.name.to_lowercase());
        Ok(Some(games))
    };
    match read() {
        Ok(Some(games)) if !games.is_empty() => (games, None),
        Ok(Some(_)) => (
            vec![],
            Some(
                lang.pick(
                    "Steam no tiene juegos instalados",
                    "Steam has no games installed",
                )
                .into(),
            ),
        ),
        Ok(None) => (
            vec![],
            Some(
                lang.pick("Steam no está instalado", "Steam is not installed")
                    .into(),
            ),
        ),
        Err(e) => (
            vec![],
            Some(lang.pick(
                format!("no se pudo leer Steam: {e}"),
                format!("could not read Steam: {e}"),
            )),
        ),
    }
}

/// Procesos con algún cambio de la sesión en el journal.
pub(crate) fn session_targets() -> Vec<Target> {
    data_dir()
        .and_then(|d| FileStore::new(d.join("session.json")).load().ok())
        .map(|j| {
            j.entries
                .iter()
                .filter(|e| e.status != EntryStatus::Failed)
                .filter_map(|e| e.change.target().cloned())
                .collect()
        })
        .unwrap_or_default()
}

fn pending_session() -> Option<Pending> {
    let journal = FileStore::new(data_dir()?.join("session.json"))
        .load()
        .ok()?;
    let changes = journal
        .entries
        .iter()
        .filter(|e| e.status != EntryStatus::Failed)
        .count();
    (changes > 0).then_some(Pending { changes })
}

/// Lectura de un sensor para el evento `sensors` (1 Hz). `value: null` = "No disponible".
/// La UI compone la etiqueta en su idioma: `label` es el nombre del hardware y, si `fan`, se
/// muestra como «{label} · ventilador {fanNumber}».
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SensorView {
    id: String,
    label: String,
    fan: bool,
    fan_number: Option<u32>,
    /// `NVML`, `hwmon`…: de dónde sale la lectura; `null` si no se sabe.
    source: Option<&'static str>,
    kind: &'static str,
    value: Option<f32>,
    /// `c`, `rpm`, `pct` o `mhz`.
    unit: Option<&'static str>,
    /// RPM objetivo del driver, no medidas (V13).
    target: bool,
    /// Con `mhz`: rendimiento en % del nominal, si la fuente lo da.
    percent_of_nominal: Option<u32>,
}

pub fn sensor_views(sensors: &[Sensor]) -> Vec<SensorView> {
    sensors
        .iter()
        .map(|s| {
            let (value, unit, target) = match s.reading {
                Some(Reading::Celsius(c)) => (Some(c), Some("c"), false),
                Some(Reading::Rpm { value, target }) => (Some(value as f32), Some("rpm"), target),
                Some(Reading::Percent(p)) => (Some(p as f32), Some("pct"), false),
                Some(Reading::Mhz { value, .. }) => (Some(value as f32), Some("mhz"), false),
                None => (None, None, false),
            };
            let percent_of_nominal = match s.reading {
                Some(Reading::Mhz {
                    percent_of_nominal, ..
                }) => percent_of_nominal,
                _ => None,
            };
            let (label, fan, fan_number) = match &s.label {
                Label::Named(name) => (name.clone(), false, None),
                Label::Fan { device, number } => (device.clone(), true, *number),
                Label::Frequency { device } => (device.clone(), false, None),
            };
            SensorView {
                id: s.id.clone(),
                label,
                fan,
                fan_number,
                source: match s.id.split(':').next() {
                    Some("nvml") => Some("NVML"),
                    Some("hwmon") => Some("hwmon"),
                    Some("nvapi") => Some("NVAPI"),
                    Some("acer") => Some("Acer EC"),
                    Some("pdh") => Some("PDH"),
                    _ => None,
                },
                kind: match s.kind {
                    Kind::CpuTemperature => "cpu",
                    Kind::GpuTemperature => "gpu",
                    Kind::Fan => "fan",
                    Kind::CpuFrequency => "cpu-freq",
                },
                value,
                unit,
                target,
                percent_of_nominal,
            }
        })
        .collect()
}

/// Vista Estado (It5.6): lo aplicado en la sesión y cómo está el equipo ahora.
#[derive(Debug, Serialize)]
pub struct StatusView {
    session: Vec<calmrig_core::StatusLine>,
    system: Vec<calmrig_core::StateLine>,
}

/// Lee el journal y vuelve a detectar el equipo (plan, Hz y VBS pueden haber cambiado).
pub fn status(lang: Lang) -> Result<StatusView> {
    let os = Os::current().context(lang.pick(
        "sistema operativo no admitido",
        "unsupported operating system",
    ))?;
    status_of(&native_device(os), lang)
}

/// Vista Estado con un `device` ya detectado (el diagnóstico no lo detecta dos veces).
pub(crate) fn status_of(device: &DeviceProfile, lang: Lang) -> Result<StatusView> {
    let session = match data_dir() {
        Some(dir) => calmrig_core::status_lines(
            &FileStore::new(dir.join("session.json"))
                .load()
                .context(lang.pick("no se pudo leer el journal", "could not read the journal"))?,
            lang,
        ),
        None => vec![],
    };
    let mut system = calmrig_core::system_state(device, lang);
    system.extend(game_configs(lang));
    Ok(StatusView { session, system })
}

/// Config de cada juego de Steam instalado con adaptador (`game-config-lock`).
#[cfg(windows)]
fn game_configs(lang: Lang) -> Vec<calmrig_core::StateLine> {
    let Ok(Some((root, apps))) = steam_library() else {
        return vec![];
    };
    let w = calmrig_platform::WindowsPlatform::new();
    apps.iter()
        .filter_map(|app| calmrig_games::adapter(app.appid).map(|a| (a, app)))
        .flat_map(|(adapter, app)| {
            let files = adapter.config_files(calmrig_games::Install {
                dir: &app.dir,
                steam_root: &root,
            });
            calmrig_core::game_config_state(&w, adapter.name(), &files, lang)
        })
        .collect()
}

#[cfg(not(windows))]
fn game_configs(_lang: Lang) -> Vec<calmrig_core::StateLine> {
    vec![]
}

/// Perfil del equipo con la plataforma nativa (R8), como en la CLI.
#[cfg(windows)]
pub(crate) fn native_device(os: Os) -> DeviceProfile {
    let mut device = calmrig_device::detect(&calmrig_platform::WindowsPlatform::new(), os);
    // El umbral de slowdown viene de NVML (sensores), no de la plataforma.
    if let Ok(nvidia) = calmrig_sensors::NvidiaGpus::open() {
        nvidia.fill_slowdown(&mut device.gpus);
    }
    device
}

/// Perfil del equipo con sysfs y procfs (R8).
#[cfg(target_os = "linux")]
pub(crate) fn native_device(_os: Os) -> DeviceProfile {
    let mut device = calmrig_device::linux::detect();
    // El umbral de slowdown viene de NVML (sensores), como en Windows.
    if let Ok(nvidia) = calmrig_sensors::NvidiaGpus::open() {
        nvidia.fill_slowdown(&mut device.gpus);
    }
    device
}

/// Perfil del equipo con sysctl, Metal e IOKit (R8).
#[cfg(target_os = "macos")]
pub(crate) fn native_device(os: Os) -> DeviceProfile {
    calmrig_device::detect(&calmrig_platform::MacosPlatform::new(), os)
}

/// En otros SO no hay plataforma nativa: solo el SO.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn native_device(os: Os) -> DeviceProfile {
    DeviceProfile::undetected(os)
}

type Tweaks = Vec<calmrig_platform::Tweak>;

/// Plataforma nativa (en macOS aún no hay motor).
#[cfg(windows)]
type Native = calmrig_platform::WindowsPlatform;
#[cfg(target_os = "linux")]
type Native = calmrig_platform::LinuxPlatform;

/// Feral GameMode está en el bus de sesión o se puede activar (`linux-gamemode`).
#[cfg(target_os = "linux")]
fn native_gamemode() -> bool {
    use calmrig_platform::GameTuning;
    Native::new().gamemode_available()
}

#[cfg(not(target_os = "linux"))]
fn native_gamemode() -> bool {
    false
}

/// Ajustes que admite la plataforma, los que piden admin y sus capacidades.
#[cfg(any(windows, target_os = "linux"))]
fn native_caps() -> (Tweaks, Tweaks, calmrig_platform::CapabilitySet) {
    use calmrig_platform::{Capabilities, SystemTweaks};
    let w = Native::new();
    let all = w.supported_tweaks();
    let admin = all
        .iter()
        .copied()
        .filter(|t| w.tweak_requires_admin(*t))
        .collect();
    (all, admin, w.capabilities())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn native_caps() -> (Tweaks, Tweaks, calmrig_platform::CapabilitySet) {
    (vec![], vec![], calmrig_platform::CapabilitySet::default())
}

/// Servicios de las reglas que existen en este equipo, con su estado (SCM en Windows, systemd
/// en Linux).
#[cfg(any(windows, target_os = "linux"))]
fn native_services(
    rules: &[calmrig_core::Rule],
    os: Os,
) -> Vec<(String, calmrig_platform::ServiceState)> {
    calmrig_core::scan_services(&Native::new(), rules, os).0
}

#[cfg(not(any(windows, target_os = "linux")))]
fn native_services(
    _rules: &[calmrig_core::Rule],
    _os: Os,
) -> Vec<(String, calmrig_platform::ServiceState)> {
    vec![]
}

/// Solo en Windows: es la única plataforma con detección nativa por ahora.
#[cfg(test)]
mod label_tests {
    use super::plan_labels;
    use calmrig_platform::PowerPlan;

    fn plan(id: &str, name: &str) -> PowerPlan {
        PowerPlan {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn repeated_names_carry_their_id() {
        let plans = [
            plan("381b4222-f694-41f0-9685-ff5bb260df2e", "Equilibrado"),
            plan("13a0df50-2343-4328-8946-57d564e2ad32", "Alto rendimiento"),
            plan("3d629b31-6d59-4f68-8990-494973f173a8", "Alto rendimiento"),
            plan("3d629b31-ffff-4f68-8990-494973f173a8", "Ahorro"),
            plan("aaaa0000-0000-0000-0000-000000000001", "Copia"),
            plan("aaaa0000-0000-0000-0000-000000000002", "Copia"),
        ];
        assert_eq!(
            plan_labels(&plans),
            [
                "Equilibrado",
                "Alto rendimiento · 13a0df50",
                "Alto rendimiento · 3d629b31",
                "Ahorro",
                "Copia · aaaa0000-0000-0000-0000-000000000001",
                "Copia · aaaa0000-0000-0000-0000-000000000002",
            ]
        );
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// El snapshot sale entero de este equipo: mismo SO, mismas GPU que la detección, los
    /// juegos de su Steam y ningún dato de muestra.
    #[test]
    fn this_machine_builds_a_snapshot() {
        let sources = calmrig_sensors::detect();
        let phases = std::cell::RefCell::new(vec![]);
        let view = build(
            SensorInfo {
                checked: sources.checked,
                needs_admin: sources.needs_admin,
                elevated: false,
            },
            &|p| phases.borrow_mut().push(p),
            Lang::En,
        )
        .unwrap();
        assert_eq!(view.os, "win");
        // Las fases que la tarjeta de espera muestra, en orden y todas.
        assert_eq!(*phases.borrow(), ["device", "rules", "processes", "steam"]);
        assert_eq!(phases.borrow().len(), LOAD_PHASES);
        let json = serde_json::to_value(&view).unwrap();
        // Los juegos salen de Steam de este equipo (o no hay ninguno, con su motivo).
        let games = json["games"].as_array().unwrap();
        assert_eq!(games.is_empty(), !json["gamesNote"].is_null());
        // En inglés, cada fila lleva la descripción en inglés de su regla.
        let rules = calmrig_rules::embedded().unwrap();
        for row in json["processes"].as_array().unwrap() {
            let rule = rules.iter().find(|r| r.id == row["id"]).unwrap();
            assert_eq!(row["desc"], rule.description_in(Lang::En), "{row}");
        }
        println!("{}", serde_json::to_string_pretty(&json).unwrap());
    }
}
