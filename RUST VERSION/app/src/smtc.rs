//! Системный плеер Windows: обложка в оверлее громкости, медиаклавиши, кнопки наушников.
use crate::send;
use serde_json::json;
use souvlaki::{MediaControlEvent as E, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::Duration;
use undertone_core::app::NowPlaying;
use undertone_core::util::warn;

static TX: OnceLock<mpsc::Sender<NowPlaying>> = OnceLock::new();

/// Свой поток со своим невидимым окном: главное окно в трее выгружается, а Windows нужен живой hwnd.
pub fn start() {
    let (tx, rx) = mpsc::channel::<NowPlaying>();
    let _ = TX.set(tx);
    let _ = std::thread::Builder::new().name("ut-smtc".into()).spawn(move || {
        let Some(hwnd) = window() else { return warn("Системный плеер: нет окна") };
        let mut c = match MediaControls::new(PlatformConfig { display_name: "Undertone", dbus_name: "undertone", hwnd: Some(hwnd) }) {
            Ok(c) => c,
            Err(e) => return warn(format!("Системный плеер недоступен: {e:?}")),
        };
        let r = c.attach(|e| match e {
            E::Play | E::Pause | E::Toggle => send("toggle", json!({})),
            E::Next => send("next", json!({})),
            E::Previous => send("prev", json!({})),
            E::SetPosition(MediaPosition(p)) => send("seek", json!({"t": p.as_secs_f64()})),
            E::Seek(d) => send("seekBy", json!({"d": if matches!(d, SeekDirection::Forward) { 10 } else { -10 }})),
            _ => {}
        });
        if let Err(e) = r {
            return warn(format!("Системный плеер не подключился: {e:?}"));
        }
        let mut shown = String::new();
        loop {
            pump();
            let Ok(mut np) = rx.recv_timeout(Duration::from_millis(400)) else { continue };
            while let Ok(n) = rx.try_recv() {
                np = n; // важно только последнее состояние
            }
            let id = np.track.as_ref().map(|t| t.id.clone()).unwrap_or_default();
            if id != shown {
                shown = id;
                let (title, artist, album, cover) = np.track.as_ref().map(|t| (t.full_title(), t.artists_text(), t.album.clone(), t.cover(400))).unwrap_or_default();
                let _ = c.set_metadata(MediaMetadata {
                    title: Some(&title),
                    artist: Some(&artist),
                    album: Some(&album),
                    cover_url: cover.as_deref().filter(|c| c.starts_with("http")),
                    duration: Some(Duration::from_secs_f64(np.duration.max(0.0))),
                });
            }
            let progress = Some(MediaPosition(Duration::from_secs_f64(np.position.max(0.0))));
            let _ = c.set_playback(match (np.track.is_some(), np.playing) {
                (false, _) => MediaPlayback::Stopped,
                (_, true) => MediaPlayback::Playing { progress },
                _ => MediaPlayback::Paused { progress },
            });
        }
    });
}
pub fn update(np: &NowPlaying) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(np.clone());
    }
}
fn window() -> Option<*mut std::ffi::c_void> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let class: Vec<u16> = "UndertoneMedia\0".encode_utf16().collect();
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(DefWindowProcW);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let h = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        (!h.is_null()).then_some(h as *mut std::ffi::c_void)
    }
}
fn pump() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let mut m: MSG = std::mem::zeroed();
        while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}
