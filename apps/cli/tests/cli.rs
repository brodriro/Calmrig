//! Tests de integración de la CLI: nunca aplican cambios al sistema.

use std::process::Command;

fn framerush(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_framerush"))
        // Sin juegos de Steam: el juego abierto en el equipo no cambia el resultado.
        .env(
            "FRAMERUSH_STEAM_DIR",
            std::env::temp_dir().join("framerush-cli-no-steam"),
        )
        .args(args)
        .output()
        .expect("se puede lanzar el binario");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn plan_is_a_dry_run_for_every_level() {
    for level in ["normal", "agresivo", "extremo"] {
        let (ok, stdout) = framerush(&["plan", "--level", level]);
        assert!(ok, "{level}");
        assert!(
            stdout.contains(&format!("nivel {level} (dry-run")),
            "{stdout}"
        );
    }
}

#[test]
fn unknown_level_is_rejected() {
    let (ok, _) = framerush(&["plan", "--level", "turbo"]);
    assert!(!ok);
}

#[test]
fn scan_lists_processes() {
    let (ok, stdout) = framerush(&["scan"]);
    assert!(ok);
    assert!(stdout.trim_end().ends_with("procesos"));
}

/// Lanza la CLI con un journal en una carpeta temporal propia del test.
fn framerush_in(dir: &std::path::Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_framerush"))
        .env("FRAMERUSH_DATA_DIR", dir)
        // Sin juegos de Steam: el juego abierto en el equipo no cambia el resultado.
        .env("FRAMERUSH_STEAM_DIR", dir)
        .args(args)
        .output()
        .expect("se puede lanzar el binario");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("framerush-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Memoria: desde Agresivo, con candado sin --admin y fuera de Normal.
#[cfg(windows)]
#[test]
fn memory_ops_need_agresivo_and_admin() {
    let dir = temp_dir("memory");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "normal"]);
    assert!(ok);
    assert!(!stdout.contains("memory-trim"), "{stdout}");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "agresivo"]);
    assert!(ok);
    assert!(stdout.contains("[ ] memory-trim"), "{stdout}");
    assert!(stdout.contains("requiere admin"), "{stdout}");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "agresivo", "--admin"]);
    assert!(ok);
    assert!(stdout.contains("[x] memory-trim"), "{stdout}");
    assert!(stdout.contains("[x] standby-purge"), "{stdout}");
    let (ok, _) = framerush_in(
        &dir,
        &["apply", "--level", "agresivo", "--include", "standby-purge"],
    );
    assert!(!ok, "con candado no se puede incluir");
    assert!(!dir.join("session.json").exists());
}

#[test]
fn affinity_needs_a_game_and_a_valid_list() {
    let dir = temp_dir("affinity");
    let (ok, _) = framerush_in(&dir, &["plan", "--affinity", "2-3"]);
    assert!(!ok, "sin --game");
    let pid = std::process::id().to_string();
    let (ok, _) = framerush_in(&dir, &["plan", "--game", &pid, "--affinity", "3-1"]);
    assert!(!ok, "rango al revés");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--game", &pid, "--affinity", "auto"]);
    if cfg!(any(windows, target_os = "linux")) {
        // Con la topología detectada (CPU Sets en Windows, sysfs en Linux), `auto` sale de ella.
        assert!(
            ok || stdout.contains("anticheat"),
            "auto con topología: {stdout}"
        );
    } else {
        // macOS no fija la afinidad (`Capabilities::affinity`): se rechaza siempre.
        assert!(!ok, "sin afinidad en este SO: {stdout}");
        let (ok, _) = framerush_in(&dir, &["plan", "--game", &pid, "--affinity", "0,2-3,2"]);
        assert!(!ok, "sin afinidad en este SO");
        return;
    }
    let (ok, stdout) = framerush_in(&dir, &["plan", "--game", &pid, "--affinity", "0,2-3,2"]);
    if stdout.contains("anticheat") {
        return;
    }
    assert!(ok, "{stdout}");
    assert!(stdout.contains("[x] cpu-affinity"), "{stdout}");
    assert!(stdout.contains("CPU 0,2,3"), "{stdout}");
    assert!(!dir.join("session.json").exists());
}

