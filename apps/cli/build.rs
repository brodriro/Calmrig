//! Icono y nombre del ejecutable en Windows. El nombre es la descripción del archivo en Windows.

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=../gui/src-tauri/icons/icon.ico");
    #[cfg(windows)]
    tauri_winres::WindowsResource::new()
        .set_icon("../gui/src-tauri/icons/icon.ico")
        .set("FileDescription", "Calmrig (línea de comandos)")
        .set("ProductName", "Calmrig")
        .compile()?;
    Ok(())
}
