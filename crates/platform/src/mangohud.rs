//! Lectura de los logs CSV de MangoHud (PLAN.md It3.1, captura de fotogramas en Linux). Es código
//! puro sobre texto: se compila en Linux y en los tests de cualquier SO.
//!
//! Fuentes (repo oficial, <https://github.com/flightlessmango/MangoHud>, rama `master`, leído el
//! 2026-11-29):
//! - README.md: `output_folder` «Set location of the output files (Required for logging)»;
//!   `autostart_log=` «Starts the log after X seconds from mangohud init»; `log_interval` «Default
//!   is `0`»; `MANGOHUD_CONFIG` separa las opciones con comas y una coma dentro de un valor se
//!   escapa con barra invertida; `MANGOHUD_CONFIGFILE=/path/to/config`; la configuración global
//!   en `~/.config/MangoHud/MangoHud.conf`; al activar el registro se crea un archivo «with the
//!   game name plus a date & timestamp in your `output_folder`». El README **no** describe las
//!   columnas del CSV.
//! - data/MangoHud.conf (ejemplo de configuración): líneas `clave=valor`, comentarios con `#`
//!   (p. ej. `# output_folder=/home/<USERNAME>/mangologs`, `# log_interval=0`).
//! - src/logging.cpp: el formato del CSV, que el README no da. Una línea de cabecera del sistema
//!   (`os,cpu,gpu,ram,kernel,driver,cpuscheduler`) y la de sus valores; con `log_versioning`,
//!   antes van `v1`, la versión y separadores (`SYSTEM INFO`, `FRAME METRICS`). Después, la
//!   cabecera de columnas `fps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,
//!   gpu_core_clock,gpu_mem_clock,gpu_vram_used,gpu_power,ram_used,swap_used,process_rss,cpu_mhz,
//!   elapsed` y una fila por llamada a `try_log()`; `elapsed` son nanosegundos desde el inicio
//!   del registro. El archivo es `output_folder + "/" + programa + "_" + %Y-%m-%d_%H-%M-%S.csv`
//!   y el resumen, `…_summary.csv`. Si `output_folder` está vacío se usa `$HOME`.
//! - src/overlay.cpp: `frametime = frametime_ms` con `frametime_ms = frametime_ns / 1000000.f`
//!   (milisegundos), y `try_log()` se llama en cada fotograma solo si `log_interval == 0`; con
//!   otro valor, un hilo escribe una fila cada `log_interval` ms (se muestrea, no son todos los
//!   fotogramas).
//!
//! Las columnas se buscan por nombre en la cabecera, no por posición. `cpu_load` y `gpu_load`
//! son cargas en %, no tiempos ocupados: `cpu_busy_ms` y `gpu_busy_ms` quedan en `None`.

use crate::{FrameSample, PlatformError, Result};

/// Fotogramas de un log de MangoHud.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Log {
    pub frames: Vec<FrameSample>,
    /// Ms entre la primera y la última fila según la columna `elapsed`, si la hay.
    pub span_ms: Option<f64>,
}

/// Lee los fotogramas de `text`, el contenido (o un trozo con su cabecera) de un log CSV de
/// MangoHud. Las líneas anteriores a la cabecera de columnas y las vacías se saltan; una fila
/// con otro número de campos (cortada a medio escribir) o con un `frametime` que no es un
/// número positivo, también. Sin cabecera con `frametime` es un error: no es un log de MangoHud.
pub(crate) fn parse_log(text: &str) -> Result<Log> {
    let mut lines = text.lines().map(|line| line.trim_end_matches('\r'));
    let (header, frametime) = lines
        .by_ref()
        .map(|line| line.split(',').map(str::trim).collect::<Vec<_>>())
        .find_map(|fields| {
            let i = fields.iter().position(|field| *field == "frametime")?;
            Some((fields, i))
        })
        .ok_or_else(|| {
            PlatformError::Os(
                "el log de MangoHud no tiene la cabecera de columnas `frametime`".into(),
            )
        })?;
    let elapsed = header.iter().position(|field| *field == "elapsed");
    let mut frames = Vec::new();
    let (mut first_ns, mut last_ns) = (None, None);
    for line in lines {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        if fields.len() != header.len() {
            continue;
        }
        let Some(ms) = fields[frametime]
            .parse::<f64>()
            .ok()
            .filter(|ms| ms.is_finite() && *ms > 0.0)
        else {
            continue;
        };
        frames.push(FrameSample::frametime(ms));
        if let Some(ns) = elapsed.and_then(|i| fields[i].parse::<u64>().ok()) {
            first_ns.get_or_insert(ns);
            last_ns = Some(ns);
        }
    }
    let span_ms = match (first_ns, last_ns) {
        (Some(first), Some(last)) if last >= first => Some((last - first) as f64 / 1_000_000.0),
        _ => None,
    };
    Ok(Log { frames, span_ms })
}

