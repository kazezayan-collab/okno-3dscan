// «3D SCAN · Окно врача» (А7, вариант А утверждён 23.11).
// Маленькая программа для Windows: окно 340 px у правого края экрана, всегда поверх окон, запускается при включении компьютера.
// 0.3.1: окно лежит у правого края поверх других окон (без боковой панели AppBar — значки рабочего стола не двигаются).
// 0.5.1 — замечания проверки безопасности 29.11 (печать/PDF и обычная форма — в браузере, системе — только https/mailto/tel, буфер очищается через 2 мин, адрес сервера от сайта не принимается).
// 0.5.0 (последняя версия для проверки Microsoft, 29.11): стартовая страница внутри программы ждёт интернет
// (dist/index.html, dist/mini.html), «Обновить окно» и версия в меню, версия и канал (store / exe / mac) в User-Agent,
// команды okno://reload и okno://browser. Дальше окно меняется только сайтом.
// Внутри — страница сайта vidzhet.php (обновляется вместе с сайтом). Любые другие страницы (там могут быть ФИО пациентов)
// и сервер снимков открываются в обычном браузере, не в окне.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_notification::NotificationExt;
use std::sync::atomic::{AtomicU32, Ordering};

mod srv;
mod view;

const HOST: &str = "napravlenie-3d-scan.kz";
const START: &str = "https://napravlenie-3d-scan.kz/vidzhet.php";
// 0.4.0: размеры по умолчанию; сайт может их менять командами okno://width и okno://size (без новой версии программы).
const WIDTH: u32 = 340;
// Свёрнутое окно — маленькое окно в правом нижнем углу (логические пиксели), страница сайта vidzhet.php?mini=1.
const MINI: &str = "https://napravlenie-3d-scan.kz/vidzhet.php?mini=1";
const MINI_W: u32 = 260;
const MINI_H: u32 = 128;
const MINI_GAP: f64 = 12.0;
static MAIN_W: AtomicU32 = AtomicU32::new(WIDTH);
static TAB_W: AtomicU32 = AtomicU32::new(MINI_W);
static TAB_H: AtomicU32 = AtomicU32::new(MINI_H);
const NEW_REF: &str = "https://napravlenie-3d-scan.kz/index.php?new=1&w=1";
// Страницы, которые открываются в самом окне. Остальное — в браузере.
// 0.4.0: плюс любые страницы /okno/… и vidzhet*.php — новые экраны окна (план, рейтинг и т. п.) добавляются сайтом,
// без новой версии программы. На этих страницах, как и в vidzhet.php, не показывать ФИО пациентов.
// 0.5.1 (проверка безопасности 29.11): печать и PDF (на листе ФИО пациента) — всегда в браузере, не в окне;
// index.php — только форма для окна (?w=1 или new=1&w=1), обычная форма с подсказками ФИО — в браузере.
const IN_WINDOW: &[&str] = &["/vidzhet.php", "/vrach.php"];
// Метка в User-Agent: страница понимает, что открыта в окне (ссылки «в браузере» ведёт сюда же, а окно отдаёт их браузеру).
// 0.4.0: «3DSCAN-Okno/1.1» — сайт знает, что программа понимает команды okno://size, width, notify, tip, fold, hide.
// 0.5.0: «3DSCAN-Okno/1.2 (0.5.0; store)» — плюс reload и browser; в скобках версия программы и откуда поставлена
// (store — Microsoft Store, обновляется сам; exe — установщик с сайта; mac). Сайт по ней подсказывает обновить .exe.
const UA_BASE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0 3DSCAN-Okno/1.3";   // 0.6.0: 1.3 — понимает okno://srv с f/sn/d (сервер снимков), pickroot, pickviewer, pickrdp
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn channel() -> &'static str {
    if packaged() {
        "store"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "exe"
    }
}
fn user_agent() -> String {
    format!("{UA_BASE} ({VERSION}; {})", channel())
}
// Стартовые страницы внутри программы (dist/): ждут связи с сайтом и сами открывают окно.
fn local_url(file: &str) -> Option<tauri::Url> {
    #[cfg(windows)]
    let base = "http://tauri.localhost/";
    #[cfg(not(windows))]
    let base = "tauri://localhost/";
    format!("{base}{file}").parse().ok()
}
fn is_local(url: &tauri::Url) -> bool {
    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
}