#[test]
fn status_without_a_session() {
    let dir = temp_dir("status");
    let (ok, stdout) = framerush_in(&dir, &["status"]);
    assert!(ok);
    assert!(stdout.contains("no hay sesión abierta"), "{stdout}");
    let (ok, stdout) = framerush_in(&dir, &["status", "--json"]);
    assert!(ok);
    assert!(stdout.contains("\"session\": []"), "{stdout}");
    assert!(!dir.join("session.json").exists());
}

#[test]
fn apply_without_yes_changes_nothing() {
    let dir = temp_dir("apply");
    let (ok, stdout) = framerush_in(&dir, &["apply", "--level", "extremo"]);
    assert!(ok);
    assert!(stdout.contains("no se aplica sin --yes"), "{stdout}");
    assert!(!dir.join("session.json").exists());
}

#[test]
fn unknown_rule_in_include_is_rejected() {
    let dir = temp_dir("include");
    let (ok, _) = framerush_in(&dir, &["apply", "--include", "no-existe"]);
    assert!(!ok);
}

#[cfg(windows)]
#[test]
fn revert_without_session_does_nothing() {
    let dir = temp_dir("revert");
    for cmd in ["revert", "undo"] {
        let (ok, stdout) = framerush_in(&dir, &[cmd]);
        assert!(ok, "{cmd}");
        assert!(stdout.contains("No había nada que hacer"), "{stdout}");
    }
}

#[test]
fn apply_shows_the_game_without_touching_it() {
    let dir = temp_dir("game");
    let pid = std::process::id().to_string();
    let (ok, stdout) = framerush_in(&dir, &["apply", "--game", &pid]);
    assert!(ok);
    assert!(
        stdout.contains(&format!("(pid {pid}) → prioridad Alta")),
        "{stdout}"
    );
    assert!(!dir.join("session.json").exists());
}

#[test]
fn realtime_needs_a_second_confirmation() {
    let dir = temp_dir("realtime");
    let pid = std::process::id().to_string();
    let (ok, _) = framerush_in(
        &dir,
        &["apply", "--game", &pid, "--game-priority", "realtime"],
    );
    assert!(!ok);
}

#[test]
fn unknown_game_is_rejected() {
    let dir = temp_dir("nogame");
    let (ok, _) = framerush_in(&dir, &["plan", "--game", "no-existe-framerush.exe"]);
    assert!(!ok);
}

/// Un `ping` copiado como `EasyAntiCheat.exe`: un anticheat falso, propio del test.
#[cfg(windows)]
#[test]
fn a_running_anticheat_is_reported() {
    let dir = temp_dir("anticheat");
    let fake = dir.join("EasyAntiCheat.exe");
    let windir = std::env::var_os("SystemRoot").expect("Windows define SystemRoot");
    std::fs::copy(
        std::path::Path::new(&windir).join(r"System32\PING.EXE"),
        &fake,
    )
    .unwrap();
    let mut child = Command::new(&fake)
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let (ok, stdout) = framerush_in(&dir, &["plan"]);
    let _ = child.kill();
    let _ = child.wait();
    assert!(ok);
    assert!(
        stdout.contains("Anticheat en ejecución: EasyAntiCheat.exe"),
        "{stdout}"
    );
}

#[cfg(windows)]
#[test]
fn tweaks_are_listed_and_can_be_excluded() {
    let dir = temp_dir("tweaks");
    let (ok, stdout) = framerush_in(&dir, &["apply", "--exclude", "game-dvr-off"]);
    assert!(ok);
    assert!(stdout.contains("[ ] game-dvr-off"), "{stdout}");
    assert!(stdout.contains("[x] windows-game-mode"), "{stdout}");
    assert!(!dir.join("session.json").exists());
}

/// Sin `--admin`, la directiva de Game DVR sale con candado y no se puede marcar (P14).
#[cfg(windows)]
#[test]
fn admin_tweaks_are_locked_without_admin() {
    let dir = temp_dir("admin-tweaks");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "agresivo"]);
    assert!(ok);
    assert!(
        stdout.contains("[ ] game-dvr-off-policy") && stdout.contains("requiere admin"),
        "{stdout}"
    );
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "agresivo", "--admin"]);
    assert!(ok);
    assert!(stdout.contains("[x] game-dvr-off-policy"), "{stdout}");
    let args = [
        "apply",
        "--level",
        "agresivo",
        "--include",
        "game-dvr-off-policy",
    ];
    let (ok, _) = framerush_in(&dir, &args);
    assert!(!ok);
    assert!(!dir.join("session.json").exists());
}

