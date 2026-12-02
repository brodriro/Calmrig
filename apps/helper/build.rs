//! Icono y nombre del ejecutable en Windows. El nombre es el que muestra el aviso de UAC.

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=../gui/src-tauri/icons/icon.ico");
    #[cfg(windows)]
    tauri_winres::WindowsResource::new()
        .set_icon("../gui/src-tauri/icons/icon.ico")
        .set("FileDescription", "Calmrig")
        .set("ProductName", "Calmrig")
        .compile()?;
    Ok(())
}