/// `true` si las filas no cubren el tiempo que pasó (con `log_interval` distinto de 0 MangoHud
/// escribe una fila cada tanto, no una por fotograma): la suma de los frametimes tras la primera
/// fila queda por debajo de la mitad de lo que avanzó `elapsed`. Sin `elapsed` no se sabe y es
/// `false`.
pub(crate) fn looks_sampled(log: &Log) -> bool {
    let Some(span) = log.span_ms.filter(|span| *span > 0.0) else {
        return false;
    };
    let covered: f64 = log.frames.iter().skip(1).map(|f| f.frametime_ms).sum();
    covered < span / 2.0
}

/// Valores de `key` en un archivo de configuración de MangoHud (`clave=valor`, `#` comenta), en
/// el orden en que aparecen.
pub(crate) fn config_file_values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| value_of(line, key))
        .collect()
}

/// Valores de `key` en el valor de `MANGOHUD_CONFIG`: opciones separadas por comas, con `\,`
/// para una coma dentro de un valor.
pub(crate) fn env_config_values(config: &str, key: &str) -> Vec<String> {
    let mut options = vec![String::new()];
    let mut chars = config.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(',') => push_char(&mut options, ','),
                Some(other) => {
                    push_char(&mut options, '\\');
                    push_char(&mut options, other);
                }
                None => push_char(&mut options, '\\'),
            },
            ',' => options.push(String::new()),
            _ => push_char(&mut options, c),
        }
    }
    options
        .iter()
        .filter_map(|option| value_of(option.trim(), key))
        .collect()
}

fn push_char(options: &mut [String], c: char) {
    if let Some(last) = options.last_mut() {
        last.push(c);
    }
}