/// P1: la prioridad persistente sale desde Agresivo, con candado sin `--admin`, nunca con
/// prioridad Normal y se desmarca con `--exclude`.
#[cfg(windows)]
#[test]
fn persistent_priority_follows_level_admin_and_priority() {
    let dir = temp_dir("persistent-priority");
    let pid = std::process::id().to_string();
    let game = ["--game", pid.as_str()];
    let run = |extra: &[&str]| {
        let args = [&["plan"][..], &game, extra].concat();
        let (ok, stdout) = framerush_in(&dir, &args);
        assert!(ok, "{stdout}");
        stdout
    };
    assert!(!run(&["--level", "normal", "--admin"]).contains("game-priority-persistent"));
    let locked = run(&["--level", "agresivo"]);
    assert!(locked.contains("[ ] game-priority-persistent"), "{locked}");
    assert!(locked.contains("requiere admin"), "{locked}");
    let on = run(&["--level", "agresivo", "--admin"]);
    assert!(on.contains("[x] game-priority-persistent"), "{on}");
    let normal = run(&["--level", "extremo", "--admin", "--game-priority", "normal"]);
    assert!(!normal.contains("game-priority-persistent"), "{normal}");

    let args = ["apply", "--level", "agresivo", "--admin", "--game", &pid];
    let args = [&args[..], &["--exclude", "game-priority-persistent"]].concat();
    let (ok, stdout) = framerush_in(&dir, &args);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("[ ] game-priority-persistent"), "{stdout}");
    assert!(!dir.join("session.json").exists());
}

/// `mmcss-games` es opt-in: sale desmarcado y `--include` lo marca.
#[cfg(windows)]
#[test]
fn optional_tweaks_need_include() {
    let dir = temp_dir("optional-tweaks");
    let base = ["apply", "--level", "agresivo", "--admin"];
    let (ok, stdout) = framerush_in(&dir, &base);
    assert!(ok);
    assert!(stdout.contains("[ ] mmcss-games"), "{stdout}");
    let (ok, stdout) = framerush_in(&dir, &[&base[..], &["--include", "mmcss-games"]].concat());
    assert!(ok);
    assert!(stdout.contains("[x] mmcss-games"), "{stdout}");
    assert!(!dir.join("session.json").exists());
}

#[test]
fn gpu_alto_is_the_default_with_a_game() {
    let dir = temp_dir("gpu");
    let (ok, stdout) = framerush_in(&dir, &["apply"]);
    assert!(ok);
    assert!(!stdout.contains("gpu-preference"), "{stdout}");
    let pid = std::process::id().to_string();
    // Depende del equipo: solo se ofrece en Windows con más de una GPU (en la CI, no).
    let (_, profile) = framerush_in(&dir, &["plan"]);
    let gpus = profile
        .lines()
        .filter(|l| l.starts_with("GPU: ") && !l.contains("no detectada"))
        .count();
    let offered = cfg!(windows) && gpus > 1;
    let (ok, stdout) = framerush_in(&dir, &["apply", "--game", &pid]);
    assert!(ok, "{stdout}");
    assert_eq!(
        stdout.contains("[x] gpu-preference = alto"),
        offered,
        "{stdout}"
    );
    let (ok, stdout) = framerush_in(&dir, &["apply", "--game", &pid, "--no-gpu-alto"]);
    assert!(ok, "{stdout}");
    assert_eq!(
        stdout.contains("[ ] gpu-preference = alto"),
        offered,
        "{stdout}"
    );
    assert!(!dir.join("session.json").exists());
}

#[test]
fn fso_off_needs_a_game_and_is_windows_only() {
    let dir = temp_dir("fso");
    let (ok, _) = framerush_in(&dir, &["apply", "--fso-off"]);
    assert!(!ok);
    let pid = std::process::id().to_string();
    let (ok, stdout) = framerush_in(&dir, &["apply", "--game", &pid, "--fso-off"]);
    // Es un ajuste del exe de Windows (SETTINGS.md): fuera de Windows se rechaza.
    assert_eq!(ok, cfg!(windows), "{stdout}");
    if cfg!(windows) {
        assert!(
            stdout.contains("[x] fullscreen-optimizations-off"),
            "{stdout}"
        );
    }
    assert!(!dir.join("session.json").exists());
}

