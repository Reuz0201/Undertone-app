//! ПК: окна, трей, глобальные клавиши, автозапуск, перезапуск после обновления.
use crate::{core, send};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::error::Error;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::utils::config::Color;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use undertone_core::app::{App, Launch, NowPlaying};
use undertone_core::settings::Settings;
use undertone_core::updater;
use undertone_core::util::{data_dir, info, log_dir, warn};

static QUIT: AtomicBool = AtomicBool::new(false);
static IN_TRAY: AtomicBool = AtomicBool::new(false);
/// Растёт при каждом показе окна: отложенное «выгрузить» от прошлого сворачивания не сработает.
static SHOWN: AtomicU64 = AtomicU64::new(0);
const BG: Color = Color(13, 14, 18, 255);

fn app_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default()
}
/// До окон: ключи запуска, ожидание старой копии, откат сломанной версии. None — выходим.
pub fn prepare() -> Option<Launch> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let after = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    IN_TRAY.store(has("--tray"), Relaxed);
    if let Some(pid) = after("--updated").and_then(|p| p.parse().ok()) {
        wait_exit(pid);
    }
    let l = Launch { updated: has("--updated") && !has("--rolled-back"), resume_play: has("--resume-play"), rolled_back: after("--rolled-back"), app_dir: app_dir() };
    if cfg!(windows) && updater::on_startup(&l.app_dir) && updater::roll_back(&l.app_dir) {
        return None;
    }
    Some(l)
}
fn wait_exit(_pid: u32) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, _pid);
        if !h.is_null() {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
}
pub fn fatal(e: &str) {
    undertone_core::util::error(format!("Не запустился: {e}"));
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
        let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let text = format!("Undertone не смог открыть окно.\n\nСкорее всего, на этом компьютере нет Microsoft Edge WebView2. Поставь его с developer.microsoft.com/microsoft-edge/webview2 и запусти Undertone снова.\n\n{e}");
        MessageBoxW(std::ptr::null_mut(), w(&text).as_ptr(), w("Undertone").as_ptr(), MB_ICONERROR);
    }
    #[cfg(not(windows))]
    eprintln!("{e}");
}
pub fn plugins(b: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    b.plugin(tauri_plugin_single_instance::init(|h, _, _| show_main(h)))
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_denylist(&["mini", "party", "spotify"])
                .with_state_flags(tauri_plugin_window_state::StateFlags::all() - tauri_plugin_window_state::StateFlags::VISIBLE)
                .build(),
        )
        .plugin(tauri_plugin_global_shortcut::Builder::new().with_handler(|h, s, e| if e.state() == ShortcutState::Pressed { hotkey(h, s) }).build())
}
pub fn before_core(_h: &AppHandle) -> Result<(), Box<dyn Error>> {
    Ok(())
}
pub fn start(h: &AppHandle, app: &Arc<App>) -> Result<(), Box<dyn Error>> {
    tray(h)?;
    #[cfg(windows)]
    crate::smtc::start();
    apply_hotkeys(h, &app.settings());
    refresh_autostart();
    if !IN_TRAY.load(Relaxed) {
        main_window(h)?;
    }
    Ok(())
}
pub fn keep_running(_h: &AppHandle) -> bool {
    !QUIT.load(Relaxed)
}
fn quit(h: &AppHandle) {
    QUIT.store(true, Relaxed);
    h.exit(0);
}

// ────────── окна ──────────

