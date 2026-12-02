//! Paquete de reglas firmado y opcional (PLAN.md It4.2): `<datos>/rules-pack/rules-pack.toml`
//! más su firma de minisign `rules-pack.toml.minisig`, instalados a mano.
//!
//! Las reglas del paquete se aplican sobre las embebidas con [`merge`] y el resultado se valida
//! entero. Si falla la firma, la cabecera, la versión mínima o la validación, el paquete se
//! ignora entero y quedan las embebidas: un paquete roto nunca deja la app sin reglas.

use crate::{Problem, RulesError, embedded, merge, validate};
use framerush_core::Rule;
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use std::fmt;
use std::path::Path;

/// Carpeta del paquete dentro de la carpeta de datos.
pub const PACK_DIR: &str = "rules-pack";
/// El paquete; su firma es el mismo nombre con `.minisig`.
pub const PACK_FILE: &str = "rules-pack.toml";

/// Claves públicas de minisign que firman los paquetes: la actual y, al rotar, la siguiente.
/// Vacía hasta que se genere la clave de las releases: mientras, todo paquete se ignora.
const PACK_KEYS: &[&str] = &[];

/// Versión del formato que entiende esta versión de FrameRush.
const SCHEMA: u32 = 1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackFile {
    pack: Header,
    #[serde(default)]
    rule: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    schema: u32,
    version: u64,
    min_framerush: String,
}

/// Qué pasó con el paquete de reglas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackStatus {
    /// No hay paquete instalado.
    Absent,
    /// El paquete está firmado, es válido y sus reglas están aplicadas.
    Loaded { version: u64 },
    /// Hay un paquete pero se ignoró entero; las reglas son las embebidas.
    Ignored(PackError),
}

/// Por qué se ignoró el paquete.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackError {
    #[error("no se pudo leer {file}: {message}")]
    Io { file: String, message: String },
    #[error("esta versión de FrameRush no trae ninguna clave para verificar paquetes")]
    NoKey,
    #[error("la firma no es válida o no es de FrameRush")]
    BadSignature,
    #[error("{0}")]
    Parse(String),
    #[error("formato {found} desconocido (esta versión entiende el {SCHEMA})")]
    Schema { found: u32 },
    #[error("pide FrameRush {0} o posterior")]
    TooNew(String),
    #[error("reglas inválidas: {}", .0.iter().map(Problem::to_string).collect::<Vec<_>>().join("; "))]
    Invalid(Vec<Problem>),
}

impl fmt::Display for PackStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackStatus::Absent => write!(f, "sin paquete de reglas"),
            PackStatus::Loaded { version } => write!(f, "paquete de reglas {version} aplicado"),
            PackStatus::Ignored(e) => write!(f, "paquete de reglas ignorado: {e}"),
        }
    }
}

/// Reglas embebidas más el paquete de `data_dir/rules-pack`, si lo hay y es válido. Solo falla
/// si las embebidas no son válidas; un problema del paquete va en [`PackStatus::Ignored`].
pub fn installed(data_dir: Option<&Path>) -> Result<(Vec<Rule>, PackStatus), RulesError> {
    let base = embedded()?;
    let Some(dir) = data_dir.map(|d| d.join(PACK_DIR)) else {
        return Ok((base, PackStatus::Absent));
    };
    let file = dir.join(PACK_FILE);
    let text = match std::fs::read(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((base, PackStatus::Absent));
        }
        Err(e) => return Ok((base, PackStatus::Ignored(io_error(&file, &e)))),
    };
    let sig_file = dir.join(format!("{PACK_FILE}.minisig"));
    let pack = std::fs::read_to_string(&sig_file)
        .map_err(|e| io_error(&sig_file, &e))
        .and_then(|sig| open(&text, &sig, PACK_KEYS, env!("CARGO_PKG_VERSION")));
    Ok(apply(base, pack))
}

fn io_error(file: &Path, e: &std::io::Error) -> PackError {
    PackError::Io {
        file: file.display().to_string(),
        message: e.to_string(),
    }
}

/// Las embebidas con el paquete encima, o solo las embebidas si el paquete no vale.
fn apply(base: Vec<Rule>, pack: Result<(u64, Vec<Rule>), PackError>) -> (Vec<Rule>, PackStatus) {
    match pack {
        Ok((version, rules)) => {
            let merged = merge(base.clone(), rules);
            match validate(&merged) {
                Ok(()) => (merged, PackStatus::Loaded { version }),
                Err(RulesError::Invalid(p)) => (base, PackStatus::Ignored(PackError::Invalid(p))),
                Err(e) => (base, PackStatus::Ignored(PackError::Parse(e.to_string()))),
            }
        }
        Err(e) => (base, PackStatus::Ignored(e)),
    }
}

/// Verifica la firma con alguna de `keys` y lee el paquete: `(version, reglas)`. Solo acepta
/// firmas con prehash (las de minisign ≥ 0.10 por defecto), no las antiguas.
fn open(
    text: &[u8],
    sig: &str,
    keys: &[&str],
    framerush: &str,
) -> Result<(u64, Vec<Rule>), PackError> {
    if keys.is_empty() {
        return Err(PackError::NoKey);
    }
    let sig = Signature::decode(sig).map_err(|_| PackError::BadSignature)?;
    let signed = keys
        .iter()
        .any(|k| PublicKey::from_base64(k).is_ok_and(|pk| pk.verify(text, &sig, false).is_ok()));
    if !signed {
        return Err(PackError::BadSignature);
    }
    let text = std::str::from_utf8(text).map_err(|e| PackError::Parse(e.to_string()))?;
    let file: PackFile = toml::from_str(text).map_err(|e| PackError::Parse(e.to_string()))?;
    if file.pack.schema != SCHEMA {
        return Err(PackError::Schema {
            found: file.pack.schema,
        });
    }
    let needed = semver(&file.pack.min_framerush).ok_or_else(|| {
        PackError::Parse(format!("min_framerush = {:?}", file.pack.min_framerush))
    })?;
    if semver(framerush).is_none_or(|have| have < needed) {
        return Err(PackError::TooNew(file.pack.min_framerush));
    }
    Ok((file.pack.version, file.rule))
}

