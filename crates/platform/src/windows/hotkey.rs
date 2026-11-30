//! Tecla global y pitido para `framerush bench`: el usuario marca el inicio de cada recorrido
//! sin salir del juego, y un pitido le dice cuándo está lista la prueba.
//!
//! - `RegisterHotKey` con ventana `NULL`: el `WM_HOTKEY` llega a la cola del hilo que la
//!   registró y hay que leerlo en su bucle de mensajes. F12 está reservada al depurador.
//!   <https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey>
//! - `Beep` es síncrono y, desde Windows 7, suena por el dispositivo de audio por defecto;
//!   frecuencia de 37 a 32 767 Hz.
//!   <https://learn.microsoft.com/en-us/windows/win32/api/utilapiset/nf-utilapiset-beep>
#![allow(unsafe_code)]

use crate::{PlatformError, Result};
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows_sys::Win32::System::Diagnostics::Debug::Beep;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_F1,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
};

/// Identificador de la tecla dentro del hilo (sin ventana basta con que sea único en él).
const HOTKEY_ID: i32 = 1;
/// Teclas de función admitidas: F12 la reserva el depurador.
const LAST_KEY: u8 = 11;

/// Tecla de función registrada para todo el sistema mientras vive. Cada pulsación llama a
/// `on_press` en el hilo de la tecla; al soltarla (`Drop`) se desregistra.
pub struct GlobalHotkey {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for GlobalHotkey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalHotkey")
            .field("thread_id", &self.thread_id)
            .finish()
    }
}

impl GlobalHotkey {
    /// Registra `F<function_key>` (1 a 11). Falla si otro programa ya la tiene.
    pub fn register(function_key: u8, on_press: impl FnMut() + Send + 'static) -> Result<Self> {
        if !(1..=LAST_KEY).contains(&function_key) {
            return Err(PlatformError::Os(format!(
                "tecla F{function_key} no admitida: solo de F1 a F{LAST_KEY} (F12 la reserva el depurador)"
            )));
        }
        let vk = u32::from(VK_F1) + u32::from(function_key - 1);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32>>();
        let thread = std::thread::spawn(move || listen(function_key, vk, ready_tx, on_press));
        let thread_id = ready_rx
            .recv()
            .map_err(|_| PlatformError::Os("el hilo de la tecla global terminó".into()))??;
        Ok(Self {
            thread_id,
            thread: Some(thread),
        })
    }
}

/// Hilo de la tecla: la registra, avisa del resultado y lee su cola hasta `WM_QUIT`.
fn listen(function_key: u8, vk: u32, ready: mpsc::Sender<Result<u32>>, mut on_press: impl FnMut()) {
    // SAFETY: sin argumentos; devuelve el id del hilo actual.
    let thread_id = unsafe { GetCurrentThreadId() };
    // SAFETY: ventana NULL (la tecla queda asociada a este hilo), id propio y una VK válida.
    let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, MOD_NOREPEAT, vk) };
    if ok == 0 {
        let e = std::io::Error::last_os_error();
        let _ = ready.send(Err(PlatformError::Os(format!(
            "no se pudo registrar F{function_key} como tecla global (¿la usa otro programa?): {e}"
        ))));
        return;
    }
    let _ = ready.send(Ok(thread_id));
    // SAFETY: MSG es POD; un MSG a ceros es válido como búfer de salida.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // GetMessageW: 0 con WM_QUIT, -1 si falla.
    // SAFETY: `msg` es un búfer válido y vive durante la llamada; ventana NULL = cualquier
    // mensaje de este hilo.
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as usize {
            on_press();
        }
    }
    // SAFETY: desregistra la tecla que este mismo hilo registró.
    unsafe { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID) };
}

impl Drop for GlobalHotkey {
    fn drop(&mut self) {
        // SAFETY: el hilo tiene cola de mensajes (registró la tecla); WM_QUIT corta su bucle.
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if posted != 0
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// Pitido de `hz` (37 a 32 767) durante `ms`; bloquea hasta que termina.
pub fn beep(hz: u32, ms: u32) -> Result<()> {
    // SAFETY: solo recibe dos enteros.
    if unsafe { Beep(hz, ms) } == 0 {
        return Err(PlatformError::Os(format!(
            "Beep: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn only_f1_to_f11_are_accepted() {
        assert!(GlobalHotkey::register(0, || {}).is_err());
        assert!(GlobalHotkey::register(12, || {}).is_err());
    }

    /// Una pulsación es un WM_HOTKEY en la cola del hilo: se simula con PostThreadMessageW.
    #[test]
    fn each_press_calls_back_and_drop_ends_the_thread() {
        let presses = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&presses);
        let key = GlobalHotkey::register(11, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        for _ in 0..2 {
            // SAFETY: hilo con cola; WM_HOTKEY con nuestro id, como lo enviaría el sistema.
            let ok = unsafe { PostThreadMessageW(key.thread_id, WM_HOTKEY, HOTKEY_ID as usize, 0) };
            assert_ne!(ok, 0);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while presses.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(presses.load(Ordering::SeqCst), 2);
        drop(key);
        // Tras soltarla se puede volver a registrar: se desregistró.
        let again = GlobalHotkey::register(11, || {});
        assert!(again.is_ok(), "{again:?}");
    }
}