fn in_window(url: &tauri::Url) -> bool {
    let p = url.path();
    let form = p == "/index.php" && url.query_pairs().any(|(k, v)| k == "w" && v == "1");
    url.scheme() == "https" && url.host_str() == Some(HOST)
        && (form || IN_WINDOW.contains(&p) || p.starts_with("/okno/") || (p.starts_with("/vidzhet") && p.ends_with(".php")))
}
// 0.5.1: системе отдаём только обычные ссылки (https, почта, телефон) — не file://, \\сервер, ms-… и т. п.
fn to_browser(app: &AppHandle, url: &tauri::Url) {
    if matches!(url.scheme(), "https" | "mailto" | "tel") {
        let _ = app.opener().open_url(url.as_str(), None::<&str>);
    }
}

// 0.4.0: команды сайта окну — ссылка или переход страницы на okno://… (страница остаётся на месте).
//   okno://open, okno://show — развернуть; okno://new — развернуть и открыть «Новое направление»;
//   okno://fold — свернуть в маленькое окно; okno://hide — скрыть (значок у часов остаётся);
//   okno://size?w=260&h=128 — размер маленького окна (200–640 × 80–640, логические точки);
//   okno://width?w=340 — ширина большого окна (280–560);
//   okno://notify?t=Заголовок&b=Текст — уведомление Windows / macOS (без ФИО пациентов!);
//   okno://tip?t=Текст — подпись значка у часов; okno://srv?… — открыть сервер снимков (как раньше);
//   0.5.0: okno://reload — открыть окно заново (через стартовую страницу); okno://browser?u=https://napravlenie-3d-scan.kz/…
//   — открыть страницу сайта в обычном браузере (только наш сайт).
fn command(app: &AppHandle, url: &tauri::Url) {
    let q = |k: &str| url.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.into_owned());
    let num = |k: &str, lo: u32, hi: u32| q(k).and_then(|v| v.trim().parse::<u32>().ok()).map(|n| n.clamp(lo, hi));
    match url.host_str() {
        Some("srv") => {
            if let Err(msg) = srv::open(app, url) {
                app.dialog().message(msg).kind(MessageDialogKind::Warning).title("3D SCAN").show(|_| {});
            }
        }
        Some("open") | Some("show") => show(app),
        Some("new") => {
            show(app);
            if let (Some(w), Ok(u)) = (app.get_webview_window("main"), NEW_REF.parse()) {
                let _ = w.navigate(u);
            }
        }
        Some("fold") => collapse(app),
        Some("hide") => hide(app),
        Some("size") => {
            if let Some(n) = num("w", 200, 640) { TAB_W.store(n, Ordering::Relaxed); }
            if let Some(n) = num("h", 80, 640) { TAB_H.store(n, Ordering::Relaxed); }
            place_mini(app);
        }
        Some("width") => {
            if let Some(n) = num("w", 280, 560) { MAIN_W.store(n, Ordering::Relaxed); }
            if let Some(w) = app.get_webview_window("main") {
                if w.is_visible().unwrap_or(false) { dock(&w); }
            }
        }
        Some("notify") => {
            let t: String = q("t").unwrap_or_else(|| "3D SCAN".to_string()).chars().take(80).collect();
            let b: String = q("b").unwrap_or_default().chars().take(200).collect();
            let _ = app.notification().builder().title(t).body(b).show();
        }
        Some("reload") => reload(app),
        Some("browser") => {
            if let Some(u) = q("u").and_then(|v| v.parse::<tauri::Url>().ok()) {
                if u.scheme() == "https" && u.host_str() == Some(HOST) {
                    let _ = app.opener().open_url(u.as_str(), None::<&str>);
                }
            }
        }
        // 0.6.0: настройки из окна (сайт показывает кнопки) — выбор делает человек в стандартном окне Windows.
        Some("pickroot") => {
            let app2 = app.clone();
            picker(app).set_title("Папка снимков на этом компьютере").pick_folder(move |f| {
                if let Some(f) = f.and_then(|x| x.into_path().ok()) { let mut c = srv::load(&app2); c.snap_root = Some(f.to_string_lossy().into_owned()); srv::save(&app2, &c); after_pick(&app2); }
            });
        }
        Some("pickviewer") => {
            let app2 = app.clone();
            // 0.6.3: на Mac программа — .app.
            picker(app).add_filter("Программа", if cfg!(target_os = "macos") { &["app"] } else { &["exe"] }).set_title("Программа просмотра снимков").pick_file(move |f| {
                if let Some(f) = f.and_then(|x| x.into_path().ok()) { let mut c = srv::load(&app2); c.viewer = Some(f.to_string_lossy().into_owned()); srv::save(&app2, &c); after_pick(&app2); }
            });
        }
        Some("pickrdp") => {
            let app2 = app.clone();
            picker(app).add_filter("Подключение к удалённому рабочему столу", &["rdp"]).set_title("Файл сервера снимков").pick_file(move |f| {
                if let Some(f) = f.and_then(|x| x.into_path().ok()) { let mut c = srv::load(&app2); c.rdp = Some(f.to_string_lossy().into_owned()); srv::save(&app2, &c); after_pick(&app2); }
            });
        }
        // 0.6.0: запас — программа просмотра по выбору врача, проверка установленных программ, «что умеет окно».
        Some("view") => view::view(app, url),
        Some("detect") => view::detect(app, url),
        Some("probe") => view::probe(app, url),   // 0.6.8: КТ / DICOM для «Открыть»
        Some("info") => view::info(app, url, VERSION, channel()),
        Some("tip") => {
            let t: String = q("t").unwrap_or_else(|| "3D SCAN · Направления".to_string()).chars().take(120).collect();
            if let Some(tr) = app.tray_by_id("main") {
                let _ = tr.set_tooltip(Some(t));
            }
        }
        _ => {}
    }
}