fn main_window(h: &AppHandle) -> tauri::Result<WebviewWindow> {
    let w = WebviewWindowBuilder::new(h, "main", WebviewUrl::App("index.html".into()))
        .title("Undertone")
        .inner_size(1280.0, 820.0)
        .min_inner_size(380.0, 560.0)
        .background_color(BG)
        .use_https_scheme(true)
        .visible(false)
        .data_directory(data_dir().join("webview"))
        .build()?;
    let h2 = h.clone();
    w.on_window_event(move |e| {
        if let WindowEvent::CloseRequested { api, .. } = e {
            api.prevent_close();
            let tray = core().is_none_or(|a| a.settings().close_to_tray);
            if tray { hide_main(&h2) } else { quit(&h2) }
        }
    });
    // интерфейс сам скажет «готов»; не скажет — всё равно покажем
    let w2 = w.clone();
    tauri::async_runtime::spawn(async move {
        tokio_sleep(3000).await;
        if !IN_TRAY.load(Relaxed) && !w2.is_visible().unwrap_or(true) {
            let _ = w2.show();
        }
    });
    Ok(w)
}
async fn tokio_sleep(ms: u64) {
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(Duration::from_millis(ms))).await;
}
pub fn show_main(h: &AppHandle) {
    IN_TRAY.store(false, Relaxed);
    SHOWN.fetch_add(1, Relaxed);
    match h.get_webview_window("main") {
        Some(w) => {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
        None => {
            let h2 = h.clone();
            // окно создаём в главном потоке, но не изнутри обработчика событий
            tauri::async_runtime::spawn(async move {
                if let Err(e) = main_window(&h2) {
                    warn(format!("Окно не открылось: {e}"));
                }
            });
        }
    }
}
/// В трее окно не нужно: через полминуты выгружаем его целиком вместе с памятью браузерного движка.
fn hide_main(h: &AppHandle) {
    IN_TRAY.store(true, Relaxed);
    if let Some(w) = h.get_webview_window("main") {
        let _ = w.hide();
    }
    if let Some(a) = core() {
        a.engine.set_viz(false);
        if !a.settings().tray_hint_shown {
            let a = a.clone();
            tauri::async_runtime::spawn(async move { a.set_setting("TrayHintShown", json!(true)).await });
        }
    }
    let n = SHOWN.load(Relaxed);
    let h = h.clone();
    tauri::async_runtime::spawn(async move {
        tokio_sleep(30_000).await;
        if IN_TRAY.load(Relaxed) && SHOWN.load(Relaxed) == n {
            if let Some(w) = h.get_webview_window("main") {
                let _ = w.destroy();
            }
        }
    });
}
fn toggle_mini(h: &AppHandle) {
    if let Some(w) = h.get_webview_window("mini") {
        save_mini(&w);
        let _ = w.destroy();
        return show_main(h);
    }
    let h = h.clone();
    tauri::async_runtime::spawn(async move {
        let s = core().map(|a| a.settings()).unwrap_or_default();
        let mut b = WebviewWindowBuilder::new(&h, "mini", WebviewUrl::App("index.html#mini".into()))
            .title("Undertone")
            .inner_size(400.0, 100.0)
            .resizable(false)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .background_color(BG)
            .use_https_scheme(true)
            .data_directory(data_dir().join("webview"));
        if let (Some(x), Some(y)) = (s.mini_left, s.mini_top) {
            b = b.position(x, y);
        }
        match b.build() {
            Ok(w) => {
                // отключили монитор, на котором он стоял, — возвращаем на видное место
                if w.current_monitor().ok().flatten().is_none() {
                    let _ = w.center();
                }
                hide_main(&h);
            }
            Err(e) => warn(format!("Мини-плеер не открылся: {e}")),
        }
    });
}
fn save_mini(w: &WebviewWindow) {
    if let (Ok(p), Ok(f), Some(a)) = (w.outer_position(), w.scale_factor(), core().cloned()) {
        let p = p.to_logical::<f64>(f);
        tauri::async_runtime::spawn(async move {
            let _ = a.set_setting("MiniLeft", json!(p.x)).await;
            let _ = a.set_setting("MiniTop", json!(p.y)).await;
        });
    }
}
fn toggle_party(h: &AppHandle) {
    if let Some(w) = h.get_webview_window("party") {
        let _ = w.destroy();
        return;
    }
    let h = h.clone();
    tauri::async_runtime::spawn(async move {
        let r = WebviewWindowBuilder::new(&h, "party", WebviewUrl::App("index.html#party".into()))
            .title("Undertone")
            .fullscreen(true)
            .background_color(BG)
            .use_https_scheme(true)
            .data_directory(data_dir().join("webview"))
            .build();
        if let Err(e) = r {
            warn(format!("Режим вечеринки не открылся: {e}"));
        }
    });
}
/// Встроенный плеер Spotify живёт в окошке за краем экрана: совсем без окна движок звук не играет.
pub fn spotify_window(h: &AppHandle, open: bool) -> bool {
    if let Some(w) = h.get_webview_window("spotify") {
        let _ = w.destroy();
    }
    if !open {
        return true;
    }
    let h = h.clone();
    tauri::async_runtime::spawn(async move {
        tokio_sleep(150).await; // прошлое окно успевает закрыться
        let mut b = WebviewWindowBuilder::new(&h, "spotify", WebviewUrl::App("spotify.html".into()))
            .title("Undertone · Spotify")
            .inner_size(320.0, 200.0)
            .position(-32000.0, -32000.0)
            .decorations(false)
            .skip_taskbar(true)
            .focused(false)
            .use_https_scheme(true)
            .data_directory(data_dir().join("webview-spotify"));
        if cfg!(windows) {
            b = b.additional_browser_args("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion --autoplay-policy=no-user-gesture-required");
        }
        if let Err(e) = b.build() {
            warn(format!("Окно плеера Spotify: {e}"));
        }
    });
    true
}
pub fn restart(h: &AppHandle, mut args: Vec<String>) {
    if IN_TRAY.load(Relaxed) {
        args.push("--tray".into());
    }
    let exe = app_dir().join(if cfg!(windows) { "Undertone.exe" } else { "Undertone" });
    info(format!("Перезапуск: {args:?}"));
    match std::process::Command::new(exe).current_dir(app_dir()).args(args).spawn() {
        Ok(_) => quit(h),
        Err(e) => warn(format!("Не удалось перезапуститься: {e}")),
    }
}

// ────────── трей ──────────

static TRAY_PLAY: Mutex<Option<MenuItem<Wry>>> = Mutex::new(None);
fn tray(h: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str, text: &str| MenuItem::with_id(h, id, text, true, None::<&str>);
    let (show, play, next, like, mini, exit) = (item("show", "Открыть Undertone")?, item("play", "Играть")?, item("next", "Следующий")?, item("like", "Нравится")?, item("mini", "Мини-плеер")?, item("quit", "Выйти")?);
    let sep = || PredefinedMenuItem::separator(h);
    let menu = Menu::with_items(h, &[&show, &sep()?, &play, &next, &like, &sep()?, &mini, &sep()?, &exit])?;
    *TRAY_PLAY.lock() = Some(play);
    let mut b = TrayIconBuilder::with_id("main").tooltip("Undertone").menu(&menu).show_menu_on_left_click(false);
    if let Some(i) = h.default_window_icon() {
        b = b.icon(i.clone());
    }
    b.on_menu_event(|h, e| match e.id().as_ref() {
        "show" => show_main(h),
        "play" => send("toggle", json!({})),
        "next" => send("next", json!({})),
        "like" => send("like", json!({})),
        "mini" => toggle_mini(h),
        "quit" => quit(h),
        _ => {}
    })
    .on_tray_icon_event(|t, e| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            show_main(t.app_handle())
        }
    })
    .build(h)?;
    Ok(())
}
pub fn now_playing(h: &AppHandle, np: &NowPlaying) {
    static LAST: Mutex<(String, bool)> = Mutex::new((String::new(), false));
    #[cfg(windows)]
    crate::smtc::update(np);
    let title = np.track.as_ref().map(|t| format!("{} — {}", t.artists_text(), t.full_title())).unwrap_or_else(|| "Undertone".into());
    {
        let mut l = LAST.lock();
        if l.0 == title && l.1 == np.playing {
            return;
        }
        *l = (title.clone(), np.playing);
    }
    if let Some(t) = h.tray_by_id("main") {
        // подсказка трея в Windows не длиннее 127 знаков
        let _ = t.set_tooltip(Some(title.chars().take(120).collect::<String>()));
    }
    if let Some(p) = &*TRAY_PLAY.lock() {
        let _ = p.set_text(if np.playing { "Пауза" } else { "Играть" });
    }
    if let Some(w) = h.get_webview_window("main") {
        let _ = w.set_title(&title);
    }
}

