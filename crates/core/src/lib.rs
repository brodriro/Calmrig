//! Dominio puro: niveles, reglas, plan, journal de cambios y motor `apply`/`revert`.
//!
//! No llama al SO: todo pasa por los traits de `framerush-platform`.

mod bench;
pub mod defaults;
mod engine;
mod fps_cap;
mod frozen;
mod journal;
mod model;
mod perf;
mod plan;
mod protected;
mod recommendation;
mod rule;
mod status;
mod watchdog;

pub use bench::{Comparison, SideStats, Verdict, compare, compare_lower};
pub use engine::{
    ApplyRequest, CUSTOM_POWER_PLAN_NAME, Engine, EngineError, GameBoost, GameFileWrite,
    LOWERED_PRIORITY, OnProgress, Outcome, Progress, RefreshRate, Report, ReportLine, StatusLine,
    describe, status_lines,
};
pub use fps_cap::{CapBasis, FpsCapSuggestion, NoFpsCap, game_refresh_hz, suggest_fps_cap};
pub use framerush_platform::Lang;
pub use frozen::foreign_frozen;
pub use journal::{Change, Entry, EntryStatus, FileStore, Journal, JournalError, JournalStore};
pub use model::{Action, Category, Level, ParseError, Risk, Scope};
pub use perf::{
    Bound, FrameStats, STUTTER_FACTOR, frame_stats, frame_windows, sample_stats, sample_windows,
};
pub use plan::{
    MemoryOp, Plan, PlanItem, PlanOptions, Snapshot, Subject, anticheat_may_require_vbs,
    persistent_priority_default, plan, running_anticheats, scan_services, tweak_min_level,
    tweak_optional, tweak_requires_reboot, tweak_scope,
};
pub use protected::{ProtectedReason, is_protected, protected_reason};
pub use recommendation::{Condition, Recommendation, recommendations_for};
pub use rule::{OsNames, Rule};
pub use status::{StateLine, game_config_state, system_state};
pub use watchdog::game_running;
