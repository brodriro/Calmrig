//! Inventario, pantallas y energía de [`MacosPlatform`] para el `DeviceProfile` (R8).

use super::{MacosPlatform, display, inventory};
use crate::{
    Battery, Cpu, CustomPlanOptions, Display, DisplayControl, Gpu, Inventory, PlatformError,
    PowerControl, PowerPlan, Result,
};

impl Inventory for MacosPlatform {
    fn cpu(&self) -> Result<Option<Cpu>> {
        Ok(inventory::cpu())
    }

    fn gpus(&self) -> Result<Vec<Gpu>> {
        Ok(inventory::gpus())
    }

    fn battery(&self) -> Result<Option<Battery>> {
        Ok(inventory::battery())
    }

    fn os_build(&self) -> Result<Option<String>> {
        Ok(inventory::os_version())
    }

    fn manufacturer(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn laptop(&self) -> Result<Option<bool>> {
        Ok(inventory::laptop())
    }

    fn total_memory(&self) -> Result<Option<u64>> {
        Ok(inventory::total_memory())
    }

    fn vbs_running(&self) -> Result<Option<bool>> {
        Ok(None)
    }

    fn hvci_running(&self) -> Result<Option<bool>> {
        Ok(None)
    }

    fn hello_ess_enabled(&self) -> Result<Option<bool>> {
        Ok(None)
    }

    fn installed_apps(&self) -> Result<Vec<String>> {
        Ok(vec![])
    }

    fn hags_supported(&self) -> Result<Option<bool>> {
        Ok(None)
    }

    fn hypervisor_features(&self) -> Result<Vec<String>> {
        Ok(vec![])
    }

    fn antivirus(&self) -> Result<Vec<String>> {
        Ok(vec![])
    }

    fn defender_active(&self) -> Result<Option<bool>> {
        Ok(None)
    }
}

impl DisplayControl for MacosPlatform {
    fn displays(&self) -> Result<Vec<Display>> {
        display::displays()
    }

    fn set_refresh_rate(&self, id: &str, hz: u32) -> Result<()> {
        display::set_refresh_rate(id, hz)
    }
}

/// macOS no tiene planes de energía como Windows ni perfiles como power-profiles-daemon: la
/// lista está vacía y el ajuste no se muestra (P15). El modo de bajo consumo aún no está.
impl PowerControl for MacosPlatform {
    fn power_plans(&self) -> Result<Vec<PowerPlan>> {
        Ok(vec![])
    }

    fn active_power_plan(&self) -> Result<PowerPlan> {
        Err(PlatformError::Unsupported("planes de energía"))
    }

    fn set_active_power_plan(&self, _id: &str) -> Result<()> {
        Err(PlatformError::Unsupported("planes de energía"))
    }

    fn create_custom_power_plan(
        &self,
        _: &str,
        _: &str,
        _: CustomPlanOptions,
    ) -> Result<PowerPlan> {
        Err(PlatformError::Unsupported("plan de energía propio"))
    }

    fn delete_power_plan(&self, _id: &str) -> Result<()> {
        Err(PlatformError::Unsupported("plan de energía propio"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// En este equipo: lo que se lee (informativo; un runner sin monitor puede no tener
    /// ninguno).
    #[test]
    fn reads_this_machine() {
        let m = MacosPlatform::new();
        let cpu = m.cpu().unwrap().expect("hw.logicalcpu siempre existe");
        assert!(cpu.logical_cpus > 0);
        println!("CPU: {cpu:?}");
        assert!(m.total_memory().unwrap().is_some_and(|b| b > 0));
        assert!(m.os_build().unwrap().is_some());
        println!("GPU: {:?}", m.gpus().unwrap());
        println!("batería: {:?}", m.battery().unwrap());
        // Un runner sin sesión gráfica puede no dar monitores: se informa, no falla.
        let displays = m.displays().unwrap_or_else(|e| {
            println!("sin monitores: {e}");
            vec![]
        });
        for d in displays {
            assert!(d.modes.contains(&d.current));
            println!(
                "{}: {}x{} @ {} Hz ({} modos, principal: {})",
                d.id,
                d.current.width,
                d.current.height,
                d.current.hz,
                d.modes.len(),
                d.primary
            );
        }
        assert!(m.power_plans().unwrap().is_empty());
    }

    /// Volver a poner la frecuencia actual no cambia nada; una que no existe o una pantalla
    /// que no existe dan error, como en Windows y en el mock.
    #[test]
    fn setting_the_current_rate_works_and_unknown_rates_are_refused() {
        let m = MacosPlatform::new();
        for d in m.displays().unwrap_or_default() {
            m.set_refresh_rate(&d.id, d.current.hz).unwrap();
            assert!(m.set_refresh_rate(&d.id, 1).is_err());
        }
        assert!(m.set_refresh_rate("no-existe", 60).is_err());
        assert!(m.set_refresh_rate(&u32::MAX.to_string(), 60).is_err());
    }
}
