//! Localiza Steam, parsea VDF/ACF y detecta el `appid` en ejecución.
//!
//! - [`locate`]: la carpeta de Steam del equipo (Windows, Linux y macOS).
//! - [`installed_apps`]: los juegos de todas las bibliotecas, leídos de
//!   `steamapps/libraryfolders.vdf` y de cada `steamapps/appmanifest_<appid>.acf`, sin las
//!   herramientas de Steam (Proton, Steam Linux Runtime).
//! - [`detect`]: el juego en marcha (`RunningAppID` o el proceso en primer plano) y
//!   [`game_processes`], sus procesos.
//!
//! El formato de estos archivos no está documentado por Valve: se leen solo las claves que se
//! usan (`path`, `appid`, `name`, `installdir`) y un archivo ilegible se informa sin abortar.

mod running;
mod vdf;

pub use running::{Source, detect, game_processes, running_app_id};

use calmrig_platform::Lang;
use std::path::{Path, PathBuf};

/// Error al leer Steam.
#[derive(Debug, thiserror::Error)]
pub enum SteamError {
    #[error("no se pudo leer {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {reason}")]
    Format { path: PathBuf, reason: String },
    #[cfg(windows)]
    #[error(transparent)]
    Platform(#[from] calmrig_platform::PlatformError),
}

impl SteamError {
    /// El mensaje en `lang`.
    pub fn message(&self, lang: Lang) -> String {
        match (lang, self) {
            #[cfg(windows)]
            (_, SteamError::Platform(e)) => e.message(lang),
            (Lang::Es, _) => self.to_string(),
            (Lang::En, SteamError::Io { path, source }) => {
                format!("could not read {}: {source}", path.display())
            }
            (Lang::En, SteamError::Format { .. }) => self.to_string(),
        }
    }
}

pub type Result<T> = std::result::Result<T, SteamError>;

/// Un juego instalado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub appid: u32,
    pub name: String,
    /// Carpeta del juego: `<biblioteca>/steamapps/common/<installdir>`.
    pub dir: PathBuf,
}

/// Juegos instalados y los manifiestos que no se pudieron leer.
#[derive(Debug, Default)]
pub struct Apps {
    pub apps: Vec<App>,
    pub errors: Vec<SteamError>,
}

/// Carpeta de Steam, o `None` si no está instalado (o en un SO aún sin soporte).
/// `CALMRIG_STEAM_DIR` la cambia (tests: una carpeta sin juegos no detecta ninguno).
pub fn locate() -> Result<Option<PathBuf>> {
    if let Some(dir) = std::env::var_os("CALMRIG_STEAM_DIR") {
        return Ok(Some(PathBuf::from(dir)));
    }
    #[cfg(windows)]
    return Ok(calmrig_platform::steam_root()?);
    // En Linux, buscarla no puede fallar: es la primera de sus rutas con `steamapps`.
    #[cfg(target_os = "linux")]
    return Ok(calmrig_platform::steam_root());
    #[cfg(target_os = "macos")]
    return Ok(std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .and_then(|home| macos_root(Path::new(&home))));
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    Ok(None)
}

/// Carpeta de Steam en macOS: `~/Library/Application Support/Steam`, si tiene `steamapps`.
///
/// Fuente (Valve, «Removing and Reinstalling Steam on a Mac»): la carpeta de Steam es
/// `Library/Application Support/Steam` dentro de la Biblioteca del usuario (Ir > Biblioteca con
/// Opción), y su `SteamApps` guarda las descargas de los juegos.
/// <https://help.steampowered.com/en/faqs/view/30EB-87BF-531F-512D>
///
/// Como en Linux, solo cuenta si tiene `steamapps`. El volumen de arranque de macOS no distingue
/// mayúsculas por defecto, así que `steamapps` y `SteamApps` son la misma carpeta.
#[cfg(any(target_os = "macos", test))]
fn macos_root(home: &Path) -> Option<PathBuf> {
    let dir = home
        .join("Library")
        .join("Application Support")
        .join("Steam");
    dir.join("steamapps").is_dir().then_some(dir)
}