/// Valor de `key=valor` si la opción es esa clave y el valor no está vacío.
fn value_of(option: &str, key: &str) -> Option<String> {
    let (name, value) = option.split_once('=')?;
    let value = value.trim();
    (name.trim() == key && !value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cabecera de columnas de src/logging.cpp.
    const COLUMNS: &str = "fps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,\
        gpu_core_clock,gpu_mem_clock,gpu_vram_used,gpu_power,ram_used,swap_used,process_rss,\
        cpu_mhz,elapsed";

    fn row(fps: f64, frametime: &str, elapsed_ns: u64) -> String {
        format!("{fps},{frametime},35,40,98,61,70,1800,7000,4.2,180,9.1,0,2.3,4200,{elapsed_ns}")
    }

    fn log(rows: &[String]) -> String {
        let mut text = String::from(
            "os,cpu,gpu,ram,kernel,driver,cpuscheduler\n\
             Arch Linux,AMD Ryzen 7 5800X,NVIDIA GeForce RTX 3070,32 GB,6.12.1,560.35,\n",
        );
        text.push_str(COLUMNS);
        text.push('\n');
        for r in rows {
            text.push_str(r);
            text.push('\n');
        }
        text
    }

    fn frametimes(log: &Log) -> Vec<f64> {
        log.frames.iter().map(|f| f.frametime_ms).collect()
    }

    #[test]
    fn reads_the_frametime_of_each_row_and_leaves_busy_unknown() {
        let text = log(&[
            row(144.0, "6.94", 6_940_000),
            row(125.0, "8.0", 14_940_000),
            row(160.0, "6.25", 21_190_000),
        ]);
        let parsed = parse_log(&text).unwrap();
        assert_eq!(frametimes(&parsed), [6.94, 8.0, 6.25]);
        assert!(
            parsed
                .frames
                .iter()
                .all(|f| f.cpu_busy_ms.is_none() && f.gpu_busy_ms.is_none())
        );
        assert_eq!(parsed.span_ms, Some(14.25));
        assert!(!looks_sampled(&parsed));
    }

    #[test]
    fn skips_the_versioning_preamble() {
        let text = format!(
            "v1\n0.7.2\n---------------------SYSTEM INFO---------------------\n\
             os,cpu,gpu,ram,kernel,driver,cpuscheduler\nFedora,cpu,gpu,16 GB,6.11,mesa,\n\
             --------------------FRAME METRICS--------------------\n{COLUMNS}\n{}\n",
            row(100.0, "10", 10_000_000)
        );
        assert_eq!(frametimes(&parse_log(&text).unwrap()), [10.0]);
    }

    #[test]
    fn finds_the_columns_by_name() {
        let text = "elapsed,frametime\n5000000,5\n15000000,10\n";
        let parsed = parse_log(text).unwrap();
        assert_eq!(frametimes(&parsed), [5.0, 10.0]);
        assert_eq!(parsed.span_ms, Some(10.0));
    }

    #[test]
    fn skips_empty_lines_and_crlf() {
        let text =
            log(&[row(100.0, "10", 1), String::new(), row(50.0, "20", 2)]).replace('\n', "\r\n");
        assert_eq!(frametimes(&parse_log(&text).unwrap()), [10.0, 20.0]);
    }

    #[test]
    fn skips_rows_that_are_not_numbers_or_were_cut() {
        let text = log(&[
            row(100.0, "abc", 1),
            row(100.0, "", 2),
            row(100.0, "-3", 3),
            row(100.0, "0", 4),
            row(100.0, "NaN", 5),
            row(100.0, "inf", 6),
            row(100.0, "10", 7),
            // La última fila a medio escribir.
            "100,12.5,35".to_owned(),
        ]);
        assert_eq!(frametimes(&parse_log(&text).unwrap()), [10.0]);
    }

    #[test]
    fn a_log_without_rows_has_no_frames() {
        let parsed = parse_log(&log(&[])).unwrap();
        assert!(parsed.frames.is_empty());
        assert_eq!(parsed.span_ms, None);
    }

    #[test]
    fn without_the_column_header_it_is_not_a_mangohud_log() {
        assert!(parse_log("").is_err());
        assert!(parse_log("os,cpu,gpu\nLinux,x,y\n").is_err());
        // `frametime` tiene que ser un campo, no parte de uno.
        assert!(parse_log("fps,frametime_ms\n60,16\n").is_err());
    }

    #[test]
    fn rows_every_log_interval_look_sampled() {
        // Una fila cada 100 ms a ~144 FPS: los frametimes suman ~14 ms de 200 ms.
        let text = log(&[
            row(144.0, "6.9", 0),
            row(144.0, "7.0", 100_000_000),
            row(144.0, "6.9", 200_000_000),
        ]);
        assert!(looks_sampled(&parse_log(&text).unwrap()));
        // Sin `elapsed` no se puede saber.
        let no_elapsed = parse_log("frametime\n7\n7\n").unwrap();
        assert!(!looks_sampled(&no_elapsed));
    }

    #[test]
    fn reads_values_from_a_config_file() {
        let text = "### Set location of the output files (required for logging)\n\
                    # output_folder=/home/<USERNAME>/mangologs\n\
                    output_folder = /home/ana/mangologs \n\
                    log_versioning\n\
                    output_folder=\n\
                    output_folder=/datos/logs\n";
        assert_eq!(
            config_file_values(text, "output_folder"),
            ["/home/ana/mangologs", "/datos/logs"]
        );
        assert!(config_file_values(text, "log_interval").is_empty());
    }

    #[test]
    fn reads_values_from_mangohud_config() {
        let config = r"read_cfg,output_folder=/home/ana/logs\,juegos,autostart_log=1";
        assert_eq!(
            env_config_values(config, "output_folder"),
            ["/home/ana/logs,juegos"]
        );
        assert_eq!(env_config_values(config, "autostart_log"), ["1"]);
        assert!(env_config_values(config, "read_cfg").is_empty());
        assert!(env_config_values("", "output_folder").is_empty());
    }
}