/// En Linux y macOS no hay IFEO: `game-priority-persistent` ni se ofrece ni se acepta.
#[cfg(not(windows))]
#[test]
fn persistent_priority_is_not_offered_outside_windows() {
    let dir = temp_dir("persistent-priority-os");
    let pid = std::process::id().to_string();
    let game = ["--game", pid.as_str()];
    for level in ["agresivo", "extremo"] {
        let args = [&["plan"][..], &game, &["--level", level, "--admin"]].concat();
        let (ok, stdout) = framerush_in(&dir, &args);
        assert!(ok, "{stdout}");
        assert!(!stdout.contains("game-priority-persistent"), "{stdout}");
    }
    let args = [
        "apply",
        "--game",
        &pid,
        "--admin",
        "--include",
        "game-priority-persistent",
    ];
    let (ok, stdout) = framerush_in(&dir, &args);
    assert!(!ok, "{stdout}");
    assert!(!dir.join("session.json").exists());
}

/// «FrameRush Max» ya está activo en el equipo (una sesión sin restaurar): nunca se duplica a sí
/// mismo, así que el plan propio no se ofrece y sus tests no tienen nada que comprobar.
#[cfg(windows)]
fn own_plan_active() -> bool {
    let out = Command::new("powercfg")
        .arg("/getactivescheme")
        .output()
        .expect("powercfg");
    let active = String::from_utf8_lossy(&out.stdout).contains("FrameRush Max");
    if active {
        eprintln!("omitido: «FrameRush Max» está activo; restaura antes de probar");
    }
    active
}

/// P3: el plan propio sale marcado desde Agresivo en Windows y `--exclude` lo quita.
#[cfg(windows)]
#[test]
fn custom_power_plan_from_agresivo() {
    if own_plan_active() {
        return;
    }
    let dir = temp_dir("custom-power-plan");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "normal"]);
    assert!(ok);
    assert!(!stdout.contains("custom-power-plan"), "{stdout}");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "agresivo"]);
    assert!(ok);
    assert!(stdout.contains("[x] custom-power-plan"), "{stdout}");
    assert!(stdout.contains("[x] power-plan"), "{stdout}");
    let args = [
        "apply",
        "--level",
        "agresivo",
        "--exclude",
        "custom-power-plan",
    ];
    let (ok, stdout) = framerush_in(&dir, &args);
    assert!(ok);
    assert!(stdout.contains("[ ] custom-power-plan"), "{stdout}");
    let args = [
        "apply",
        "--level",
        "agresivo",
        "--include",
        "custom-power-plan",
    ];
    assert!(!framerush_in(&dir, &args).0);
}

/// `cstates-off` va dentro del plan propio: marcado en Extremo, nunca en Agresivo, y sin plan
/// propio no se ofrece.
#[cfg(windows)]
#[test]
fn cstates_off_rides_on_the_custom_plan_at_extremo() {
    if own_plan_active() {
        return;
    }
    let dir = temp_dir("cstates-off");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "agresivo"]);
    assert!(ok);
    assert!(!stdout.contains("cstates-off"), "{stdout}");
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "extremo"]);
    assert!(ok);
    assert!(stdout.contains("[x] cstates-off"), "{stdout}");
    let args = ["apply", "--level", "extremo", "--exclude", "cstates-off"];
    let (ok, stdout) = framerush_in(&dir, &args);
    assert!(ok);
    assert!(stdout.contains("[ ] cstates-off"), "{stdout}");
    let args = [
        "apply",
        "--level",
        "extremo",
        "--exclude",
        "custom-power-plan",
    ];
    let (ok, stdout) = framerush_in(&dir, &args);
    assert!(ok);
    assert!(!stdout.contains("cstates-off"), "{stdout}");
    let args = ["apply", "--level", "agresivo", "--include", "cstates-off"];
    assert!(!framerush_in(&dir, &args).0);
}