#[cfg(windows)]
mod pkg {
    // 0.3.0: версия из Microsoft Store (пакет MSIX). У такой программы есть «удостоверение пакета»;
    // запись автозапуска в реестр в пакете не работает — вместо неё задача StartupTask из store/AppxManifest.xml.
    use windows::core::{HSTRING, PWSTR};
    use windows::ApplicationModel::{StartupTask, StartupTaskState};
    use windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    const TASK: &str = "OknoStartup";

    pub fn packaged() -> bool {
        let mut len = 0u32;
        unsafe { GetCurrentPackageFullName(&mut len, PWSTR::null()) != APPMODEL_ERROR_NO_PACKAGE }
    }
    // Вызовы Windows Runtime — в отдельном потоке (MTA), чтобы не ждать на потоке окна.
    fn run<T: Send + 'static>(f: impl FnOnce() -> windows::core::Result<T> + Send + 'static) -> Option<T> {
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            f().ok()
        })
        .join()
        .ok()
        .flatten()
    }
    fn task() -> windows::core::Result<StartupTask> {
        StartupTask::GetAsync(&HSTRING::from(TASK))?.get()
    }
    pub fn is_enabled() -> bool {
        run(|| {
            let s = task()?.State()?;
            Ok(s == StartupTaskState::Enabled || s == StartupTaskState::EnabledByPolicy)
        })
        .unwrap_or(false)
    }
    pub fn set(on: bool) {
        let _ = run(move || {
            let t = task()?;
            if on {
                t.RequestEnableAsync()?.get()?;
            } else {
                t.Disable()?;
            }
            Ok(())
        });
    }
}

