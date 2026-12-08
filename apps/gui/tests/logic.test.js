// Tests de las reglas de la interfaz (apps/gui/ui/logic.js). Sin dependencias:
// node --test apps/gui/tests/*.test.js
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const L = require('../ui/logic.js');

test('esc escapa los cinco caracteres de HTML', () => {
  assert.equal(L.esc(`<a href="x">'&'</a>`), '&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;');
  assert.equal(L.esc(42), '42');
});

test('kill solo en Extremo y con riesgo bajo; si no, se suspende', () => {
  assert.equal(L.effectiveAction('kill', 'low', 3), 'kill');
  assert.equal(L.effectiveAction('kill', 'medium', 3), 'suspend');
  assert.equal(L.effectiveAction('kill', 'low', 2), 'suspend');
  assert.equal(L.effectiveAction('kill', 'low', 1), 'suspend');
  for (const a of ['lower_priority', 'suspend', 'stop_service']) assert.equal(L.effectiveAction(a, 'high', 1), a);
});

test('el candado solo se quita con el helper elevado', () => {
  assert.equal(L.isLocked({ locked: true }, false), true);
  assert.equal(L.isLocked({ locked: true }, true), false);
  assert.equal(L.isLocked({ locked: false }, false), false);
  assert.equal(L.isLocked({}, false), false);
});

test('el marcado por defecto sale del plan de cada nivel y nunca con candado', () => {
  const p = { checked: [false, true, true] };
  assert.deepEqual([1, 2, 3].map(l => L.processChecked(p, l, false)), [false, true, true]);
  const lk = { checked: [true, true, true], locked: true };
  assert.deepEqual([1, 2, 3].map(l => L.processChecked(lk, l, false)), [false, false, false]);
  assert.deepEqual([1, 2, 3].map(l => L.processChecked(lk, l, true)), [true, true, true]);
});

test('los niveles son acumulativos: una fila se habilita desde su nivel mínimo', () => {
  const levels = Object.keys(L.LV);
  assert.deepEqual(levels, ['normal', 'agresivo', 'extremo']);
  for (const min of levels) {
    for (let l = 1; l <= 3; l++) {
      const row = L.levelRow(min, l, false);
      assert.equal(row.enabled, L.LV[min] <= l, `${min} en ${l}`);
      assert.equal(row.checked, row.enabled);
    }
  }
});

test('los opt-in nunca vienen marcados', () => {
  for (let l = 1; l <= 3; l++) assert.equal(L.levelRow('normal', l, true).checked, false);
  assert.deepEqual(L.levelRow('extremo', 2, true), { enabled: false, checked: false });
});

test('temperatura: sin lectura no hay color (nunca 0) y los umbrales son inclusivos', () => {
  assert.equal(L.tempClass(null, 80, 90), null);
  assert.equal(L.tempClass(undefined, 80, 90), null);
  assert.equal(L.tempClass(0, 80, 90), 'ok');
  assert.equal(L.tempClass(79, 80, 90), 'ok');
  assert.equal(L.tempClass(80, 80, 90), 'warn');
  assert.equal(L.tempClass(90, 80, 90), 'bad');
});

test('la alerta térmica avisa una vez y se rearma al bajar de la de aviso', () => {
  let s = { fired: false };
  const seq = [70, 91, 95, 85, 92, 79, 93];
  const raised = seq.map(temp => { s = L.thermalAlert(s.fired, temp, 80, 90, true); return s.raise; });
  assert.deepEqual(raised, [false, true, false, false, false, false, true]);
});

test('la alerta térmica no avisa si está desactivada ni sin lectura', () => {
  assert.deepEqual(L.thermalAlert(false, 95, 80, 90, false), { fired: false, raise: false });
  assert.deepEqual(L.thermalAlert(true, null, 80, 90, true), { fired: false, raise: false });
});

test('la pieza caliente es la de más temperatura desde la de aviso', () => {
  assert.equal(L.hotPart({ cpu: 85, gpu: 88 }, 80), 'gpu');
  assert.equal(L.hotPart({ cpu: 85, gpu: 70 }, 80), 'cpu');
  assert.equal(L.hotPart({ cpu: null, gpu: 79 }, 80), undefined);
  assert.equal(L.hotPart({}, 80), undefined);
});

test('reinicio: solo los ajustes aplicados y sin repetir los ya avisados', () => {
  const lines = [
    { outcome: 'done', what: 'hags: on' },
    { outcome: 'failed', what: 'vbs-hvci-off' },
    { outcome: 'done', what: 'timer-resolution 0.5 ms' },
    { outcome: 'done', what: 'hags otra vez' },
  ];
  assert.deepEqual(L.rebootIds(lines, ['hags', 'vbs-hvci-off', 'timer-resolution'], []), ['hags', 'timer-resolution']);
  assert.deepEqual(L.rebootIds(lines, ['hags', 'timer-resolution'], ['hags']), ['timer-resolution']);
  assert.deepEqual(L.rebootIds([], ['hags'], []), []);
});

test('la curva necesita dos puntos y ocupa todo el ancho', () => {
  assert.equal(L.perfLine([], 0, 1, 100, 60), '');
  assert.equal(L.perfLine([5], 0, 1, 100, 60), '');
  assert.equal(L.perfLine([0, 10], 0, 10, 100, 60), '0.0,58.0 100.0,2.0');
});

test('tope de FPS: «estimado» sin los Hz del monitor', () => {
  const t = (id, a) => (a ? `${id}${JSON.stringify(a)}` : id);
  assert.equal(L.fpsCapNote(null, t), '');
  assert.equal(L.fpsCapNote({ basis: 'refreshRate', cap: 141, refreshHz: 144 }, t), 'perf-cap-hz{"cap":141,"hz":144}');
  assert.equal(L.fpsCapNote({ basis: 'lowFps', cap: 90, refreshHz: null }, t), 'perf-cap-low{"cap":90,"hz":""} perf-cap-estimated');
});