// ────────── глобальные клавиши ──────────

const KEYS: [(&str, &str); 8] = [
    ("PlayPause", "Ctrl+Alt+Space"),
    ("Next", "Ctrl+Alt+Right"),
    ("Previous", "Ctrl+Alt+Left"),
    ("Like", "Ctrl+Alt+L"),
    ("VolumeUp", "Ctrl+Alt+Up"),
    ("VolumeDown", "Ctrl+Alt+Down"),
    ("ShowWindow", "Ctrl+Alt+U"),
    ("MiniPlayer", "Ctrl+Alt+M"),
];
static BOUND: Mutex<Vec<(u32, &'static str)>> = Mutex::new(vec![]);
/// «Ctrl+Alt+D1» версии на C# и «Ctrl+Alt+1» — одно и то же.
fn parse_combo(s: &str) -> Option<Shortcut> {
    let fixed: Vec<String> = s
        .split('+')
        .map(|p| match p.trim() {
            "Win" => "Super".into(),
            "Ctrl" => "Control".into(),
            k if k.len() == 2 && k.starts_with('D') && k.as_bytes()[1].is_ascii_digit() => k[1..].into(),
            k => k.into(),
        })
        .collect();
    fixed.join("+").parse().ok()
}
fn apply_hotkeys(h: &AppHandle, s: &Settings) {
    let g = h.global_shortcut();
    let _ = g.unregister_all();
    let mut bound = vec![];
    if s.global_hotkeys {
        for (name, default) in KEYS {
            let combo = s.hotkeys.get(name).map(String::as_str).unwrap_or(default);
            if combo.is_empty() {
                continue;
            }
            match parse_combo(combo) {
                Some(k) => match g.register(k) {
                    Ok(()) => bound.push((k.id(), name)),
                    Err(e) => warn(format!("Клавиши {combo} заняты другой программой: {e}")),
                },
                None => warn(format!("Непонятное сочетание: {combo}")),
            }
        }
    }
    *BOUND.lock() = bound;
}
fn hotkey(h: &AppHandle, s: &Shortcut) {
    let name = BOUND.lock().iter().find(|b| b.0 == s.id()).map(|b| b.1);
    match name {
        Some("PlayPause") => send("toggle", json!({})),
        Some("Next") => send("next", json!({})),
        Some("Previous") => send("prev", json!({})),
        Some("Like") => send("like", json!({})),
        Some("VolumeUp") => send("volumeBy", json!({"d": 0.05})),
        Some("VolumeDown") => send("volumeBy", json!({"d": -0.05})),
        Some("ShowWindow") => match h.get_webview_window("main") {
            Some(w) if w.is_focused().unwrap_or(false) => hide_main(h),
            _ => show_main(h),
        },
        Some("MiniPlayer") => toggle_mini(h),
        _ => {}
    }
}
pub fn setting_changed(h: &AppHandle, key: &str, s: &Settings) {
    if matches!(key, "GlobalHotkeys" | "Hotkeys") {
        apply_hotkeys(h, s);
    }
}

// ────────── автозапуск ──────────

#[cfg(windows)]
mod run_key {
    use winreg::{enums::*, RegKey};
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    fn command() -> String {
        format!("\"{}\" --tray", std::env::current_exe().unwrap_or_default().display())
    }
    pub fn get() -> Option<String> {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(KEY).ok()?.get_value("Undertone").ok()
    }
    pub fn set(on: bool) -> std::io::Result<()> {
        let k = RegKey::predef(HKEY_CURRENT_USER).create_subkey(KEY)?.0;
        if on { k.set_value("Undertone", &command()) } else { k.delete_value("Undertone").or(Ok(())) }
    }
    /// После переноса папки путь в реестре мог устареть.
    pub fn refresh() {
        if get().is_some_and(|c| !c.is_empty() && !c.eq_ignore_ascii_case(&command())) {
            let _ = set(true);
        }
    }
}
fn refresh_autostart() {
    #[cfg(windows)]
    run_key::refresh();
}

// ────────── команды интерфейса ──────────

pub async fn shell(h: &AppHandle, what: &str, arg: Value) -> Result<Value, String> {
    use tauri_plugin_dialog::DialogExt;
    use tauri_plugin_opener::OpenerExt;
    let path = |p: Option<tauri_plugin_dialog::FilePath>| json!(p.and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().into_owned()));
    let h = h.clone();
    Ok(match what {
        "ready" => {
            if !IN_TRAY.load(Relaxed) {
                if let Some(w) = h.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            Value::Null
        }
        "main" => {
            if h.get_webview_window("mini").is_some() { toggle_mini(&h) } else { show_main(&h) }
            Value::Null
        }
        "mini" => {
            toggle_mini(&h);
            Value::Null
        }
        "party" => {
            toggle_party(&h);
            Value::Null
        }
        "minimize" => {
            if let Some(w) = h.get_webview_window("main") {
                let _ = w.minimize();
            }
            Value::Null
        }
        "pick-folder" => tauri::async_runtime::spawn_blocking(move || path(h.dialog().file().set_title("Папка с музыкой").blocking_pick_folder())).await.map_err(|e| e.to_string())?,
        "pick-file" => tauri::async_runtime::spawn_blocking(move || path(h.dialog().file().set_title("Где лежит soloist.exe").add_filter("Программа", &["exe"]).blocking_pick_file())).await.map_err(|e| e.to_string())?,
        "dj_stems_choose" => {
            let app=core().cloned().ok_or("Ядро не готово")?;
            let view=app.dj_view();
            if view["stems"]["eligible"].as_bool()!=Some(true){return Ok(json!({"ok":false,"message":"Для текущего трека нельзя подключить дорожки"}));}
            let expected=view["cur"]["track"]["Id"].as_str().ok_or("Текущий трек отсутствует")?.to_owned();
            let selected=tauri::async_runtime::spawn_blocking(move||{
                let extensions=&["wav","flac","mp3","ogg","m4a","aac","opus"];
                let instrumental=h.dialog().file().set_title("Выбери инструментальную дорожку текущего трека").add_filter("Аудиофайл",extensions).blocking_pick_file()?.into_path().ok()?;
                let vocals=h.dialog().file().set_title("Выбери отдельную вокальную дорожку того же трека").add_filter("Аудиофайл",extensions).blocking_pick_file()?.into_path().ok()?;
                Some((instrumental,vocals))
            }).await.map_err(|_|"Не удалось открыть выбор дорожек")?;
            match selected{
                None=>json!({"ok":false,"canceled":true}),
                Some((instrumental,vocals))=>match app.dj_bind_stems(&expected,instrumental,vocals).await{
                    Ok(())=>json!({"ok":true}),
                    Err(_)=>json!({"ok":false,"message":"Не удалось подключить дорожки. Проверь, что это две отдельные записи текущего трека."})
                }
            }
        }
        "dj_stems_clear" => {
            let app=core().ok_or("Ядро не готово")?;
            app.dj_clear_stems();
            json!({"ok":true})
        }

        "save-image" => {
            use base64::Engine;
            let data = base64::engine::general_purpose::STANDARD.decode(arg["data"].as_str().unwrap_or("")).map_err(|e| e.to_string())?;
            let name = arg["name"].as_str().unwrap_or("Undertone.png").to_string();
            tauri::async_runtime::spawn_blocking(move || {
                let p = h.dialog().file().set_file_name(name).add_filter("Картинка", &["png"]).blocking_save_file();
                match p.and_then(|p| p.into_path().ok()) {
                    Some(p) => std::fs::write(p, data).map(|_| json!(true)).map_err(|e| e.to_string()),
                    None => Ok(json!(false)),
                }
            })
            .await
            .map_err(|e| e.to_string())??
        }
        "open-folder" => {
            let dir = match arg.as_str() {
                Some("cache") => core().map(|a| a.cache.dir.clone()).unwrap_or_default(),
                Some("logs") => log_dir(),
                _ => data_dir().to_path_buf(),
            };
            h.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())?;
            Value::Null
        }
        "autostart" => {
            #[cfg(windows)]
            {
                if let Some(on) = arg.as_bool() {
                    run_key::set(on).map_err(|e| e.to_string())?;
                }
                json!(run_key::get().is_some_and(|v| !v.is_empty()))
            }
            #[cfg(not(windows))]
            {
                let _ = arg;
                json!(false)
            }
        }
        _ => return Err(format!("нет действия {what}")),
    })
}
