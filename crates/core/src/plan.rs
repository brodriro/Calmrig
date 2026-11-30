//! `plan(level, snapshot, rules, device)`: qué se propone tocar y qué viene marcado (PLAN.md §3,
//! "Flujo principal").
//!
//! El plan no toca el sistema. Solo aparecen las reglas que coinciden con algo que existe en
//! el equipo (P15). El nivel solo decide `default_checked`, y la decisión final es del checklist.

use crate::protected::{ProtectedReason, is_protected, normalize, protected_reason};
use crate::{Action, Category, Lang, Level, Risk, Rule, Scope};
use framerush_device::DeviceProfile;
use framerush_platform::{Os, Priority, ProcessInfo, ServiceControl, ServiceState, Target, Tweak};

/// Estado del equipo en el momento del `scan`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub processes: Vec<ProcessInfo>,
    /// Servicios que existen y su estado.
    pub services: Vec<(String, ServiceState)>,
    /// Procesos del juego (todos los de su carpeta, decisión del usuario 2026-11-22); nunca
    /// entran en el plan.
    pub game: Vec<Target>,
    /// Ajustes persistentes que admite la plataforma en este equipo (P15).
    pub tweaks: Vec<Tweak>,
    /// Los de `tweaks` que piden elevación para aplicarse.
    pub admin_tweaks: Vec<Tweak>,
    /// Operaciones de memoria que admite la plataforma.
    pub memory: Vec<MemoryOp>,
}

/// Liberar memoria antes de jugar (PLAN.md It5.2, P9). No deja estado que revertir, así que no
/// pasa por el journal. Las dos piden admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryOp {
    /// `memory-trim`: recorta el working set de los procesos de fondo.
    Trim,
    /// `standby-purge`: vacía la lista standby.
    StandbyPurge,
}

impl MemoryOp {
    pub const ALL: [MemoryOp; 2] = [MemoryOp::Trim, MemoryOp::StandbyPurge];

    /// Id de design/SETTINGS.md.
    pub fn id(self) -> &'static str {
        match self {
            MemoryOp::Trim => "memory-trim",
            MemoryOp::StandbyPurge => "standby-purge",
        }
    }
}

/// Opciones que no dependen del nivel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanOptions {
    /// Hay elevación (helper disponible); sin ella, lo que pide admin sale con candado (P14).
    pub elevated: bool,
    /// Tokens de `keep-alive-list`: un proceso cuyo nombre contiene uno no se congela. Bajarle la
    /// prioridad sigue permitido (P7).
    pub keep_alive: Vec<String>,
    /// Idioma de los motivos (`blocked_tweaks`).
    pub lang: Lang,
}

/// A qué afecta una fila.
#[derive(Debug, Clone, PartialEq)]
pub enum Subject {
    /// Instancias en ejecución de los procesos de la regla.
    Processes(Vec<ProcessInfo>),
    /// Servicios de la regla que existen y están en marcha.
    Services(Vec<String>),
}

/// Una fila del checklist.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanItem {
    pub rule_id: String,
    pub category: Category,
    pub subject: Subject,
    /// Acción efectiva en este nivel (un kill fuera de Extremo pasa a suspender).
    pub action: Action,
    pub risk: Risk,
    pub min_level: Level,
    pub description: String,
    pub requires_admin: bool,
    /// Pide admin y no hay elevación: la fila se muestra con candado.
    pub locked: bool,
    pub default_checked: bool,
}

impl PlanItem {
    /// Memoria que ocupan los procesos de la fila (para la estimación de It3.4).
    pub fn memory_bytes(&self) -> u64 {
        match &self.subject {
            Subject::Processes(ps) => ps.iter().map(|p| p.memory_bytes).sum(),
            Subject::Services(_) => 0,
        }
    }

    pub fn scope(&self) -> Scope {
        self.action.scope()
    }
}

/// Plan para un nivel.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub level: Level,
    pub items: Vec<PlanItem>,
    /// Procesos de anticheat en ejecución (It1.3), sin repetir. Ver [`running_anticheats`].
    pub anticheats: Vec<String>,
    /// Ajustes que el nivel trae marcados. Su alcance lo da [`tweak_scope`].
    pub tweaks: Vec<Tweak>,
    /// Ajustes opt-in del nivel ([`tweak_optional`]): se muestran desmarcados.
    pub optional_tweaks: Vec<Tweak>,
    /// Ajustes del nivel que piden admin y no hay elevación: se muestran con candado (P14).
    pub locked_tweaks: Vec<Tweak>,
    /// Ajustes del nivel que no se pueden marcar, con el motivo (P10: `vbs-hvci-off` con un
    /// anticheat que puede exigir VBS).
    pub blocked_tweaks: Vec<(Tweak, String)>,
    /// Operaciones de memoria marcadas (desde Agresivo, con elevación).
    pub memory: Vec<MemoryOp>,
    /// Las del nivel que no se pueden hacer sin elevación: con candado (P14).
    pub locked_memory: Vec<MemoryOp>,
}