/// Carpetas de las bibliotecas según `steamapps/libraryfolders.vdf`. Sin ese archivo, la
/// biblioteca es la propia carpeta de Steam.
pub fn libraries(root: &Path) -> Result<Vec<PathBuf>> {
    let path = root.join("steamapps").join("libraryfolders.vdf");
    match std::fs::read_to_string(&path) {
        Ok(text) => vdf::library_paths(&text).map_err(|reason| SteamError::Format { path, reason }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![root.to_path_buf()]),
        Err(source) => Err(SteamError::Io { path, source }),
    }
}

/// Juegos de todas las bibliotecas, ordenados por `appid`, sin las herramientas de Steam
/// (Proton y Steam Linux Runtime). Una biblioteca que ya no existe (un disco desconectado) no es un error.
pub fn installed_apps(root: &Path) -> Result<Apps> {
    let mut out = Apps::default();
    for library in libraries(root)? {
        let steamapps = library.join("steamapps");
        let entries = match std::fs::read_dir(&steamapps) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                out.errors.push(SteamError::Io {
                    path: steamapps,
                    source,
                });
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_manifest(&path) {
                continue;
            }
            match read_manifest(&path, &steamapps) {
                Ok(app) if is_tool(&app) => {}
                Ok(app) => out.apps.push(app),
                Err(e) => out.errors.push(e),
            }
        }
    }
    out.apps.sort_by_key(|a| a.appid);
    out.apps.dedup_by_key(|a| a.appid);
    Ok(out)
}

/// Icono del juego en la caché de Steam: `appcache/librarycache/<appid>/<40 hex>.jpg`, o `None` si
/// no hay exactamente uno.
///
/// Valve no documenta esta carpeta: vista en Steam para Windows, con un JPEG de 32×32.
pub fn icon(root: &Path, appid: u32) -> Option<PathBuf> {
    let dir = root
        .join("appcache")
        .join("librarycache")
        .join(appid.to_string());
    only_icon(std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()))
}

fn only_icon(files: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let mut icons = files.filter(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".jpg"))
            .is_some_and(|n| n.len() == 40 && n.bytes().all(|b| b.is_ascii_hexdigit()))
    });
    let first = icons.next()?;
    icons.next().is_none().then_some(first)
}

/// appids de Steam Linux Runtime 1.0 (scout), 2.0 (soldier), 3.0 (sniper) y 4.0, según el README
/// de Valve: <https://github.com/ValveSoftware/steam-runtime/blob/master/README.md>
const STEAM_LINUX_RUNTIME: [u32; 4] = [1070560, 1391110, 1628350, 4183110];

/// Una herramienta de Steam, no un juego: Steam Linux Runtime por su appid, o cualquier
/// herramienta de compatibilidad (Proton) porque trae `toolmanifest.vdf` en su carpeta.
///
/// Fuente de `toolmanifest.vdf` (proyecto steamrt de Valve; «Each compatibility tool has a tool
/// manifest, `toolmanifest.vdf`»):
/// <https://gitlab.steamos.cloud/steamrt/steam-runtime-tools/-/blob/main/docs/steam-compat-tool-interface.md>
///
/// No cubre los redistributables comunes: su appid solo tiene fuente de la comunidad.
fn is_tool(app: &App) -> bool {
    STEAM_LINUX_RUNTIME.contains(&app.appid) || app.dir.join("toolmanifest.vdf").is_file()
}

fn is_manifest(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"))
}

