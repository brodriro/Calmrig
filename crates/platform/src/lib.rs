//! Traits de acceso al SO e implementaciones bajo `cfg(target_os)`.
//!
//! El código `unsafe` o específico de un SO solo vive en este crate.

// Conversión pura de lo que dan las APIs de macOS; se prueba también en los otros SO.
#[cfg(any(test, target_os = "macos"))]
mod apple;
// `framerush bench` solo existe en Windows.
#[cfg(any(test, windows))]
mod bench_mark;
mod data;
mod error;
mod frame;
mod hardware;
mod lang;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(test, target_os = "linux"))]
mod mangohud;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
mod os;
mod process;
mod scan;
mod system;
#[cfg(windows)]
mod windows;
#[cfg(any(test, target_os = "linux"))]
mod xdg;

#[cfg(windows)]
pub use bench_mark::{BenchMark, bench_owner};
pub use data::data_dir;
pub use error::{PlatformError, Result};
pub use frame::FrameSample;
pub use hardware::HardwareChange;
pub use lang::Lang;
#[cfg(target_os = "linux")]
pub use linux::{
    HardwareWatch, Helper, LinuxPlatform, LiveLog, downloads_dir, serve_helper, steam_launch,
    steam_root, steam_running_app, watch_hardware,
};
#[cfg(target_os = "macos")]
pub use macos::{HardwareWatch, MacosPlatform, downloads_dir, watch_hardware};
pub use os::Os;
pub use process::{Priority, ProcessControl, ProcessInfo, StartTime, Target};
pub use scan::scan_processes;
pub use system::{
    Battery, Capabilities, CapabilitySet, Core, CoreKind, Cpu, CustomPlanOptions,
    DefenderExclusion, Display, DisplayControl, GameFiles, GameTuning, Gpu, GpuVendor, Inventory,
    MemoryControl, Mode, PciId, Platform, PowerControl, PowerPlan, SavedData, SavedValue,
    SecurityTweaks, ServiceControl, ServiceState, SystemTweaks, Tweak,
};
#[cfg(windows)]
pub use windows::{
    AcerSensor, BoardFans, CpuFrequency, CpuFrequencySample, GlobalHotkey, HardwareWatch, Helper,
    LiveFrames, Nvapi, WindowsPlatform, add_to_system_path, beep, downloads_dir,
    remove_from_system_path, serve_helper, steam_launch, steam_root, steam_running_app,
    watch_hardware,
};