impl Plan {
    /// Filas que vienen marcadas.
    pub fn checked(&self) -> impl Iterator<Item = &PlanItem> {
        self.items.iter().filter(|i| i.default_checked)
    }

    /// Afinidad y timer del juego (P2): el anticheat manda y los desactiva aunque el usuario
    /// los haya pedido. Al juego solo se le toca la prioridad.
    pub fn game_tuning_allowed(&self) -> bool {
        self.anticheats.is_empty()
    }
}

/// Anticheats en ejecución: los procesos protegidos con motivo `AntiCheat`, por nombre y sin
/// repetir (PLAN.md It1.3).
///
/// Es un criterio de todo el equipo, no del juego: un anticheat que arranca con Windows
/// (Vanguard) cuenta para cualquier juego. Es la opción conservadora hasta que los adaptadores
/// de juego (M4) digan qué anticheat usa cada uno. Los anticheats sin proceso propio (Ricochet
/// es un driver que se carga con el juego, V19) no se detectan aquí.
pub fn running_anticheats(processes: &[ProcessInfo]) -> Vec<String> {
    let mut names: Vec<String> = processes
        .iter()
        .filter(|p| protected_reason(&p.name) == Some(ProtectedReason::AntiCheat))
        .map(|p| p.name.clone())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

/// P10, V7: anticheats que pueden exigir VBS/HVCI. Vanguard (`vgc`) puede pedir integridad de
/// memoria y FACEIT exige VBS para IOMMU (soporte de Riot y de FACEIT).
pub fn anticheat_may_require_vbs(name: &str) -> bool {
    let name = normalize(name);
    name == "vgc" || name.starts_with("faceit")
}

/// P10 sobre los ajustes ya repartidos: con un anticheat que puede exigir VBS, `vbs-hvci-off`
/// queda bloqueado; con cualquier otro, desmarcado. Con ESS de Windows Hello activo también
/// queda bloqueado: ESS usa VBS y lo mantiene en marcha (visto en real, 2026-11-25).
fn vbs_precedence(
    hello_ess: Option<bool>,
    anticheats: &[String],
    tweaks: &mut Vec<Tweak>,
    optional: &mut Vec<Tweak>,
    locked: &mut Vec<Tweak>,
    lang: Lang,
) -> Vec<(Tweak, String)> {
    let vbs = Tweak::VbsHvciOff;
    if !tweaks.contains(&vbs) && !optional.contains(&vbs) && !locked.contains(&vbs) {
        return vec![];
    }
    let requiring: Vec<&str> = anticheats
        .iter()
        .filter(|a| anticheat_may_require_vbs(a))
        .map(String::as_str)
        .collect();
    let reason = if !requiring.is_empty() {
        let names = requiring.join(", ");
        Some(lang.pick(
            format!("{names} puede exigir VBS/HVCI"),
            format!("{names} may require VBS/HVCI"),
        ))
    } else if hello_ess == Some(true) {
        Some(
            lang.pick(
                "Windows Hello con inicio de sesión mejorado (ESS) usa VBS: no se apagará mientras \
                 ESS esté activo (Configuración > Cuentas > Opciones de inicio de sesión)",
                "Windows Hello Enhanced Sign-in Security (ESS) uses VBS: it will not turn off \
                 while ESS is on (Settings > Accounts > Sign-in options)",
            )
            .to_owned(),
        )
    } else {
        None
    };
    if let Some(reason) = reason {
        for list in [&mut *tweaks, &mut *optional, &mut *locked] {
            list.retain(|t| *t != vbs);
        }
        return vec![(vbs, reason)];
    }
    if !anticheats.is_empty() && tweaks.contains(&vbs) {
        tweaks.retain(|t| *t != vbs);
        optional.push(vbs);
    }
    vec![]
}

/// Estado de los servicios que nombra alguna regla de `stop_service` en `os` (P15: solo los
/// que existen). Un servicio que no se pudo leer queda fuera y va en la segunda lista con el
/// motivo, para que la app lo diga.
pub fn scan_services(
    platform: &impl ServiceControl,
    rules: &[Rule],
    os: Os,
) -> (Vec<(String, ServiceState)>, Vec<String>) {
    let mut names: Vec<&String> = rules
        .iter()
        .filter(|r| r.action == Action::StopService)
        .flat_map(|r| r.matches.for_os(os))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let (mut found, mut errors) = (vec![], vec![]);
    for name in names {
        match platform.service_state(name) {
            Ok(Some(state)) => found.push((name.clone(), state)),
            Ok(None) => {}
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    (found, errors)
}

/// Calcula el plan de `level` para este equipo.
pub fn plan(
    level: Level,
    snapshot: &Snapshot,
    rules: &[Rule],
    device: &DeviceProfile,
    options: &PlanOptions,
) -> Plan {
    let os = device.os;
    let keep_alive: Vec<String> = options.keep_alive.iter().map(|n| normalize(n)).collect();
    let kept_alive = |name: &str| {
        let name = normalize(name);
        keep_alive
            .iter()
            .any(|k| !k.is_empty() && name.contains(k.as_str()))
    };
    let items = rules
        .iter()
        .filter_map(|rule| {
            let subject = if rule.action == Action::StopService {
                let running: Vec<String> = snapshot
                    .services
                    .iter()
                    .filter(|(name, state)| {
                        *state == ServiceState::Running && rule.matches_service(os, name)
                    })
                    .map(|(name, _)| name.clone())
                    .collect();
                (!running.is_empty()).then_some(Subject::Services(running))?
            } else {
                let procs: Vec<ProcessInfo> = snapshot
                    .processes
                    .iter()
                    // También por el ejecutable: en Linux el nombre (`comm`) se corta a 15
                    // caracteres (`tracker-miner-fs-3`).
                    .filter(|p| {
                        rule.matches_process(os, &p.name)
                            || rule.matches_process(os, &p.target.exe_path.to_string_lossy())
                    })
                    // Ni FrameRush ni sus hijos (el WebView2 de la GUI) entran nunca.
                    .filter(|p| !p.framerush)
                    .filter(|p| {
                        !is_protected(&p.name)
                            && !is_protected(&p.target.exe_path.to_string_lossy())
                    })
                    .filter(|p| !snapshot.game.contains(&p.target))
                    .cloned()
                    .collect();
                (!procs.is_empty()).then_some(Subject::Processes(procs))?
            };

            let mut action = rule.action.effective(level, rule.risk);
            let frozen = matches!(action, Action::Suspend | Action::Kill);
            if frozen
                && matches!(&subject, Subject::Processes(ps)
                    if ps.iter().any(|p| kept_alive(&p.name)))
            {
                action = Action::LowerPriority;
            }
            // Las apps empaquetadas (UWP/MSIX) las suspende Windows por su cuenta; congelarlas
            // por fuera puede romperlas. Bajarles la prioridad sí vale. Cerrarlas (Kill, solo en
            // Extremo) no es congelar y se mantiene.
            if action == Action::Suspend
                && matches!(&subject, Subject::Processes(ps) if ps.iter().any(|p| p.packaged))
            {
                action = Action::LowerPriority;
            }

            // P12: un proceso de otro usuario o de SYSTEM pide admin aunque la regla no.
            let requires_admin = rule.requires_admin()
                || matches!(&subject, Subject::Processes(ps)
                    if ps.iter().any(|p| p.own != Some(true)));
            let locked = requires_admin && !options.elevated;
            Some(PlanItem {
                rule_id: rule.id.clone(),
                category: rule.category,
                subject,
                action,
                risk: rule.risk,
                min_level: rule.min_level,
                description: rule.description_in(options.lang).to_owned(),
                requires_admin,
                locked,
                default_checked: level.includes(rule.min_level) && !rule.optional && !locked,
            })
        })
        .collect();
    let (mut tweaks, mut optional_tweaks, mut locked_tweaks) = (vec![], vec![], vec![]);
    for t in snapshot
        .tweaks
        .iter()
        .copied()
        .filter(|t| level.includes(tweak_min_level(*t)))
        // Solo se ofrece si VBS está en marcha: si no, no hay nada que apagar.
        .filter(|t| *t != Tweak::VbsHvciOff || device.vbs_hvci_enabled == Some(true))
    {
        if !options.elevated && snapshot.admin_tweaks.contains(&t) {
            locked_tweaks.push(t);
        } else if tweak_optional(t) {
            optional_tweaks.push(t);
        } else {
            tweaks.push(t);
        }
    }
    let memory_ops = snapshot
        .memory
        .iter()
        .copied()
        .filter(|_| level.includes(Level::Agresivo));
    let (memory, locked_memory) = if options.elevated {
        (memory_ops.collect(), vec![])
    } else {
        (vec![], memory_ops.collect())
    };
    let anticheats = running_anticheats(&snapshot.processes);
    let blocked_tweaks = vbs_precedence(
        device.hello_ess_enabled,
        &anticheats,
        &mut tweaks,
        &mut optional_tweaks,
        &mut locked_tweaks,
        options.lang,
    );
    Plan {
        level,
        items,
        anticheats,
        tweaks,
        optional_tweaks,
        locked_tweaks,
        blocked_tweaks,
        memory,
        locked_memory,
    }
}

/// Nivel desde el que un ajuste viene marcado (design/SETTINGS.md: los de nivel usuario están
/// activos en todos los niveles; los de todo el equipo, desde Agresivo).
pub fn tweak_min_level(tweak: Tweak) -> Level {
    match tweak {
        Tweak::GameDvrPolicyOff
        | Tweak::SchedulerForegroundBoost
        | Tweak::PowerThrottlingOff
        | Tweak::MmcssGames
        | Tweak::UwpBackgroundOff => Level::Agresivo,
        Tweak::VbsHvciOff => Level::Extremo,
        Tweak::GameDvrOff
        | Tweak::WindowsGameMode
        | Tweak::NotificationsOff
        | Tweak::VisualEffectsPerformance => Level::Normal,
    }
}

/// Alcance de un ajuste (PLAN.md §3): `notifications-off` es de sesión y vuelve al cerrar el
/// juego; el resto solo lo revierte Restaurar.
pub fn tweak_scope(tweak: Tweak) -> Scope {
    match tweak {
        Tweak::NotificationsOff => Scope::Session,
        Tweak::GameDvrOff
        | Tweak::GameDvrPolicyOff
        | Tweak::WindowsGameMode
        | Tweak::VisualEffectsPerformance
        | Tweak::UwpBackgroundOff
        | Tweak::SchedulerForegroundBoost
        | Tweak::PowerThrottlingOff
        | Tweak::MmcssGames
        | Tweak::VbsHvciOff => Scope::Persistent,
    }
}

/// Ajustes que solo surten efecto al reiniciar, y al restaurarlos también (SETTINGS §4.7).
pub fn tweak_requires_reboot(tweak: Tweak) -> bool {
    tweak == Tweak::VbsHvciOff
}

/// `game-priority-persistent` viene activo desde Agresivo, salvo si la prioridad del juego es
/// Normal (P1). Pide admin.
pub fn persistent_priority_default(level: Level, priority: Priority) -> bool {
    level.includes(Level::Agresivo) && priority != Priority::Normal
}

/// Opt-in en todos los niveles (design/SETTINGS.md): `mmcss-games`, cuyo efecto es casi nulo
/// (PLAN.md V11).
pub fn tweak_optional(tweak: Tweak) -> bool {
    tweak == Tweak::MmcssGames
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OsNames;
    use framerush_device::samples;
    use framerush_platform::StartTime;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    fn proc(pid: u32, name: &str) -> ProcessInfo {
        ProcessInfo {
            target: Target {
                pid,
                start_time: StartTime(pid.into()),
                exe_path: PathBuf::from(format!(r"C:\Apps\{name}")),
            },
            name: name.into(),
            memory_bytes: 10,
            cpu_percent: None,
            own: Some(true),
            framerush: false,
            packaged: false,
        }
    }

    fn rule(id: &str, names: &[&str], action: Action, min_level: Level, risk: Risk) -> Rule {
        Rule {
            id: id.into(),
            matches: OsNames {
                windows: names.iter().map(|n| (*n).into()).collect(),
                ..OsNames::default()
            },
            category: if action == Action::StopService {
                Category::Service
            } else {
                Category::Updater
            },
            action,
            min_level,
            risk,
            description: id.into(),
            description_en: None,
            optional: false,
            elevated: false,
        }
    }

    /// Solo los servicios de reglas `stop_service` que existen, una vez cada uno.
    #[test]
    fn scan_services_reads_the_rule_services_that_exist() {
        let m = framerush_platform::mock::MockPlatform::new(1);
        m.add_service("WSearch", ServiceState::Running);
        m.add_service("SysMain", ServiceState::Stopped);
        let rules = vec![
            rule(
                "wsearch",
                &["WSearch"],
                Action::StopService,
                Level::Agresivo,
                Risk::Low,
            ),
            rule(
                "again",
                &["wsearch"],
                Action::StopService,
                Level::Extremo,
                Risk::Low,
            ),
            rule(
                "sysmain",
                &["SysMain"],
                Action::StopService,
                Level::Agresivo,
                Risk::Low,
            ),
            rule(
                "missing",
                &["NoExiste"],
                Action::StopService,
                Level::Agresivo,
                Risk::Low,
            ),
            rule(
                "proc",
                &["Spooler"],
                Action::Suspend,
                Level::Normal,
                Risk::Low,
            ),
        ];
        let (found, errors) = scan_services(&m, &rules, Os::Windows);
        assert_eq!(
            found,
            vec![
                ("SysMain".to_owned(), ServiceState::Stopped),
                ("WSearch".to_owned(), ServiceState::Running),
            ]
        );
        assert!(errors.is_empty());
        assert!(scan_services(&m, &rules, Os::Linux).0.is_empty());
    }

    /// Una regla por cada combinación de acción, nivel mínimo, riesgo, opcional y elevada,
    /// con su proceso o servicio en ejecución: cubre todo el espacio de entrada.
    fn every_combination() -> (Vec<Rule>, Snapshot) {
        let mut rules = vec![];
        let mut snap = Snapshot::default();
        let mut pid = 100;
        for action in [
            Action::LowerPriority,
            Action::Suspend,
            Action::Kill,
            Action::StopService,
        ] {
            for min_level in Level::ALL {
                for risk in [Risk::Low, Risk::Medium, Risk::High] {
                    for (optional, elevated) in [(false, false), (true, false), (false, true)] {
                        pid += 1;
                        let name = format!("p{pid}");
                        let mut r = rule(&name, &[&name], action, min_level, risk);
                        r.optional = optional;
                        r.elevated = elevated;
                        rules.push(r);
                        if action == Action::StopService {
                            snap.services.push((name, ServiceState::Running));
                        } else {
                            snap.processes.push(proc(pid, &name));
                        }
                    }
                }
            }
        }
        (rules, snap)
    }

    fn checked_ids(p: &Plan) -> BTreeSet<String> {
        p.checked().map(|i| i.rule_id.clone()).collect()
    }

    #[test]
    fn extremo_is_superset() {
        let (rules, snap) = every_combination();
        let device = samples::hybrid_laptop();
        for elevated in [false, true] {
            let opts = PlanOptions {
                elevated,
                ..PlanOptions::default()
            };
            let [n, a, e] = Level::ALL.map(|l| plan(l, &snap, &rules, &device, &opts));
            assert!(checked_ids(&n).is_subset(&checked_ids(&a)));
            assert!(checked_ids(&a).is_subset(&checked_ids(&e)));
            // El nivel solo cambia lo marcado: las filas son las mismas.
            let rows = |p: &Plan| {
                p.items
                    .iter()
                    .map(|i| i.rule_id.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(rows(&n), rows(&e));
            assert_eq!(n.items.len(), rules.len());
        }
    }

    /// En Linux el `comm` se corta a 15 caracteres: la regla también empareja por el ejecutable.
    #[test]
    fn a_truncated_name_matches_by_the_executable() {
        let rules = vec![rule(
            "indexer",
            &["tracker-miner-fs-3"],
            Action::Suspend,
            Level::Normal,
            Risk::Low,
        )];
        let mut cut = proc(7, "tracker-miner-f");
        cut.target.exe_path = PathBuf::from("/usr/libexec/tracker-miner-fs-3");
        let snap = Snapshot {
            processes: vec![cut, proc(8, "tracker-miner-f")],
            ..Snapshot::default()
        };
        let p = plan(
            Level::Normal,
            &snap,
            &rules,
            &samples::hybrid_laptop(),
            &PlanOptions::default(),
        );
        let pids: Vec<u32> = p
            .items
            .iter()
            .flat_map(|i| match &i.subject {
                Subject::Processes(ps) => ps.iter().map(|p| p.target.pid).collect(),
                Subject::Services(_) => vec![],
            })
            .collect();
        assert_eq!(pids, [7]);
    }

    #[test]
    fn default_checked_follows_level_optional_and_lock() {
        let (rules, snap) = every_combination();
        let device = samples::hybrid_laptop();
        for level in Level::ALL {
            for elevated in [false, true] {
                let opts = PlanOptions {
                    elevated,
                    ..PlanOptions::default()
                };
                for item in plan(level, &snap, &rules, &device, &opts).items {
                    let rule = rules.iter().find(|r| r.id == item.rule_id).unwrap();
                    assert_eq!(item.locked, rule.requires_admin() && !elevated);
                    assert_eq!(
                        item.default_checked,
                        level.includes(rule.min_level) && !rule.optional && !item.locked
                    );
                }
            }
        }
    }

    #[test]
    fn kill_is_only_effective_at_extremo_with_low_risk() {
        let (rules, snap) = every_combination();
        let device = samples::hybrid_laptop();
        for level in Level::ALL {
            for item in plan(level, &snap, &rules, &device, &PlanOptions::default()).items {
                if item.action == Action::Kill {
                    assert_eq!((level, item.risk), (Level::Extremo, Risk::Low));
                }
            }
        }
    }

    #[test]
    fn protected_processes_the_game_and_framerush_are_never_planned() {
        let device = samples::hybrid_laptop();
        let names = [
            "csrss",
            "dwm",
            "EasyAntiCheat",
            "game",
            "OneDrive",
            "msedgewebview2",
        ];
        let rules = vec![rule(
            "all",
            &names,
            Action::Suspend,
            Level::Normal,
            Risk::Low,
        )];
        let mut processes: Vec<ProcessInfo> = names
            .iter()
            .enumerate()
            .map(|(i, n)| proc(i as u32 + 1, &format!("{n}.exe")))
            .collect();
        // El WebView2 de la propia GUI.
        processes[5].framerush = true;
        let game = processes[3].target.clone();
        let snap = Snapshot {
            processes,
            game: vec![game],
            ..Snapshot::default()
        };
        for level in Level::ALL {
            let p = plan(level, &snap, &rules, &device, &PlanOptions::default());
            let Subject::Processes(ps) = &p.items[0].subject else {
                panic!("se esperaban procesos")
            };
            let planned: Vec<&str> = ps.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(planned, ["OneDrive.exe"]);
        }
    }

    #[test]
    fn rules_without_a_match_on_this_device_do_not_appear() {
        let device = samples::hybrid_laptop();
        let rules = vec![
            rule(
                "absent",
                &["NotRunning"],
                Action::Suspend,
                Level::Normal,
                Risk::Low,
            ),
            rule(
                "svc",
                &["WSearch", "SysMain"],
                Action::StopService,
                Level::Agresivo,
                Risk::Low,
            ),
            rule(
                "stopped",
                &["Spooler"],
                Action::StopService,
                Level::Extremo,
                Risk::Low,
            ),
        ];
        let snap = Snapshot {
            services: vec![
                ("WSearch".into(), ServiceState::Running),
                ("Spooler".into(), ServiceState::Stopped),
            ],
            ..Snapshot::default()
        };
        let p = plan(
            Level::Extremo,
            &snap,
            &rules,
            &device,
            &PlanOptions::default(),
        );
        assert_eq!(p.items.len(), 1);
        assert_eq!(
            p.items[0].subject,
            Subject::Services(vec!["WSearch".into()])
        );
    }

    #[test]
    fn keep_alive_is_never_frozen_but_can_lose_priority() {
        let device = samples::hybrid_laptop();
        let rules = vec![rule(
            "voice",
            &["Discord"],
            Action::Kill,
            Level::Normal,
            Risk::Low,
        )];
        let snap = Snapshot {
            processes: vec![proc(1, "Discord.exe")],
            ..Snapshot::default()
        };
        let opts = PlanOptions {
            elevated: true,
            keep_alive: vec!["discord".into()],
            ..PlanOptions::default()
        };
        let p = plan(Level::Extremo, &snap, &rules, &device, &opts);
        assert_eq!(p.items[0].action, Action::LowerPriority);
    }

    /// Una app empaquetada (UWP/MSIX) no se congela: la fila baja la prioridad. Cerrarla en
    /// Extremo sí se propone, y un proceso sin paquete se sigue congelando.
    #[test]
    fn packaged_apps_are_never_frozen() {
        let device = samples::hybrid_laptop();
        let mut store = proc(1, "WhatsApp.exe");
        store.packaged = true;
        let snap = Snapshot {
            processes: vec![store, proc(2, "slack.exe")],
            ..Snapshot::default()
        };
        let opts = PlanOptions {
            elevated: true,
            ..PlanOptions::default()
        };
        let rules = vec![
            rule(
                "whatsapp",
                &["WhatsApp"],
                Action::Suspend,
                Level::Normal,
                Risk::Low,
            ),
            rule(
                "slack",
                &["slack"],
                Action::Suspend,
                Level::Normal,
                Risk::Low,
            ),
            rule(
                "whatsapp-kill",
                &["WhatsApp"],
                Action::Kill,
                Level::Normal,
                Risk::Low,
            ),
        ];
        let action = |level, id: &str| {
            plan(level, &snap, &rules, &device, &opts)
                .items
                .into_iter()
                .find(|i| i.rule_id == id)
                .map(|i| i.action)
        };
        assert_eq!(
            action(Level::Normal, "whatsapp"),
            Some(Action::LowerPriority)
        );
        assert_eq!(action(Level::Normal, "slack"), Some(Action::Suspend));
        // Fuera de Extremo, el kill pasa a congelar, y eso tampoco vale.
        assert_eq!(
            action(Level::Agresivo, "whatsapp-kill"),
            Some(Action::LowerPriority)
        );
        assert_eq!(action(Level::Extremo, "whatsapp-kill"), Some(Action::Kill));
    }

    #[test]
    fn an_anticheat_disables_game_tuning() {
        let device = samples::hybrid_laptop();
        let opts = PlanOptions::default();
        let clean = Snapshot {
            processes: vec![proc(1, "game.exe")],
            ..Snapshot::default()
        };
        let p = plan(Level::Normal, &clean, &[], &device, &opts);
        assert!(p.anticheats.is_empty());
        assert!(p.game_tuning_allowed());

        let guarded = Snapshot {
            processes: vec![
                proc(1, "game.exe"),
                proc(2, "EasyAntiCheat.exe"),
                proc(3, "easyanticheat.exe"),
                proc(4, "BEService.exe"),
            ],
            ..Snapshot::default()
        };
        let p = plan(Level::Normal, &guarded, &[], &device, &opts);
        assert_eq!(p.anticheats, ["BEService.exe", "EasyAntiCheat.exe"]);
        assert!(!p.game_tuning_allowed());
    }

    /// Solo aparecen los ajustes que la plataforma admite (P15).
    #[test]
    fn tweaks_come_from_the_platform() {
        let device = samples::hybrid_laptop();
        let none = plan(
            Level::Extremo,
            &Snapshot::default(),
            &[],
            &device,
            &PlanOptions::default(),
        );
        assert!(none.tweaks.is_empty());

        let snap = Snapshot {
            tweaks: vec![Tweak::GameDvrOff],
            ..Snapshot::default()
        };
        for level in Level::ALL {
            let p = plan(level, &snap, &[], &device, &PlanOptions::default());
            assert_eq!(p.tweaks, [Tweak::GameDvrOff], "{level}");
        }
    }

    /// Sin elevación, lo que pide admin sale con candado; nunca viene marcado (P14).
    #[test]
    fn admin_tweaks_are_locked_without_elevation() {
        let device = samples::hybrid_laptop();
        let snap = Snapshot {
            tweaks: vec![Tweak::GameDvrOff, Tweak::GameDvrPolicyOff],
            admin_tweaks: vec![Tweak::GameDvrPolicyOff],
            ..Snapshot::default()
        };
        let normal = plan(Level::Normal, &snap, &[], &device, &PlanOptions::default());
        assert_eq!(normal.tweaks, [Tweak::GameDvrOff]);
        assert!(normal.locked_tweaks.is_empty());

        let user = plan(
            Level::Agresivo,
            &snap,
            &[],
            &device,
            &PlanOptions::default(),
        );
        assert_eq!(user.tweaks, [Tweak::GameDvrOff]);
        assert_eq!(user.locked_tweaks, [Tweak::GameDvrPolicyOff]);

        let elevated = PlanOptions {
            elevated: true,
            ..PlanOptions::default()
        };
        let admin = plan(Level::Agresivo, &snap, &[], &device, &elevated);
        assert_eq!(admin.tweaks, [Tweak::GameDvrOff, Tweak::GameDvrPolicyOff]);
        assert!(admin.locked_tweaks.is_empty());
    }

    /// `vbs-hvci-off`: solo en Extremo y con VBS en marcha; P10 con anticheats.
    #[test]
    fn vbs_hvci_off_follows_vbs_state_and_p10() {
        let mut device = samples::hybrid_laptop();
        device.vbs_hvci_enabled = Some(true);
        let elevated = PlanOptions {
            elevated: true,
            ..PlanOptions::default()
        };
        let snap = |processes: Vec<ProcessInfo>| Snapshot {
            processes,
            tweaks: vec![Tweak::VbsHvciOff],
            admin_tweaks: vec![Tweak::VbsHvciOff],
            ..Snapshot::default()
        };
        let clean = snap(vec![]);
        assert!(
            plan(Level::Agresivo, &clean, &[], &device, &elevated)
                .tweaks
                .is_empty()
        );
        let p = plan(Level::Extremo, &clean, &[], &device, &elevated);
        assert_eq!(p.tweaks, [Tweak::VbsHvciOff]);
        assert!(tweak_requires_reboot(Tweak::VbsHvciOff));

        // Sin VBS en marcha no hay nada que apagar.
        let mut off = device.clone();
        off.vbs_hvci_enabled = Some(false);
        let p = plan(Level::Extremo, &clean, &[], &off, &elevated);
        assert!(p.tweaks.is_empty() && p.optional_tweaks.is_empty());

        // Otro anticheat: desmarcado.
        let eac = snap(vec![proc(1, "EasyAntiCheat.exe")]);
        let p = plan(Level::Extremo, &eac, &[], &device, &elevated);
        assert!(p.tweaks.is_empty());
        assert_eq!(p.optional_tweaks, [Tweak::VbsHvciOff]);

        // Vanguard o FACEIT: bloqueado, también sin elevación.
        for name in ["vgc.exe", "FACEIT.exe"] {
            let ac = snap(vec![proc(1, name)]);
            for opts in [&elevated, &PlanOptions::default()] {
                let p = plan(Level::Extremo, &ac, &[], &device, opts);
                assert!(p.tweaks.is_empty() && p.optional_tweaks.is_empty());
                assert!(p.locked_tweaks.is_empty());
                assert_eq!(p.blocked_tweaks.len(), 1, "{name}");
                assert!(
                    p.blocked_tweaks[0].1.contains(name),
                    "{:?}",
                    p.blocked_tweaks
                );
            }
            let en = PlanOptions {
                lang: Lang::En,
                ..PlanOptions::default()
            };
            let p = plan(Level::Extremo, &ac, &[], &device, &en);
            assert_eq!(
                p.blocked_tweaks[0].1,
                format!("{name} may require VBS/HVCI")
            );
        }

        // ESS de Windows Hello: bloqueado aunque no haya anticheat.
        let mut ess = device.clone();
        ess.hello_ess_enabled = Some(true);
        for opts in [&elevated, &PlanOptions::default()] {
            let p = plan(Level::Extremo, &clean, &[], &ess, opts);
            assert!(p.tweaks.is_empty() && p.optional_tweaks.is_empty());
            assert!(p.locked_tweaks.is_empty());
            assert_eq!(p.blocked_tweaks.len(), 1);
            assert!(p.blocked_tweaks[0].1.contains("ESS"));
        }
    }

    /// P12: una fila con un proceso de otro usuario o de SYSTEM (o de dueño ilegible) lleva
    /// candado sin elevación, aunque la regla no pida admin.
    #[test]
    fn p12_foreign_processes_need_admin() {
        let device = samples::hybrid_laptop();
        let rules = vec![rule(
            "sync",
            &["sync"],
            Action::Suspend,
            Level::Normal,
            Risk::Low,
        )];
        let mut foreign = proc(7, "sync.exe");
        foreign.own = Some(false);
        let mut unknown = proc(8, "sync.exe");
        unknown.own = None;
        for p in [foreign, unknown] {
            let snap = Snapshot {
                processes: vec![proc(6, "sync.exe"), p],
                ..Snapshot::default()
            };
            let user = plan(
                Level::Normal,
                &snap,
                &rules,
                &device,
                &PlanOptions::default(),
            );
            assert!(user.items[0].locked && !user.items[0].default_checked);
            let elevated = PlanOptions {
                elevated: true,
                ..PlanOptions::default()
            };
            let admin = plan(Level::Normal, &snap, &rules, &device, &elevated);
            assert!(!admin.items[0].locked && admin.items[0].default_checked);
        }
        let own = Snapshot {
            processes: vec![proc(6, "sync.exe")],
            ..Snapshot::default()
        };
        let user = plan(
            Level::Normal,
            &own,
            &rules,
            &device,
            &PlanOptions::default(),
        );
        assert!(!user.items[0].locked);
    }

    /// `memory-trim` y `standby-purge`: desde Agresivo, con candado sin elevación (P9, P14).
    #[test]
    fn memory_ops_from_agresivo_and_admin_only() {
        let device = samples::hybrid_laptop();
        let snap = Snapshot {
            memory: MemoryOp::ALL.to_vec(),
            ..Snapshot::default()
        };
        let elevated = PlanOptions {
            elevated: true,
            ..PlanOptions::default()
        };
        let normal = plan(Level::Normal, &snap, &[], &device, &elevated);
        assert!(normal.memory.is_empty() && normal.locked_memory.is_empty());
        let admin = plan(Level::Agresivo, &snap, &[], &device, &elevated);
        assert_eq!(admin.memory, MemoryOp::ALL);
        let user = plan(Level::Extremo, &snap, &[], &device, &PlanOptions::default());
        assert!(user.memory.is_empty());
        assert_eq!(user.locked_memory, MemoryOp::ALL);
        let none = plan(
            Level::Extremo,
            &Snapshot::default(),
            &[],
            &device,
            &elevated,
        );
        assert!(none.memory.is_empty(), "solo lo que admite la plataforma");
    }

    /// Un opt-in nunca viene marcado; con candado si pide admin y no hay elevación.
    #[test]
    fn optional_tweaks_come_unchecked() {
        let device = samples::hybrid_laptop();
        let snap = Snapshot {
            tweaks: vec![Tweak::MmcssGames],
            admin_tweaks: vec![Tweak::MmcssGames],
            ..Snapshot::default()
        };
        let elevated = PlanOptions {
            elevated: true,
            ..PlanOptions::default()
        };
        assert!(
            plan(Level::Normal, &snap, &[], &device, &elevated)
                .optional_tweaks
                .is_empty()
        );
        let p = plan(Level::Extremo, &snap, &[], &device, &elevated);
        assert!(p.tweaks.is_empty());
        assert_eq!(p.optional_tweaks, [Tweak::MmcssGames]);
        let locked = plan(Level::Extremo, &snap, &[], &device, &PlanOptions::default());
        assert_eq!(locked.locked_tweaks, [Tweak::MmcssGames]);
        assert!(locked.optional_tweaks.is_empty());
    }

    /// El token `teams` protege el proceso `ms-teams.exe` aunque el nombre no sea igual.
    #[test]
    fn keep_alive_tokens_match_inside_process_names() {
        let device = samples::hybrid_laptop();
        let rules = vec![rule(
            "teams",
            &["ms-teams"],
            Action::Suspend,
            Level::Normal,
            Risk::Medium,
        )];
        let snap = Snapshot {
            processes: vec![proc(1, "ms-teams.exe")],
            ..Snapshot::default()
        };
        let opts = PlanOptions {
            elevated: false,
            keep_alive: vec!["teams".into()],
            ..PlanOptions::default()
        };
        let p = plan(Level::Normal, &snap, &rules, &device, &opts);
        assert_eq!(p.items[0].action, Action::LowerPriority);
    }

    /// La fila lleva la descripción en el idioma del plan; sin traducción, la española.
    #[test]
    fn row_description_follows_the_plan_language() {
        let device = samples::hybrid_laptop();
        let mut r = rule("t", &["t"], Action::Suspend, Level::Normal, Risk::Low);
        r.description = "Sincroniza".into();
        let snap = Snapshot {
            processes: vec![proc(1, "t.exe")],
            ..Snapshot::default()
        };
        let en = PlanOptions {
            lang: Lang::En,
            ..PlanOptions::default()
        };
        let desc = |rules: &[Rule]| {
            plan(Level::Normal, &snap, rules, &device, &en).items[0]
                .description
                .clone()
        };
        assert_eq!(desc(std::slice::from_ref(&r)), "Sincroniza");
        r.description_en = Some("Syncs".into());
        assert_eq!(desc(&[r]), "Syncs");
    }

    #[test]
    fn rules_only_match_the_device_os() {
        let rules = vec![rule(
            "w",
            &["OneDrive"],
            Action::Suspend,
            Level::Normal,
            Risk::Low,
        )];
        let snap = Snapshot {
            processes: vec![proc(1, "OneDrive")],
            ..Snapshot::default()
        };
        let linux = samples::amd_desktop_linux();
        assert!(
            plan(
                Level::Extremo,
                &snap,
                &rules,
                &linux,
                &PlanOptions::default()
            )
            .items
            .is_empty()
        );
    }
}
