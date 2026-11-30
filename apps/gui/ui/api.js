/*
 * Capa de datos de la UI: comandos y eventos de Tauri (contrato de design/README.md,
 * "Shared backend contract"). Todo sale del equipo donde corre la app (R8); no hay datos de
 * muestra. Fuera de Tauri no hay backend y load() falla.
 */
(function () {
  'use strict';

  const T = window.__TAURI__;
  const inTauri = !!T;
  /* Idioma de la UI: el backend escribe en él informes, motivos, Estado y descripciones. */
  const lang = () => window.FrameRushI18n.lang;

  window.FrameRushApi = {
    inTauri,

    /* Snapshot del equipo: DeviceProfile, capacidades, plan, protegidos y sesión pendiente. */
    async load() {
      if (!inTauri) throw new Error(window.FrameRushI18n.t('api-not-tauri'));
      return T.core.invoke('snapshot', { lang: lang() });
    },

    /*
     * Evento `sensors` a 1 Hz: lista de { id, label, fan, fanNumber, source, kind, value, unit,
     * target, percentOfNominal }. kind: cpu, gpu, fan o cpu-freq (unit mhz y, si la fuente lo
     * da, percentOfNominal = % del nominal).
     * value null = "No disponible"; nunca se convierte en 0. Devuelve la función para dejar de escuchar.
     */
    onSensors(cb) {
      let stop = () => {};
      T.event.listen('sensors', e => cb(e.payload)).then(un => { stop = un; });
      return () => stop();
    },

    /*
     * Evento `fps` (M3): cada segundo, con el juego de liveFps en marcha, { fps, reason, error }.
     * fps = FPS medios del último segundo; null = "No disponible" (nunca 0) y reason dice por qué:
     * no-game, no-presentmon, needs-admin, measuring, starting, no-frames o error (con error).
     * Llama antes a cb(null): hasta el primer evento no hay dato (en Linux y macOS no llega
     * ninguno todavía). Devuelve la función para dejar de escuchar.
     */
    onFps(cb) {
      let stop = () => {};
      cb(null);
      if (inTauri) T.event.listen('fps', e => cb(e.payload)).then(un => { stop = un; });
      return () => stop();
    },
    /* Juego (appid) del contador en vivo; null deja de medir (p. ej. mientras «Medir» captura). */
    liveFps(appid) { return inTauri ? T.core.invoke('live_fps', { appid: appid ?? null, lang: lang() }) : Promise.resolve(); },

    /*
     * apply({ level, rows, settings, powerPlan, game, autoRevert }), undo() y revert(): informe
     * { lines: [{ what, outcome: done|skipped|failed, detail }], done, failed, notWired, needsAdmin, notes,
     *   sessionOpen, watching }. watching: el watchdog vigila el juego (solo en apply).
     */
    apply(selection) { return T.core.invoke('apply', { selection: { ...selection, lang: lang() } }); },

    /*
     * Evento `game-exited` del watchdog: el juego se cerró y se revirtió lo de sesión.
     * { outcomes: informe como el de revert() | null, error: texto | null }.
     */
    onGameExited(cb) {
      let stop = () => {};
      T.event.listen('game-exited', e => cb(e.payload)).then(un => { stop = un; });
      return () => stop();
    },
    /*
     * Evento `background`: se cerró la ventana con el juego vigilado. La app sigue oculta y se
     * cierra sola cuando termine el juego (abrirla otra vez muestra esta ventana).
     */
    /*
     * Evento `device-changed` (It6.1): cambió la pantalla, la alimentación o los dispositivos.
     * Payload: ['display' | 'power' | 'devices'].
     */
    onDeviceChanged(cb) {
      let stop = () => {};
      T.event.listen('device-changed', e => cb(e.payload)).then(un => { stop = un; });
      return () => stop();
    },
    onBackground(cb) {
      let stop = () => {};
      T.event.listen('background', () => cb()).then(un => { stop = un; });
      return () => stop();
    },
    /*
     * Evento `game-launched`: arrancó un juego de Steam (no cuenta el que ya corría al abrir la app).
     * { appid, pids }.
     */
    /*
     * Turbo (It5.2): launchGame pide a Steam que lance el juego (steam://rungameid) y devuelve
     * true si ya estaba en marcha (entonces no lo lanza). El evento
     * `turbo-rescan` llega en cada re-escaneo con { outcomes | null, error | null }.
     */
    launchGame(appid) { return T.core.invoke('launch_game', { appid, lang: lang() }); },

    /*
     * «Medir» (perf-measure, It3.1): FPS del juego durante `seconds` con PresentMon (Windows) o
     * el log de MangoHud (Linux).
     * { stats: { frames, avgFps, low1Fps, low01Fps, avgFrametimeMs, stutters, avgCpuBusyMs,
     * avgGpuBusyMs, bound }, stutterFactor, series: [igual, uno por segundo] }. avgCpuBusyMs y
     * avgGpuBusyMs son null si PresentMon no los dio (MangoHud nunca los da); bound es cpu, gpu
     * o unknown.
     * focused: false si el juego no estuvo siempre en primer plano (la captura se descarta);
     * null si en este SO no se comprueba (Linux: la captura cuenta).
     * fpsCap: { cap, basis: onePercentLow | refreshRate, refreshHz } o null; es una hipótesis.
     * `refreshHz` (device.refreshHz) puede ser null. null si se canceló con cancelMeasure().
     */
    measureFps(appid, seconds, refreshHz) { return T.core.invoke('measure_fps', { appid, seconds, refreshHz: refreshHz ?? null, lang: lang() }); },
    /* Corta la captura en curso de measureFps (que devuelve null). */
    cancelMeasure() { return T.core.invoke('cancel_measure'); },
    /*
     * Compara las capturas A y B (los `stats` de measureFps): [{ metric, higherIsBetter,
     * comparison: { a: { n, mean, sd }, b, delta, delta_pct, verdict: Mejora | Empeora |
     * DentroDelRuido } o null si no concluye }]. metric es un campo de stats.
     */
    benchSummary(a, b) { return T.core.invoke('bench_summary', { a, b }); },

    /*
     * P4 (la decisión vive en launch.rs): armTurbo marca el juego lanzado con «Jugar ahora» (null
     * lo quita; fresh = lanzamiento nuevo, con su reintento) y setAutoApply pasa profile-auto-apply.
     * game-launched llega con action = { kind: 'turbo', retry } | { kind: 'profile' } |
     * { kind: 'notify', profile }.
     */
    armTurbo(appid, fresh) { return inTauri ? T.core.invoke('arm_turbo', { appid, fresh }) : Promise.resolve(); },
    setAutoApply(on) { return inTauri ? T.core.invoke('set_auto_apply', { on }) : Promise.resolve(); },

    /* Alertas (It3.6): notificación del sistema. Fuera de la app no hace nada. */
    notify(title, body) { return inTauri ? T.core.invoke('notify', { title, body }) : Promise.resolve(); },

    /*
     * Overlay (It3.5): atajo global que muestra u oculta la ventana ('' = sin atajo; rechaza si
     * no es válido o ya lo usa otro programa) y textos del menú de la bandeja.
     */
    setOverlayHotkey(accel) { return inTauri ? T.core.invoke('set_overlay_hotkey', { accel }) : Promise.resolve(); },
    trayLabels(toggle, quit) { return inTauri ? T.core.invoke('tray_labels', { toggle, quit }) : Promise.resolve(); },
    onTurboRescan(cb) {
      let stop = () => {};
      T.event.listen('turbo-rescan', e => cb(e.payload)).then(un => { stop = un; });
      return () => stop();
    },
    /*
     * Evento `progress` de una espera: { op: 'load'|'apply'|'undo'|'revert', done, total, what }.
     * total null = no se sabe de antemano; en 'load', what es la fase terminada.
     */
    onProgress(cb) {
      let stop = () => {};
      if (inTauri) T.event.listen('progress', e => cb(e.payload)).then(un => { stop = un; });
      return () => stop();
    },
    onGameLaunched(cb) {
      let stop = () => {};
      T.event.listen('game-launched', e => cb(e.payload)).then(un => { stop = un; });
      return () => stop();
    },
    undo() { return T.core.invoke('undo', { lang: lang() }); },

    /*
     * Vista Estado (It5.6): { session: [{ batch, what, scope, status }], system: [{ label, value }] }.
     * system: VBS/HVCI, plan de energía, Hz por monitor y config de los juegos, leídos ahora.
     */
    status() { return T.core.invoke('status', { lang: lang() }); },

    /* Planes de energía leídos ahora: { plans, current, forLevel } o null. */
    power() { return inTauri ? T.core.invoke('power', { lang: lang() }) : Promise.resolve(null); },

    /*
     * Diagnóstico (It4.5): guarda en Descargas un JSON con versión, equipo, Estado, journal y
     * logs locales (la carpeta del usuario sale como %USERPROFILE% o $HOME). Devuelve la ruta.
     */
    exportDiagnostics() { return T.core.invoke('export_diagnostics', { lang: lang() }); },

    /*
     * Perfiles por juego (It3.2): { [appid]: { name, data } }. data es el estado de la UI
     * (profileState en app.js); el backend lo guarda tal cual en profiles.json.
     */
    profiles() { return T.core.invoke('profiles', { lang: lang() }); },
    saveProfile(appid, name, data) { return T.core.invoke('save_profile', { appid, profile: { name, data }, lang: lang() }); },
    revert() { return T.core.invoke('revert', { lang: lang() }); },

    /*
     * Reanudar una fila suelta (releaseRow) sin tocar el resto de la sesión, volver a limitarla
     * con la acción del nivel (limitRow; nunca cierra) y los ids de las filas limitadas ahora.
     */
    releaseRow(id) { return T.core.invoke('release_row', { id, lang: lang() }); },
    limitRow(id, level, keepAlive) { return T.core.invoke('limit_row', { id, level, keepAlive, lang: lang() }); },
    limitedRows() { return inTauri ? T.core.invoke('limited_rows', { lang: lang() }) : Promise.resolve([]); },

    /*
     * foreign-frozen: procesos congelados por otro programa ({ pid, name, memoryBytes, admin })
     * y reanudarlos (pids vacío = todos). No pasa por la sesión de FrameRush.
     */
    frozenProcesses() { return inTauri ? T.core.invoke('frozen_processes', { lang: lang() }) : Promise.resolve([]); },
    resumeForeign(pids) { return T.core.invoke('resume_foreign', { pids, lang: lang() }); },

    /* Abre el helper elevado (UAC) y vuelve a abrir los sensores a través de él. */
    elevate() {
      if (!inTauri) return Promise.reject(new Error(window.FrameRushI18n.t('api-only-app')));
      return T.core.invoke('elevate', { lang: lang() });
    },

    /* Ventana de Tauri (barra propia: la ventana no tiene bordes). */
    win(action, arg) {
      if (!inTauri) return Promise.resolve();
      const w = T.window.getCurrentWindow();
      if (action === 'minimize') return w.minimize();
      if (action === 'close') return w.close();
      if (action === 'always-on-top') return w.setAlwaysOnTop(arg);
      return Promise.resolve();
    },
  };
})();