/// `cpu-boost-off` va dentro del plan propio y es opt-in en todos los niveles: desmarcado salvo
/// con `--include`, y sin plan propio (Normal o `--exclude custom-power-plan`) no se acepta.
#[cfg(windows)]
#[test]
fn cpu_boost_off_is_opt_in_inside_the_custom_plan() {
    if own_plan_active() {
        return;
    }
    let dir = temp_dir("cpu-boost-off");
    for level in ["agresivo", "extremo"] {
        let (ok, stdout) = framerush_in(&dir, &["plan", "--level", level]);
        assert!(ok);
        assert!(stdout.contains("[ ] cpu-boost-off"), "{stdout}");
        let args = ["apply", "--level", level, "--include", "cpu-boost-off"];
        let (ok, stdout) = framerush_in(&dir, &args);
        assert!(ok);
        assert!(stdout.contains("[x] cpu-boost-off"), "{stdout}");
    }
    let (ok, stdout) = framerush_in(&dir, &["plan", "--level", "normal"]);
    assert!(ok);
    assert!(!stdout.contains("cpu-boost-off"), "{stdout}");
    let args = ["apply", "--level", "normal", "--include", "cpu-boost-off"];
    assert!(!framerush_in(&dir, &args).0);
    let args = [
        "apply",
        "--level",
        "extremo",
        "--include",
        "cpu-boost-off",
        "--exclude",
        "custom-power-plan",
    ];
    assert!(!framerush_in(&dir, &args).0);
}

/// `refresh-rate-max` lo marca el nivel: no se puede añadir con `--include`.
#[test]
fn refresh_rate_max_is_set_by_the_level() {
    let dir = temp_dir("refresh-rate-max");
    let args = [
        "apply",
        "--level",
        "agresivo",
        "--include",
        "refresh-rate-max",
    ];
    assert!(!framerush_in(&dir, &args).0);
    let args = [
        "apply",
        "--level",
        "agresivo",
        "--exclude",
        "refresh-rate-max",
    ];
    assert!(framerush_in(&dir, &args).0);
}

/// Con o sin GPU NVIDIA, `sensors` termina bien y nunca muestra un 0 de relleno.
#[test]
fn sensors_reads_once_and_never_fills_with_zero() {
    let dir = temp_dir("sensors");
    let (ok, stdout) = framerush_in(&dir, &["sensors"]);
    assert!(ok, "{stdout}");
    assert!(!stdout.contains(": 0 °C"), "{stdout}");
}

