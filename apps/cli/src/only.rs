//! `bench --only`: B pasa a ser «el equipo sin cambios + solo estos ajustes». No duplica la
//! selección de `apply`: traduce la lista a un `--include`/`--exclude` equivalente (todo lo del
//! plan que no esté en la lista queda excluido) y dice si el juego recibe su prioridad.
//!
//! Dependencias: `cpu-boost-off` y `cstates-off` van dentro de `custom-power-plan`, y
//! `cpu-affinity` se aplica en el mismo paso que `game-priority`. Si falta el requisito, la
//! lista se rechaza con el arreglo exacto en vez de añadirlo en silencio: así B es siempre lo
//! que dice el encabezado.
//!
//! Lo que bench no puede medir se rechaza con el motivo: los ajustes del exe y la config del
//! juego se leen al arrancar el juego (bench nunca lo relanza) y liberar memoria no se hace con
//! el juego en marcha (P17).

use super::{
    CPU_BOOST_OFF, CSTATES_OFF, CUSTOM_POWER_PLAN, PERSISTENT_PRIORITY, POWER_PLAN,
    REFRESH_RATE_MAX, is_rule_of_this_os, marked,
};
use anyhow::{Result, bail};
use framerush_core::{Plan, Subject};

/// Id de design/SETTINGS.md de la prioridad del juego en caliente.
const GAME_PRIORITY: &str = "game-priority";
/// Id de design/SETTINGS.md de la afinidad del juego.
const CPU_AFFINITY: &str = "cpu-affinity";
/// Id de design/SETTINGS.md de las exclusiones de Defender.
const DEFENDER_EXCLUSIONS: &str = "defender-exclusions";
/// Grupo: las filas de procesos que marca el nivel (congelar, bajar prioridad o cerrar).
const PROCESSES: &str = "processes";
/// Grupo: las filas de servicios que marca el nivel (detenerlos durante la sesión).
const SERVICES: &str = "services";

/// Ids que bench no puede aislar, con el motivo.
const NOT_MEASURABLE: [(&str, &str); 11] = [
    ("memory-trim", MEMORY),
    ("standby-purge", MEMORY),
    (PERSISTENT_PRIORITY, EXE),
    ("gpu-preference", EXE),
    ("fullscreen-optimizations-off", EXE),
    ("fps-cap", GAME_CONFIG),
    ("game-config-tune", GAME_CONFIG),
    ("game-config-lock", GAME_CONFIG),
    ("bench-cfg", GAME_CONFIG),
    ("resolution-override", GAME_CONFIG),
    (
        "linux-gamemode",
        "solo existe en Linux y bench solo en Windows",
    ),
];
const MEMORY: &str = "con el juego en marcha no se libera memoria (P17) y bench mide con el \
                      juego abierto";
const EXE: &str = "es un ajuste del exe que se lee al arrancar el juego y bench no lo relanza";
const GAME_CONFIG: &str = "va a la config del juego, que el juego lee al arrancar (el tope, con \
                           `+exec framerush` en las opciones de lanzamiento); bench no relanza \
                           el juego y restaurar el archivo no cambia el juego abierto";

/// Qué ofrece este equipo en este nivel fuera de las filas del plan.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Offered {
    /// El nivel cambia el plan de energía (`power-plan`).
    pub level_plan: bool,
    /// Se ofrece «FrameRush Max» (`custom-power-plan`).
    pub custom_plan: bool,
    /// Se ofrece `cstates-off` (Extremo con el plan propio).
    pub cstates: bool,
    /// Algún monitor no está a su máxima frecuencia (`refresh-rate-max`).
    pub refresh: bool,
}

/// Opciones de la línea de órdenes que añaden algo a B.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Flags {
    /// `--affinity`.
    pub affinity: bool,
    /// `--defender-exclusions`.
    pub defender: bool,
    /// `--fso-off`.
    pub fso_off: bool,
    /// `--tune`, `--lock`, `--fps-cap`, `--bench` o `--resolution`.
    pub adapter: bool,
}

/// La selección equivalente a `--only`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Picked {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// El juego recibe `--game-priority` (y `--affinity` si se pidió).
    pub game_priority: bool,
}