/// `X.Y.Z` (sin sufijo de pre-release) como tupla comparable.
fn semver(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            (
                include_bytes!(concat!("../tests/fixtures/rules-pack/", $name)).as_slice(),
                include_str!(concat!("../tests/fixtures/rules-pack/", $name, ".minisig")),
            )
        };
    }

    /// Clave de prueba de `tests/fixtures/rules-pack/test.pub`; solo firma esos archivos.
    const TEST_KEY: &str = "RWQBAgMEBQYHCPxuP9fTuWhVmg7NMFyI19GW9Zbfmv0aABd2Bw7jKRSd";
    /// Otra clave, que no firma los fixtures.
    const OTHER_KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";

    fn open_test(text: &[u8], sig: &str) -> Result<(u64, Vec<Rule>), PackError> {
        open(text, sig, &[TEST_KEY], "0.1.0")
    }

    #[test]
    fn a_signed_pack_overrides_and_adds_rules() {
        let (text, sig) = fixture!("good.toml");
        let base = embedded().unwrap();
        let (rules, status) = apply(base.clone(), open_test(text, sig));
        assert_eq!(status, PackStatus::Loaded { version: 3 });
        assert_eq!(rules.len(), base.len() + 1);
        let onedrive = rules.iter().find(|r| r.id == "onedrive").unwrap();
        assert_eq!(onedrive.description, "OneDrive, desde el paquete.");
        assert!(rules.iter().any(|r| r.id == "pack-only"));
    }

    #[test]
    fn a_tampered_pack_is_ignored() {
        let (text, sig) = fixture!("good.toml");
        let mut tampered = text.to_vec();
        if let Some(b) = tampered.iter_mut().find(|b| **b == b'3') {
            *b = b'9';
        }
        assert_eq!(open_test(&tampered, sig), Err(PackError::BadSignature));
    }

    #[test]
    fn another_key_or_no_key_is_rejected() {
        let (text, sig) = fixture!("good.toml");
        assert_eq!(
            open(text, sig, &[OTHER_KEY], "0.1.0"),
            Err(PackError::BadSignature)
        );
        assert_eq!(open(text, sig, &[], "0.1.0"), Err(PackError::NoKey));
        assert!(open(text, sig, &[OTHER_KEY, TEST_KEY], "0.1.0").is_ok());
    }

    #[test]
    fn a_signature_of_another_file_is_rejected() {
        let (text, _) = fixture!("good.toml");
        let (_, other_sig) = fixture!("schema2.toml");
        assert_eq!(open_test(text, other_sig), Err(PackError::BadSignature));
        assert_eq!(
            open_test(text, "no es una firma"),
            Err(PackError::BadSignature)
        );
    }

    #[test]
    fn header_checks() {
        let (text, sig) = fixture!("schema2.toml");
        assert_eq!(open_test(text, sig), Err(PackError::Schema { found: 2 }));
        let (text, sig) = fixture!("too-new.toml");
        assert_eq!(
            open_test(text, sig),
            Err(PackError::TooNew("99.0.0".into()))
        );
        assert!(open(text, sig, &[TEST_KEY], "99.0.0").is_ok());
    }

    #[test]
    fn a_pack_cannot_touch_protected_processes() {
        let (text, sig) = fixture!("protected.toml");
        let base = embedded().unwrap();
        let (rules, status) = apply(base.clone(), open_test(text, sig));
        assert!(
            matches!(status, PackStatus::Ignored(PackError::Invalid(_))),
            "{status:?}"
        );
        assert_eq!(rules, base);
    }

    #[test]
    fn no_pack_or_no_data_dir_means_embedded_rules() {
        let (rules, status) = installed(None).unwrap();
        assert_eq!((rules, status), (embedded().unwrap(), PackStatus::Absent));
        let dir = std::env::temp_dir().join(format!("framerush-no-pack-{}", std::process::id()));
        assert_eq!(installed(Some(&dir)).unwrap().1, PackStatus::Absent);
    }

    #[test]
    fn the_release_build_ignores_packs_until_it_has_a_key() {
        let dir = std::env::temp_dir().join(format!("framerush-pack-{}", std::process::id()));
        let pack = dir.join(PACK_DIR);
        std::fs::create_dir_all(&pack).unwrap();
        let (text, sig) = fixture!("good.toml");
        std::fs::write(pack.join(PACK_FILE), text).unwrap();
        std::fs::write(pack.join(format!("{PACK_FILE}.minisig")), sig).unwrap();
        let (rules, status) = installed(Some(&dir)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(rules, embedded().unwrap());
        let expected = if PACK_KEYS.is_empty() {
            PackError::NoKey
        } else {
            PackError::BadSignature
        };
        assert_eq!(status, PackStatus::Ignored(expected));
    }

    #[test]
    fn semver_parses_plain_versions_only() {
        assert_eq!(semver("0.1.0"), Some((0, 1, 0)));
        assert_eq!(semver("1.2.3-beta.1"), Some((1, 2, 3)));
        assert!(semver("1.2").is_none() && semver("1.2.3.4").is_none() && semver("x").is_none());
        assert!(semver("0.10.0") > semver("0.9.9"));
    }
}