/// Opciones del adaptador: todas opt-in, con `--appid` aunque el juego esté cerrado; sin
/// `--yes` solo se muestra lo que se escribiría.
#[test]
fn adapter_options_are_opt_in_and_need_a_steam_game() {
    let dir = temp_dir("adapter");
    let apps = dir.join("steamapps");
    std::fs::create_dir_all(apps.join("common/Counter-Strike Global Offensive")).unwrap();
    std::fs::write(
        apps.join("appmanifest_730.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\t\"730\"\n\t\"name\"\t\t\"Counter-Strike 2\"\n\t\"installdir\"\t\t\"Counter-Strike Global Offensive\"\n}\n",
    )
    .unwrap();

    // Sin opciones del adaptador no se habla de la config del juego.
    let (ok, stdout) = framerush_in(&dir, &["plan"]);
    assert!(ok, "{stdout}");
    assert!(!stdout.contains("framerush.cfg"), "{stdout}");

    // --appid solo, --lock sin --tune, sin juego, o un juego sin adaptador: error.
    assert!(!framerush_in(&dir, &["plan", "--appid", "730"]).0);
    assert!(!framerush_in(&dir, &["plan", "--appid", "730", "--lock"]).0);
    assert!(!framerush_in(&dir, &["plan", "--bench"]).0);
    assert!(!framerush_in(&dir, &["plan", "--appid", "70", "--bench"]).0);
    // --resolution: con formato ANCHOxALTO y un modo real del monitor principal.
    assert!(!framerush_in(&dir, &["plan", "--appid", "730", "--resolution", "grande"]).0);
    assert!(!framerush_in(&dir, &["plan", "--appid", "730", "--resolution", "7x3"]).0);

    let (ok, stdout) = framerush_in(
        &dir,
        &["apply", "--appid", "730", "--fps-cap", "144", "--bench"],
    );
    assert!(ok, "{stdout}");
    assert!(stdout.contains("framerush.cfg"), "{stdout}");
    assert!(stdout.contains("fpsbench.cfg"), "{stdout}");
    assert!(stdout.contains("+exec framerush"), "{stdout}");
    // Sin --yes no se escribe nada.
    assert!(
        !apps
            .join("common/Counter-Strike Global Offensive/game")
            .exists()
    );
    assert!(!dir.join("session.json").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--defender-exclusions` es opt-in y necesita un juego de Steam instalado y Defender activo;
/// en el dry-run solo se muestra.
#[test]
fn defender_exclusions_are_opt_in_and_need_a_steam_game() {
    let dir = temp_dir("defender");
    let apps = dir.join("steamapps");
    std::fs::create_dir_all(apps.join("common/Half-Life")).unwrap();
    std::fs::write(
        apps.join("appmanifest_70.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\t\"70\"\n\t\"name\"\t\t\"Half-Life\"\n\t\"installdir\"\t\t\"Half-Life\"\n}\n",
    )
    .unwrap();

    let (ok, stdout) = framerush_in(&dir, &["plan"]);
    assert!(ok, "{stdout}");
    assert!(!stdout.contains("Exclusiones de Defender"), "{stdout}");
    // Sin juego de Steam (o sin Defender activo) es un error, nunca un aplicar a medias.
    assert!(!framerush_in(&dir, &["plan", "--defender-exclusions"]).0);
    assert!(!framerush_in(&dir, &["plan", "--appid", "999", "--defender-exclusions"]).0);

    let (ok, stdout) = framerush_in(&dir, &["plan", "--appid", "70", "--defender-exclusions"]);
    // Sin Defender activo (p. ej. Linux en la CI) es un error; con él, solo la carpeta (el juego
    // no está en marcha) y con candado sin --admin.
    if ok {
        assert!(stdout.contains("Exclusiones de Defender"), "{stdout}");
        assert!(stdout.contains("Half-Life"), "{stdout}");
        assert!(stdout.contains("requiere --admin"), "{stdout}");
    }
    assert!(!dir.join("session.json").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Steam en Linux: la carpeta sale de sus rutas conocidas, los juegos de los manifiestos y el
/// juego en marcha del `SteamAppId` del entorno, aunque su exe no esté bajo la carpeta del juego
/// (PLAN.md §6, V12).
#[cfg(target_os = "linux")]
#[test]
fn steam_reads_the_running_game_from_the_environment() {
    let dir = temp_dir("steam-linux");
    let steamapps = dir.join("steamapps");
    std::fs::create_dir_all(steamapps.join("common/Counter-Strike Global Offensive")).unwrap();
    std::fs::write(
        steamapps.join("appmanifest_730.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\t\"730\"\n\t\"name\"\t\t\"Counter-Strike 2\"\n\t\"installdir\"\t\t\"Counter-Strike Global Offensive\"\n}\n",
    )
    .unwrap();

    let (ok, stdout) = framerush_in(&dir, &["steam"]);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("Counter-Strike 2"), "{stdout}");
    assert!(stdout.contains("Juego en marcha: ninguno"), "{stdout}");

    // Un proceso con `SteamAppId`, como el que lanza Steam al juego.
    let mut game = std::process::Command::new("sleep")
        .arg("30")
        .env("SteamAppId", "730")
        .spawn()
        .unwrap();
    let (ok, stdout) = framerush_in(&dir, &["steam"]);
    let _ = game.kill();
    let _ = game.wait();
    assert!(ok, "{stdout}");
    assert!(
        stdout.contains("Juego en marcha: Counter-Strike 2 (730), según SteamAppId"),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Turbo en Linux: sin `--yes` solo muestra el plan del juego de `--appid` y no abre sesión.
#[cfg(target_os = "linux")]
#[test]
fn turbo_is_a_dry_run_without_yes() {
    let dir = temp_dir("turbo-linux");
    let steamapps = dir.join("steamapps");
    std::fs::create_dir_all(steamapps.join("common/Counter-Strike Global Offensive")).unwrap();
    std::fs::write(
        steamapps.join("appmanifest_730.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\t\"730\"\n\t\"name\"\t\t\"Counter-Strike 2\"\n\t\"installdir\"\t\t\"Counter-Strike Global Offensive\"\n}\n",
    )
    .unwrap();

    let (ok, stdout) = framerush_in(&dir, &["turbo", "--appid", "730"]);
    assert!(ok, "{stdout}");
    assert!(
        stdout.contains("Turbo para «Counter-Strike 2» (730)"),
        "{stdout}"
    );
    assert!(stdout.contains("no se aplica sin --yes"), "{stdout}");
    assert!(!dir.join("session.json").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