/// `--only` → `--include`/`--exclude`. Falla con un mensaje claro si un id no existe, no se
/// ofrece, falta su requisito o bench no lo puede medir.
pub(super) fn pick(only: &[String], plan: &Plan, offered: Offered, flags: Flags) -> Result<Picked> {
    let mut ids: Vec<String> = vec![];
    for id in only {
        let group = match id.as_str() {
            PROCESSES => Some(true),
            SERVICES => Some(false),
            _ => None,
        };
        let Some(processes) = group else {
            ids.push(id.clone());
            continue;
        };
        let rows: Vec<String> = plan
            .items
            .iter()
            .filter(|i| marked(i, &[], &[]))
            .filter(|i| matches!(i.subject, Subject::Processes(_)) == processes)
            .map(|i| i.rule_id.clone())
            .collect();
        if rows.is_empty() {
            bail!(
                "`{id}`: el nivel {} no marca ninguna fila de {} en marcha (las que piden admin \
                 necesitan --admin)",
                plan.level,
                if processes { "procesos" } else { "servicios" }
            );
        }
        ids.extend(rows);
    }
    ids.sort();
    ids.dedup();
    let has = |id: &str| ids.iter().any(|i| i == id);

    for id in &ids {
        if let Some((_, why)) = NOT_MEASURABLE.iter().find(|(n, _)| n == id) {
            bail!("bench --only no puede medir `{id}`: {why}");
        }
    }
    if flags.fso_off {
        bail!("--fso-off no se puede medir con bench --only: {EXE}");
    }
    if flags.adapter {
        bail!(
            "--tune, --lock, --fps-cap, --bench y --resolution no se pueden medir con bench \
             --only: {GAME_CONFIG}"
        );
    }

    let item = |id: &str| plan.items.iter().any(|i| i.rule_id == id);
    let tweak = |id: &str| {
        plan.tweaks
            .iter()
            .chain(&plan.optional_tweaks)
            .chain(&plan.locked_tweaks)
            .chain(plan.blocked_tweaks.iter().map(|(t, _)| t))
            .any(|t| t.id() == id)
    };
    let special = [
        POWER_PLAN,
        CUSTOM_POWER_PLAN,
        CSTATES_OFF,
        CPU_BOOST_OFF,
        REFRESH_RATE_MAX,
        GAME_PRIORITY,
        CPU_AFFINITY,
        DEFENDER_EXCLUSIONS,
    ];
    for id in &ids {
        if item(id) || tweak(id) || special.contains(&id.as_str()) {
            continue;
        }
        if is_rule_of_this_os(id)? {
            bail!("`{id}` no tiene procesos ni servicios en marcha: B no haría nada");
        }
        bail!("`{id}` no es una regla, un ajuste ni un grupo (`processes`, `services`) de bench");
    }

    // Energía (P3): el plan propio sustituye al del nivel, y `cstates-off` y `cpu-boost-off`
    // van dentro de él.
    let mut exclude: Vec<String> = vec![];
    let custom = has(CUSTOM_POWER_PLAN);
    if custom && !offered.custom_plan {
        bail!("`{CUSTOM_POWER_PLAN}` no se ofrece aquí (nivel agresivo o extremo, solo Windows)");
    }
    for inner in [CSTATES_OFF, CPU_BOOST_OFF] {
        if has(inner) && !custom {
            bail!(
                "`{inner}` va dentro de `{CUSTOM_POWER_PLAN}`: añádelo a la lista \
                 (--only {CUSTOM_POWER_PLAN},{inner}); para aislar `{inner}`, compara con \
                 --only {CUSTOM_POWER_PLAN}"
            );
        }
    }
    if has(CSTATES_OFF) && !offered.cstates {
        bail!("`{CSTATES_OFF}` solo se ofrece en el nivel extremo con `{CUSTOM_POWER_PLAN}`");
    }
    if has(POWER_PLAN) && custom {
        bail!(
            "`{POWER_PLAN}` y `{CUSTOM_POWER_PLAN}` no van juntos: el plan propio sustituye al \
             del nivel"
        );
    }
    if has(POWER_PLAN) && !offered.level_plan {
        bail!(
            "`{POWER_PLAN}`: el nivel {} no cambia el plan de energía aquí",
            plan.level
        );
    }
    if custom {
        if !has(CSTATES_OFF) {
            exclude.push(CSTATES_OFF.to_owned());
        }
    } else if has(POWER_PLAN) {
        exclude.push(CUSTOM_POWER_PLAN.to_owned());
    } else {
        exclude.push(POWER_PLAN.to_owned());
    }
    if has(REFRESH_RATE_MAX) && !offered.refresh {
        bail!("`{REFRESH_RATE_MAX}`: no se ofrece aquí (nivel agresivo o extremo, solo Windows)");
    }
    if !has(REFRESH_RATE_MAX) {
        exclude.push(REFRESH_RATE_MAX.to_owned());
    }
    exclude.push(PERSISTENT_PRIORITY.to_owned());

    // Lo que añaden opciones de la línea de órdenes: el id y la opción van juntos.
    for (id, given, option) in [
        (CPU_AFFINITY, flags.affinity, "--affinity <CPUS|auto>"),
        (DEFENDER_EXCLUSIONS, flags.defender, "--defender-exclusions"),
    ] {
        match (has(id), given) {
            (true, false) => bail!("`{id}` necesita {option}"),
            (false, true) => {
                bail!("{option} no entra en B: añade `{id}` a --only o quita la opción")
            }
            _ => {}
        }
    }
    if has(CPU_AFFINITY) && !has(GAME_PRIORITY) {
        bail!(
            "`{CPU_AFFINITY}` se aplica junto a la prioridad del juego: añade `{GAME_PRIORITY}` \
             a la lista"
        );
    }

    // Filas, ajustes y memoria del plan: entra lo pedido y se excluye todo lo demás.
    let plan_ids = plan
        .items
        .iter()
        .map(|i| i.rule_id.as_str())
        .chain(
            plan.tweaks
                .iter()
                .chain(&plan.optional_tweaks)
                .map(|t| t.id()),
        )
        .chain(plan.memory.iter().map(|m| m.id()));
    for id in plan_ids {
        if !has(id) && !exclude.iter().any(|e| e == id) {
            exclude.push(id.to_owned());
        }
    }
    let include = ids
        .iter()
        .filter(|id| item(id) || tweak(id) || *id == CPU_BOOST_OFF)
        .cloned()
        .collect();
    Ok(Picked {
        include,
        exclude,
        game_priority: has(GAME_PRIORITY),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use framerush_core::{Action, Category, Level, MemoryOp, PlanItem, Risk};
    use framerush_platform::{ProcessInfo, StartTime, Target, Tweak};
    use std::path::PathBuf;

    fn row(id: &str, processes: bool, default_checked: bool) -> PlanItem {
        let subject = if processes {
            Subject::Processes(vec![ProcessInfo {
                target: Target {
                    pid: 1,
                    start_time: StartTime(1),
                    exe_path: PathBuf::from("x.exe"),
                },
                name: "x.exe".into(),
                memory_bytes: 0,
                cpu_percent: None,
                own: Some(true),
                framerush: false,
                packaged: false,
            }])
        } else {
            Subject::Services(vec![id.into()])
        };
        PlanItem {
            rule_id: id.into(),
            category: Category::Sync,
            subject,
            action: if processes {
                Action::Suspend
            } else {
                Action::StopService
            },
            risk: Risk::Low,
            min_level: Level::Agresivo,
            description: String::new(),
            requires_admin: false,
            locked: false,
            default_checked,
        }
    }

    fn plan() -> Plan {
        Plan {
            level: Level::Agresivo,
            items: vec![
                row("onedrive", true, true),
                row("chrome", true, false),
                row("sysmain", false, true),
            ],
            anticheats: vec![],
            tweaks: vec![Tweak::GameDvrOff],
            optional_tweaks: vec![],
            locked_tweaks: vec![],
            blocked_tweaks: vec![],
            memory: vec![MemoryOp::Trim],
            locked_memory: vec![],
        }
    }

    const ALL: Offered = Offered {
        level_plan: true,
        custom_plan: true,
        cstates: false,
        refresh: true,
    };

    fn only(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    fn excluded(p: &Picked, id: &str) -> bool {
        p.exclude.iter().any(|e| e == id)
    }

    #[test]
    fn cpu_boost_off_needs_the_custom_plan_and_the_error_says_how() {
        let err = pick(&only(&["cpu-boost-off"]), &plan(), ALL, Flags::default())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("--only custom-power-plan,cpu-boost-off"),
            "{err}"
        );
        let p = pick(
            &only(&["custom-power-plan", "cpu-boost-off"]),
            &plan(),
            ALL,
            Flags::default(),
        )
        .unwrap();
        assert_eq!(p.include, ["cpu-boost-off"]);
        assert!(!excluded(&p, POWER_PLAN) && !excluded(&p, CUSTOM_POWER_PLAN));
        // Todo lo demás del plan queda fuera y el juego no se toca.
        for id in [
            "onedrive",
            "chrome",
            "sysmain",
            "game-dvr-off",
            "memory-trim",
            CSTATES_OFF,
            REFRESH_RATE_MAX,
            PERSISTENT_PRIORITY,
        ] {
            assert!(excluded(&p, id), "{id}");
        }
        assert!(!p.game_priority);
    }

    #[test]
    fn the_power_plan_alone_is_the_custom_one_or_the_level_one() {
        let custom = pick(
            &only(&["custom-power-plan"]),
            &plan(),
            ALL,
            Flags::default(),
        )
        .unwrap();
        assert!(custom.include.is_empty());
        assert!(!excluded(&custom, POWER_PLAN) && !excluded(&custom, CUSTOM_POWER_PLAN));
        let level = pick(&only(&["power-plan"]), &plan(), ALL, Flags::default()).unwrap();
        assert!(!excluded(&level, POWER_PLAN) && excluded(&level, CUSTOM_POWER_PLAN));
        let none = pick(&only(&["game-dvr-off"]), &plan(), ALL, Flags::default()).unwrap();
        assert!(excluded(&none, POWER_PLAN));
        assert_eq!(none.include, ["game-dvr-off"]);
        assert!(!excluded(&none, "game-dvr-off"));
        let normal = Offered {
            custom_plan: false,
            ..ALL
        };
        assert!(
            pick(
                &only(&["custom-power-plan"]),
                &plan(),
                normal,
                Flags::default()
            )
            .is_err()
        );
        assert!(
            pick(
                &only(&["power-plan", "custom-power-plan"]),
                &plan(),
                ALL,
                Flags::default()
            )
            .is_err()
        );
        assert!(
            pick(
                &only(&["custom-power-plan", "cstates-off"]),
                &plan(),
                ALL,
                Flags::default()
            )
            .is_err(),
            "cstates-off solo en Extremo"
        );
    }

    #[test]
    fn groups_take_the_rows_the_level_marks() {
        let p = pick(&only(&["processes"]), &plan(), ALL, Flags::default()).unwrap();
        assert_eq!(p.include, ["onedrive"]);
        assert!(excluded(&p, "chrome") && excluded(&p, "sysmain"));
        let p = pick(
            &only(&["processes", "chrome"]),
            &plan(),
            ALL,
            Flags::default(),
        )
        .unwrap();
        assert_eq!(p.include, ["chrome", "onedrive"]);
        let p = pick(&only(&["services"]), &plan(), ALL, Flags::default()).unwrap();
        assert_eq!(p.include, ["sysmain"]);
        assert!(excluded(&p, "onedrive"));
        let mut empty = plan();
        empty.items.retain(|i| i.rule_id != "sysmain");
        assert!(pick(&only(&["services"]), &empty, ALL, Flags::default()).is_err());
    }

    #[test]
    fn what_bench_cannot_measure_is_refused_with_the_reason() {
        for id in ["fps-cap", "gpu-preference", "memory-trim"] {
            let err = pick(&only(&[id]), &plan(), ALL, Flags::default())
                .unwrap_err()
                .to_string();
            assert!(err.contains("no puede medir"), "{err}");
        }
        let adapter = Flags {
            adapter: true,
            ..Flags::default()
        };
        let err = pick(&only(&["game-priority"]), &plan(), ALL, adapter)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--fps-cap"), "{err}");
        assert!(pick(&only(&["nope"]), &plan(), ALL, Flags::default()).is_err());
    }

    #[test]
    fn affinity_goes_with_its_option_and_the_game_priority() {
        let affinity = Flags {
            affinity: true,
            ..Flags::default()
        };
        assert!(pick(&only(&["cpu-affinity"]), &plan(), ALL, Flags::default()).is_err());
        assert!(pick(&only(&["game-priority"]), &plan(), ALL, affinity).is_err());
        assert!(pick(&only(&["cpu-affinity"]), &plan(), ALL, affinity).is_err());
        let p = pick(
            &only(&["game-priority", "cpu-affinity"]),
            &plan(),
            ALL,
            affinity,
        )
        .unwrap();
        assert!(p.game_priority);
        assert!(p.include.is_empty());
    }
}