/// Программа поставлена из Microsoft Store (MSIX).
pub fn packaged() -> bool {
    #[cfg(windows)]
    {
        pkg::packaged()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn auto_on(app: &AppHandle) -> bool {
    #[cfg(windows)]
    {
        if pkg::packaged() {
            return pkg::is_enabled();
        }
    }
    app.autolaunch().is_enabled().unwrap_or(false)
}

fn auto_set(app: &AppHandle, on: bool) {
    #[cfg(windows)]
    {
        if pkg::packaged() {
            pkg::set(on);
            return;
        }
    }
    let _ = if on { app.autolaunch().enable() } else { app.autolaunch().disable() };
}

// 0.3.1 (28.11, «Поверх, без сдвига»): окно лежит у правого края поверх других окон и НЕ закрепляется как боковая
// панель Windows (AppBar). Раньше панель сужала рабочую область на 340 точек — Windows переставлял значки на рабочем столе
// при каждом разворачивании и сворачивании. Теперь значки и программы клиники на месте; окно легко свернуть в маленькое.
// На Mac так было и раньше: у правого края рабочей области (под строкой меню, над Dock) на всю её высоту.
fn dock(w: &WebviewWindow) {
    let mon = w.current_monitor().ok().flatten().or_else(|| w.app_handle().primary_monitor().ok().flatten());
    if let Some(m) = mon {
        let a = m.work_area();
        let wpx = (MAIN_W.load(Ordering::Relaxed) as f64 * m.scale_factor()).round() as i32;
        let _ = w.set_size(tauri::PhysicalSize::new(wpx as u32, a.size.height));
        let _ = w.set_position(tauri::PhysicalPosition::new(a.position.x + a.size.width as i32 - wpx, a.position.y));
    }
}
// Боковой панели больше нет — снимать нечего (вызовы оставлены, чтобы не трогать порядок действий).
fn undock(_w: &WebviewWindow) {}
fn show(app: &AppHandle) {
    if let Some(t) = app.get_webview_window("tab") {
        let _ = t.hide();
    }
    if let Some(w) = app.get_webview_window("main") {
        // 0.3.1: сначала ставим окно у правого края (пока оно скрыто), потом показываем — иначе окно появлялось
        // на прошлом месте и прыгало к краю («Развернуть» открывало окно не всегда в одном месте).
        dock(&w);
        let _ = w.show();
        let _ = w.set_focus();
    }
}
fn hide(app: &AppHandle) {
    if let Some(t) = app.get_webview_window("tab") {
        let _ = t.hide();
    }
    if let Some(w) = app.get_webview_window("main") {
        undock(&w);
        let _ = w.hide();
    }
}
// v0.2 (25.11, вариант Б): «Свернуть» — большое окно прячется, в правом нижнем углу (над часами) остаётся маленькое окно:
// «Снимки готовы», «Ждём пациента», «Развернуть», «+ Направление». Программа клиники на это время получает всю ширину экрана.
fn collapse(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    // 0.3.1: рабочая область берётся без боковой панели (её больше нет) — маленькое окно встаёт точно в правый нижний угол.
    // Раньше область бралась, пока панель занимала 340 точек справа, и окно вставало левее угла (Windows 10, проверка 27.11).
    undock(&w);
    let _ = w.hide();
    place_mini(app);
    let Some(t) = app.get_webview_window("tab") else { return };
    // 0.6.6: маленькое окно уже загружено — показываем сразу и просим сайт обновить цифры (без новой загрузки страницы:
    // на слабых ноутбуках и медленном интернете сворачивание было долгим). Не загружено — через mini.html, как раньше.
    let loaded = t.url().map(|u| u.as_str().starts_with(MINI)).unwrap_or(false);
    if loaded {
        let _ = t.eval("window.oknoMiniRefresh && window.oknoMiniRefresh()");
    } else if let Some(u) = local_url("mini.html").or_else(|| MINI.parse().ok()) {
        let _ = t.navigate(u);
    }
    let _ = t.show();
}
// 0.6.4: окно выбора файла/папки — поверх окна программы и сразу. На Mac программа работает без значка в Dock
// (ActivationPolicy::Accessory), и отдельное окно выбора появлялось только после следующего нажатия в окне.
fn picker(app: &AppHandle) -> tauri_plugin_dialog::FileDialogBuilder<tauri::Wry> {
    let b = app.dialog().file();
    match app.get_webview_window("main") {
        Some(w) => { let _ = w.show(); let _ = w.set_focus(); b.set_parent(&w) }
        None => b,
    }
}
// 0.6.4: после выбора — страница в окне обновляется, и сайт сразу видит новую папку снимков / программу (okno://info).
// Раньше это происходило только после перезапуска программы.
fn after_pick(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") { let _ = w.eval("location.reload()"); }
}
// 0.5.0: «Обновить окно» — большое окно открывается заново через стартовую страницу (если нет интернета — ждёт его).
fn reload(app: &AppHandle) {
    if let (Some(w), Some(u)) = (app.get_webview_window("main"), local_url("index.html")) {
        let _ = w.navigate(u);
    }
}
// Маленькое окно — в правый нижний угол рабочей области, размер — как задал сайт (по умолчанию 260×128).
fn place_mini(app: &AppHandle) {
    let Some(t) = app.get_webview_window("tab") else { return };
    let mon = app.get_webview_window("main").and_then(|w| w.current_monitor().ok().flatten()).or_else(|| app.primary_monitor().ok().flatten());
    let Some(m) = mon else { return };
    let a = m.work_area();
    let s = m.scale_factor();
    let tw = (TAB_W.load(Ordering::Relaxed) as f64 * s).round() as i32;
    let th = (TAB_H.load(Ordering::Relaxed) as f64 * s).round() as i32;
    let g = (MINI_GAP * s).round() as i32;
    let _ = t.set_size(tauri::PhysicalSize::new(tw as u32, th as u32));
    let _ = t.set_position(tauri::PhysicalPosition::new(a.position.x + a.size.width as i32 - tw - g, a.position.y + a.size.height as i32 - th - g));
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            // 0.6.0: скачанные для просмотра снимки (данные пациентов) — удалить старше 7 дней.
            { let h = app.handle().clone(); std::thread::spawn(move || view::cleanup(&h, 7)); }
            let handle = app.handle().clone();
            let ua = user_agent();
            // 0.5.0: окно открывается со стартовой страницы внутри программы (ждёт интернет), она сама переходит на START.
            let _ = START;
            let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("3D SCAN · Направления")
                .inner_size(WIDTH as f64, 800.0)
                .resizable(false)
                .maximizable(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .user_agent(&ua)
                .on_navigation(move |url| {
                    if in_window(url) || is_local(url) {
                        return true;
                    }
                    // Команды окну (okno://srv — открыть снимок на сервере снимков, okno://fold, okno://notify и др.).
                    if url.scheme() == "okno" {
                        command(&handle, url);
                        return false;
                    }
                    to_browser(&handle, url);
                    false
                })
                .build()?;
            dock(&win);

            // Маленькое окно (свёрнутое): страница сайта vidzhet.php?mini=1, кнопки ведут на okno://open и okno://new.
            let h_tab = app.handle().clone();
            WebviewWindowBuilder::new(app, "tab", WebviewUrl::App("mini.html".into()))
                .title("3D SCAN")
                .inner_size(MINI_W as f64, MINI_H as f64)
                .user_agent(&ua)
                .decorations(false)
                .resizable(false)
                .maximizable(false)
                .minimizable(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .visible(false)
                .focused(false)
                .on_navigation(move |url| {
                    if url.scheme() == "okno" {
                        command(&h_tab, url);
                        return false;
                    }
                    if in_window(url) || is_local(url) {
                        return true;
                    }
                    to_browser(&h_tab, url);
                    false
                })
                .build()?;
            #[cfg(target_os = "macos")]
            {
                // Без значка в Dock (окно и значок в строке меню), окно видно на всех рабочих столах.
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
                let _ = win.set_visible_on_all_workspaces(true);
            }

            // Автозапуск включается при первом запуске; дальше — как выберет врач в меню значка.
            let mark = app.path().app_config_dir()?.join("first-run-done");
            if !mark.exists() {
                auto_set(app.handle(), true);
                if let Some(dir) = mark.parent() { let _ = std::fs::create_dir_all(dir); }
                let _ = std::fs::write(&mark, b"1");
            }

            // Значок у часов: показать, поверх окон, автозапуск, выход.
            let i_show = MenuItem::with_id(app, "show", "Показать окно", true, None::<&str>)?;
            let i_fold = MenuItem::with_id(app, "fold", "Свернуть в маленькое окно", true, None::<&str>)?;
            let i_hide = MenuItem::with_id(app, "hide", "Скрыть окно", true, None::<&str>)?;
            let i_top = CheckMenuItem::with_id(app, "top", "Поверх всех окон", true, true, None::<&str>)?;
            let i_auto = CheckMenuItem::with_id(app, "auto", "Запускать при включении", true, auto_on(app.handle()), None::<&str>)?;
            let i_rdp = MenuItem::with_id(app, "rdp", "Файл сервера снимков…", true, None::<&str>)?;
            let i_reload = MenuItem::with_id(app, "reload", "Обновить окно", true, None::<&str>)?;
            let ver = format!("Версия {VERSION} ({})", match channel() { "store" => "Microsoft Store", "mac" => "Mac", _ => "установщик" });
            let i_ver = MenuItem::with_id(app, "ver", ver, false, None::<&str>)?;
            let i_quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&i_show, &i_fold, &i_hide, &i_reload, &i_top, &i_auto, &i_rdp, &i_ver, &i_quit])?;
            let (top, auto) = (i_top.clone(), i_auto.clone());
            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("3D SCAN · Направления")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, e| match e.id.as_ref() {
                    "show" => show(app),
                    "fold" => collapse(app),
                    "hide" => hide(app),
                    "reload" => {
                        reload(app);
                        show(app);
                    }
                    "top" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.set_always_on_top(top.is_checked().unwrap_or(true));
                        }
                    }
                    "auto" => {
                        auto_set(app, auto.is_checked().unwrap_or(false));
                        let _ = auto.set_checked(auto_on(app)); // Windows может не дать включить (выключено пользователем в Диспетчере задач)
                    }
                    "rdp" => {
                        // Выбрать файл подключения к серверу снимков (.rdp). По умолчанию — «3D Scan.rdp» на рабочем столе.
                        let app2 = app.clone();
                        picker(app).add_filter("Подключение к удалённому рабочему столу", &["rdp"]).set_title("Файл сервера снимков")
                            .pick_file(move |f| {
                                if let Some(f) = f.and_then(|x| x.into_path().ok()) {
                                    let mut c = srv::load(&app2);
                                    c.rdp = Some(f.to_string_lossy().into_owned());
                                    srv::save(&app2, &c);
                                    after_pick(&app2);
                                }
                            });
                    }
                    "quit" => {
                        if let Some(w) = app.get_webview_window("main") { undock(&w); }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        show(tray.app_handle());
                    }
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|w, e| match e {
            // Крестик не закрывает программу: окно прячется, значок остаётся у часов.
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                hide(w.app_handle());
            }
            // Кнопка «Свернуть» (—) в заголовке окна: вместо панели задач — маленькое окно в правом нижнем углу.
            WindowEvent::Resized(_) if w.label() == "main" && w.is_minimized().unwrap_or(false) => {
                let _ = w.unminimize();
                collapse(w.app_handle());
            }
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("не удалось запустить окно 3D SCAN");
}