fn read_manifest(path: &Path, steamapps: &Path) -> Result<App> {
    let text = std::fs::read_to_string(path).map_err(|source| SteamError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let m = vdf::manifest(&text).map_err(|reason| SteamError::Format {
        path: path.to_path_buf(),
        reason,
    })?;
    Ok(App {
        appid: m.appid,
        name: m.name,
        dir: steamapps.join("common").join(m.installdir),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_the_only_hashed_jpg() {
        let pick = |names: &[&str]| only_icon(names.iter().map(PathBuf::from));
        let (a, b) = ("0f".repeat(20) + ".jpg", "1f".repeat(20) + ".jpg");
        let folder = "a".repeat(40);
        assert_eq!(
            pick(&["library_600x900.jpg", &folder, &a]),
            Some(a.clone().into())
        );
        assert_eq!(pick(&["library_600x900.jpg", &folder]), None);
        assert_eq!(pick(&[&a, &b]), None, "con dos no se sabe cuál es");
    }

    fn temp_steam(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("calmrig-steam-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("steamapps")).unwrap();
        root
    }

    fn manifest(appid: u32, name: &str, installdir: &str) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{installdir}\"\n}}\n"
        )
    }

    #[test]
    fn reads_every_library_and_skips_missing_ones() {
        let root = temp_steam("libs");
        let second = root.join("second");
        std::fs::create_dir_all(second.join("steamapps")).unwrap();
        let escaped = |p: &Path| p.display().to_string().replace('\\', "\\\\");
        std::fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"2\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
                escaped(&root),
                escaped(&second),
                escaped(&root.join("unplugged")),
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("steamapps/appmanifest_730.acf"),
            manifest(730, "Counter-Strike 2", "Counter-Strike Global Offensive"),
        )
        .unwrap();
        std::fs::write(
            second.join("steamapps/appmanifest_70.acf"),
            manifest(70, "Half-Life", "Half-Life"),
        )
        .unwrap();
        std::fs::write(second.join("steamapps/appmanifest_1.acf"), "roto").unwrap();
        std::fs::write(second.join("steamapps/otro.acf"), "no es un manifiesto").unwrap();

        let found = installed_apps(&root).unwrap();
        assert_eq!(
            found.apps,
            [
                App {
                    appid: 70,
                    name: "Half-Life".into(),
                    dir: second.join("steamapps").join("common").join("Half-Life"),
                },
                App {
                    appid: 730,
                    name: "Counter-Strike 2".into(),
                    dir: root
                        .join("steamapps")
                        .join("common")
                        .join("Counter-Strike Global Offensive"),
                },
            ]
        );
        assert_eq!(found.errors.len(), 1, "{:?}", found.errors);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn steam_tools_are_not_listed() {
        let root = temp_steam("tools");
        let steamapps = root.join("steamapps");
        for (appid, name, dir) in [
            (730, "Counter-Strike 2", "Counter-Strike Global Offensive"),
            (
                1628350,
                "Steam Linux Runtime 3.0 (sniper)",
                "SteamLinuxRuntime_sniper",
            ),
            (2805730, "Proton 9.0", "Proton 9.0"),
        ] {
            std::fs::write(
                steamapps.join(format!("appmanifest_{appid}.acf")),
                manifest(appid, name, dir),
            )
            .unwrap();
        }
        let proton = steamapps.join("common").join("Proton 9.0");
        std::fs::create_dir_all(&proton).unwrap();
        std::fs::write(proton.join("toolmanifest.vdf"), "\"manifest\" {}").unwrap();

        let found = installed_apps(&root).unwrap();
        let ids: Vec<u32> = found.apps.iter().map(|a| a.appid).collect();
        assert_eq!(ids, [730]);
        assert!(found.errors.is_empty(), "{:?}", found.errors);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn macos_root_is_in_the_user_library_and_needs_steamapps() {
        let home = std::env::temp_dir().join(format!("calmrig-steam-mac-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let steam = home
            .join("Library")
            .join("Application Support")
            .join("Steam");
        std::fs::create_dir_all(&steam).unwrap();
        // Sin `steamapps` no hay biblioteca que leer.
        assert_eq!(macos_root(&home), None);
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        assert_eq!(macos_root(&home), Some(steam));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn without_libraryfolders_the_root_is_the_library() {
        let root = temp_steam("nolibs");
        assert_eq!(libraries(&root).unwrap(), vec![root.clone()]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// En este equipo: lista lo que haya, o nada si Steam no está instalado.
    #[test]
    fn reads_this_machine() {
        match locate().unwrap() {
            Some(root) => {
                let found = installed_apps(&root).unwrap();
                for app in &found.apps {
                    println!("{} {} {}", app.appid, app.name, app.dir.display());
                }
                for e in &found.errors {
                    println!("error: {e}");
                }
            }
            None => println!("Steam no está instalado"),
        }
    }
}
