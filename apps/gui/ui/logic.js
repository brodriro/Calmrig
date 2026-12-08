/*
 * Reglas de la interfaz sin DOM ni estado, para poder probarlas con `node --test`
 * (apps/gui/tests/*.test.js). En la página quedan en `window.CalmrigLogic`; en Node, en `module.exports`.
 * Los textos llegan como la función `t` de i18n: aquí no hay textos.
 */
(function (root) {
  'use strict';

  /* Niveles acumulativos (PLAN §3): Normal ⊂ Agresivo ⊂ Extremo. */
  const LV = { normal: 1, agresivo: 2, extremo: 3 };

  const esc = v => String(v).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

  /* SETTINGS §4.2: kill solo en Extremo y con riesgo bajo; si no, se suspende. */
  const effectiveAction = (action, risk, level) => (action === 'kill' && (level < 3 || risk !== 'low') ? 'suspend' : action);

  /* SETTINGS §4.3 y P12: lo que pide admin lleva candado mientras no haya helper elevado. */
  const isLocked = (p, admin) => !!p.locked && !admin;

  /* Marcado por defecto de un proceso: lo decide el plan de core para cada nivel, salvo con candado. */
  const processChecked = (p, level, admin) => !!p.checked[level - 1] && !isLocked(p, admin);

  /* Fila con nivel mínimo (`data-min`): se habilita desde ese nivel y viene marcada salvo si es opt-in. */
  const levelRow = (min, level, optin) => {
    const enabled = LV[min] <= level;
    return { enabled, checked: enabled && !optin };
  };

  /* Color de una temperatura: null sin lectura (nunca 0), y si no ok < aviso ≤ warn < alerta ≤ bad. */
  const tempClass = (temp, warn, alert) => (temp == null ? null : temp >= alert ? 'bad' : temp >= warn ? 'warn' : 'ok');

  /* thermal-alerts: avisa una vez al pasar la de alerta y se vuelve a armar al bajar de la de aviso. */
  const thermalAlert = (fired, temp, warn, alert, enabled) => {
    if (temp == null || temp < warn) return { fired: false, raise: false };
    if (tempClass(temp, warn, alert) === 'bad' && enabled && !fired) return { fired: true, raise: true };
    return { fired, raise: false };
  };

  /* fan-stop-alert: la pieza más caliente en la temperatura de aviso o más (`cpu`, `gpu` o undefined). */
  const hotPart = (temps, warn) => ['cpu', 'gpu'].filter(k => temps[k] != null && temps[k] >= warn).sort((x, y) => temps[y] - temps[x])[0];

  /* reboot-required (SETTINGS §4.7): ids de `keys` que aparecen en líneas aplicadas y aún no se avisaron. */
  const rebootIds = (lines, keys, already) => {
    const out = [...already];
    lines.filter(l => l.outcome === 'done')
      .forEach(l => keys.filter(id => l.what.includes(id) && !out.includes(id)).forEach(id => out.push(id)));
    return out.slice(already.length);
  };

  /* Puntos de un `<polyline>` de W×H con la escala vertical compartida [lo, lo + span]. */
  const perfLine = (v, lo, span, W, H) => (v.length < 2 ? '' : v.map((x, i) => `${(i * W / (v.length - 1)).toFixed(1)},${(H - 2 - (x - lo) / span * (H - 4)).toFixed(1)}`).join(' '));

  /* fps-cap sugerido (core::suggest_fps_cap): «estimado» si no se conocen los Hz del monitor. */
  const fpsCapNote = (s, t) => {
    if (!s) return '';
    const msg = t(s.basis === 'refreshRate' ? 'perf-cap-hz' : 'perf-cap-low', { cap: s.cap, hz: s.refreshHz ?? '' });
    return s.refreshHz == null ? `${msg} ${t('perf-cap-estimated')}` : msg;
  };

  const api = { LV, esc, effectiveAction, isLocked, processChecked, levelRow, tempClass, thermalAlert, hotPart, rebootIds, perfLine, fpsCapNote };
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.CalmrigLogic = api;
})(typeof window !== 'undefined' ? window : globalThis);
