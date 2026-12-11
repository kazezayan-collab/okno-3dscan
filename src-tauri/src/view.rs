// 0.6.0 (01.12): «запас» — сайт управляет окном командами, программа переставляется редко.
//
// Команды сайта (переход страницы на okno://…, страница остаётся на месте):
//   okno://info?cb=fn              — ответ fn({ver, channel, os, ua, roots, viewer, rdp, features}) — что умеет эта программа;
//   okno://detect?cb=fn&c=[…]      — какие программы просмотра установлены: c = [{"id":"radiant","paths":["%ProgramFiles%\\RadiAntViewer64bit\\RadiAntViewer.exe"]}]
//                                    → fn({"radiant":"C:\\…\\RadiAntViewer.exe", "weasis":""});
//   okno://probe?f=&sn=&d=&cb=fn   — 0.6.8: что лежит на этом сервере для снимка → fn({"ct":true,"dicom":false}) (только да/нет, без путей и ФИО);
//   okno://view?…                  — открыть снимок выбранной программой:
//        id=   номер снимка (папка кэша), src=local|dl|cache, dl= https-ссылка (только наш сайт), zip=1 — распаковать,
//        f/sn/d — найти папку на сервере снимков (как okno://srv), how=folder|file|proto|explorer,
//        exe=  JSON-список путей программы (или "cfg" — выбранная в настройках), args= JSON-список аргументов с {path},
//        proto= ссылка программы (weasis://…{url}…), keep= сколько дней хранить скачанное (1–30), cb= fn для хода работы.
//
// Защита (не зависит от сайта): скачивание — только https с нашего домена; запускаются только .exe из Program Files,
// LocalAppData\Programs или выбранные человеком в настройках; аргументы — без командной строки (каждый отдельно,
// только безопасные символы, {path} — путь к снимку в кэше); ссылки программ — только из разрешённого списка схем;
// распаковка без выхода из папки кэша; скачанные снимки удаляются через keep дней (данные пациентов).
use crate::srv;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;

const HOSTS: &[&str] = &["napravlenie-3d-scan.kz"];
const SCHEMES: &[&str] = &["weasis", "weasis-dicomizer"];
const MAX_DL: u64 = 4 * 1024 * 1024 * 1024; // 4 ГБ на снимок
pub const FEATURES: &[&str] = &["srv-local", "view", "detect", "dl", "zip", "proto", "cache", "pickroot", "pickviewer", "pickrdp", "info", "morita", "warm", "reg", "probe", "kod", "kodall"];

fn cb_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.chars().next().map(|c| c.is_ascii_alphabetic() || c == '_').unwrap_or(false)
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}
/// Ответ странице окна: window.fn(JSON). Имя функции — только буквы, цифры, точка, подчёркивание.
pub fn reply(app: &AppHandle, cb: &str, v: Value) {
    if !cb_ok(cb) { return; }
    if let Some(w) = app.get_webview_window("main") {
        let js = format!("try{{(window.{cb})&&window.{cb}({})}}catch(e){{}}", v);
        let _ = w.eval(&js);
    }
}

/// %ProgramFiles%, %ProgramFiles(x86)%, %LOCALAPPDATA%, %APPDATA% в путях от сайта.
fn expand(p: &str) -> String {
    let mut s = p.to_string();
    for (k, d) in [("%ProgramFiles%", "C:\\Program Files"), ("%ProgramFiles(x86)%", "C:\\Program Files (x86)")] {
        let v = std::env::var(k.trim_matches('%')).unwrap_or_else(|_| d.to_string());
        s = s.replace(k, &v);
    }
    for k in ["%LOCALAPPDATA%", "%APPDATA%", "%USERPROFILE%"] {
        if let Ok(v) = std::env::var(k.trim_matches('%')) { s = s.replace(k, &v); }
    }
    // 0.6.3: Mac — «~/Applications/…».
    if let (true, Ok(h)) = (s.starts_with("~/"), std::env::var("HOME")) { s = format!("{}{}", h, &s[1..]); }
    s
}
/// Mac: программа — папка .app.
/// 0.6.5: запущена ли программа Mac (.app) — по пути её исполняемых файлов.
fn app_running(app: &Path) -> bool {
    std::process::Command::new("/usr/bin/pgrep").arg("-f").arg(format!("{}/Contents/MacOS/", app.to_string_lossy()))
        .stdout(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}
fn is_app(p: &Path) -> bool { p.is_dir() && p.extension().map(|x| x.eq_ignore_ascii_case("app")).unwrap_or(false) }
/// Можно ли запускать: .exe, существует и лежит в папках установки программ (или выбран человеком в настройках).
fn exe_allowed(p: &Path, c: &srv::Cfg) -> bool {
    if !p.is_file() && !is_app(p) { return false; }
    if c.viewer.as_ref().map(|v| Path::new(v) == p).unwrap_or(false) { return true; }
    // 0.6.3: на Mac — программа .app из «Программ» (/Applications или ~/Applications).
    if cfg!(target_os = "macos") {
        let s = p.to_string_lossy();
        let home = std::env::var("HOME").map(|h| format!("{h}/Applications/")).unwrap_or_default();
        return is_app(p) && !s.contains("..") && (s.starts_with("/Applications/") || (!home.is_empty() && s.starts_with(&home)));
    }
    let ext_ok = p.extension().map(|x| x.eq_ignore_ascii_case("exe")).unwrap_or(false);
    let s = p.to_string_lossy().to_lowercase();
    if s.contains("..") { return false; }
    let mut roots: Vec<String> = vec![expand("%ProgramFiles%").to_lowercase(), expand("%ProgramFiles(x86)%").to_lowercase()];
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        let l = l.to_lowercase();
        roots.push(format!("{l}\\programs"));
        // 0.6.7 (сервер Астаны 07.12): RadiAnt без прав администратора ставится в %LOCALAPPDATA%\RadiAntViewer64bit — только эти папки.
        for d in ["radiantviewer64bit", "radiantviewer32bit"] { roots.push(format!("{l}\\{d}")); }
    }
    ext_ok && roots.iter().any(|r| !r.is_empty() && s.starts_with(&(r.clone() + "\\")))
}
fn find_exe(list: &[String], c: &srv::Cfg) -> Option<PathBuf> {
    for p in list {
        if p == "cfg" { if let Some(v) = srv::viewer_path(c) { return Some(v); } continue; }
        if p.starts_with('@') { continue; }   // 0.6.7: «@snap» — программа в папке снимка (Morita), ищется при открытии
        let pb = PathBuf::from(expand(p));
        if exe_allowed(&pb, c) { return Some(pb); }
    }
    // 0.6.7 (06.12): программа установлена в другую папку (например, D:\Cybermed) — ищем по имени файла в реестре Windows
    // (HKLM\…\App Paths — его пишет только установщик с правами администратора).
    #[cfg(windows)]
    for p in list {
        let name = Path::new(&expand(p)).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(pb) = reg_app_path(&name) { return Some(pb); }
    }
    None
}

/// 0.6.7: путь программы из реестра HKLM App Paths (reg.exe без окна). Только .exe и только существующий файл.
#[cfg(windows)]
fn reg_app_path(name: &str) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    if name.is_empty() || !name.to_lowercase().ends_with(".exe") || !name.chars().all(|c| c.is_ascii_alphanumeric() || "._- ".contains(c)) { return None; }
    let key = format!("HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{name}");
    let out = std::process::Command::new("reg").args(["query", &key, "/ve"]).creation_flags(0x0800_0000).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text.lines().find(|l| l.contains("REG_SZ") || l.contains("REG_EXPAND_SZ"))?;
    let val = line.splitn(2, "REG_").nth(1)?.splitn(2, "SZ").nth(1)?.trim().trim_matches('"').to_string();
    let pb = PathBuf::from(expand(&val));
    let ok = pb.is_file() && pb.extension().map(|x| x.eq_ignore_ascii_case("exe")).unwrap_or(false) && !val.contains("..");
    if ok { Some(pb) } else { None }
}

/// 0.6.7: запущена ли программа Windows (по имени .exe) — для «тёплого» запуска Weasis.
#[cfg(windows)]
fn win_running(exe: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    let name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if name.is_empty() { return false; }
    std::process::Command::new("tasklist").args(["/FI", &format!("IMAGENAME eq {name}"), "/NH"]).creation_flags(0x0800_0000).output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains(&name.to_lowercase())).unwrap_or(false)
}

/// okno://detect — какие программы есть на этом компьютере (только проверка наличия файла).
pub fn detect(app: &AppHandle, url: &tauri::Url) {
    let qp = |k: &str| url.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.into_owned());
    let cb = qp("cb").unwrap_or_default();
    let c = srv::load(app);
    let list: Value = qp("c").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
    let mut out = serde_json::Map::new();
    if let Some(arr) = list.as_array() {
        for it in arr.iter().take(40) {
            let id: String = it.get("id").and_then(|v| v.as_str()).unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(30).collect();
            if id.is_empty() { continue; }
            let paths: Vec<String> = it.get("paths").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).take(10).collect()).unwrap_or_default();
            // 0.6.7: «@snap» — программа Morita лежит в папке каждого снимка: есть на сервере снимков (папки X:\3D).
            let found = if paths.iter().any(|p| p == "@snap") { if srv::snap_roots(&c).is_empty() { String::new() } else { "в папке снимка".to_string() } }
                else { find_exe(&paths, &c).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default() };
            out.insert(id, Value::String(found));
        }
    }
    reply(app, &cb, Value::Object(out));
}

/// okno://info — что умеет эта программа (сайт показывает только доступное).
pub fn info(app: &AppHandle, url: &tauri::Url, ver: &str, channel: &str) {
    let cb = url.query_pairs().find(|(a, _)| a == "cb").map(|(_, v)| v.into_owned()).unwrap_or_default();
    let c = srv::load(app);
    let roots: Vec<String> = srv::snap_roots(&c).iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let v = json!({
        "ver": ver, "channel": channel, "os": std::env::consts::OS, "ua": "1.3",
        "roots": roots, "viewer": srv::viewer_path(&c).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        "rdp": srv::rdp_path(app, &c).is_some(), "features": FEATURES,
    });
    reply(app, &cb, v);
}

/// Папка скачанных снимков. В версии из Microsoft Store папка программы скрыта от других программ
/// (RadiAnt не увидит снимок) — там кладём в «Документы\3D SCAN\Снимки», как файл .rdp.
fn cache_dir(app: &AppHandle) -> Option<PathBuf> {
    if crate::packaged() { app.path().document_dir().ok().map(|d| d.join("3D SCAN").join("Снимки")) }
    else { app.path().app_local_data_dir().ok().map(|d| d.join("studies")) }
}
/// Удалить скачанные снимки старше keep дней.
pub fn cleanup(app: &AppHandle, keep: u64) {
    let Some(dir) = cache_dir(app) else { return };
    let limit = std::time::Duration::from_secs(keep.clamp(1, 30) * 86400);
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|a| a > limit).unwrap_or(false);
        if old { let _ = std::fs::remove_dir_all(e.path()); }
    }
}

fn host_ok(u: &tauri::Url, c: &srv::Cfg) -> bool {
    if u.scheme() != "https" { return false; }
    let h = u.host_str().unwrap_or("");
    HOSTS.iter().map(|s| s.to_string()).chain(c.hosts.iter().cloned())
        .any(|a| h == a || h.ends_with(&format!(".{a}")))
}
fn download(app: &AppHandle, cb: &str, url: &tauri::Url, to: &Path) -> Result<(), String> {
    let resp = ureq::get(url.as_str()).call().map_err(|e| format!("Не удалось скачать снимок: {e}"))?;
    let total: u64 = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if total > MAX_DL { return Err("Снимок слишком большой.".into()); }
    let mut rd = resp.into_reader().take(MAX_DL);
    let mut f = std::fs::File::create(to).map_err(|e| e.to_string())?;
    let (mut done, mut last) = (0u64, 0u64);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = rd.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 { break; }
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if total > 0 && done * 100 / total >= last + 5 { last = done * 100 / total; reply(app, cb, json!({"state": "dl", "pct": last})); }
    }
    Ok(())
}
fn unzip(zip: &Path, to: &Path) -> Result<(), String> {
    let f = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let mut a = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut total = 0u64;
    for i in 0..a.len() {
        let mut e = a.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = e.enclosed_name() else { continue }; // без выхода из папки кэша
        let out = to.join(rel);
        if e.is_dir() { let _ = std::fs::create_dir_all(&out); continue; }
        total += e.size();
        if total > MAX_DL * 2 { return Err("Снимок слишком большой.".into()); }
        if let Some(p) = out.parent() { let _ = std::fs::create_dir_all(p); }
        let mut w = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut e, &mut w).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn arg_ok(s: &str) -> bool {
    s.len() <= 200 && s.chars().all(|c| c.is_ascii_alphanumeric() || " _-./:=,{}$".contains(c))
}

/// Подставить путь снимка в аргумент. 0.6.7 (проверено 07.12 на сервере Астаны): команды Weasis ($dicom:get -l …)
/// разбирает его командная строка, где «\» — экранирование: «D:\3D\…» превращался в чужой путь, и Weasis открывался пустым.
/// Для таких команд — путь с «/» в кавычках (пробелы в имени папки). Остальным программам — путь как есть.
fn fill_arg(tpl: &str, path: &str) -> String {
    if tpl.trim_start().starts_with('$') {
        tpl.replace("{path}", &format!("\"{}\"", path.replace('\\', "/").replace('"', "")))
    } else {
        tpl.replace("{path}", path)
    }
}

#[cfg(test)]
mod tests {
    use super::fill_arg;
    #[test]
    fn weasis_put_so_slashami() {
        assert_eq!(fill_arg("$dicom:get -l {path}", r"D:\3D\Probniy\000000000003_20261206173018"),
            "$dicom:get -l \"D:/3D/Probniy/000000000003_20261206173018\"");
        assert_eq!(fill_arg("$dicom:get -l {path}", r"D:\3D\Dauren Kulzhanov_1.CT"), "$dicom:get -l \"D:/3D/Dauren Kulzhanov_1.CT\"");
        assert_eq!(fill_arg("-d", r"D:\x"), "-d");
        assert_eq!(fill_arg("{path}", r"D:\3D\a b"), r"D:\3D\a b");
    }
}

/// okno://view — открыть снимок программой врача.
/// 0.6.8 (08.12): okno://probe — есть ли для снимка КТ Morita и/или срезы DICOM на этом сервере снимков.
/// Сайт по ответу решает, что показать в «Открыть». Наружу уходят только два «да/нет».
pub fn probe(app: &AppHandle, url: &tauri::Url) {
    let q = |k: &str| url.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.into_owned()).unwrap_or_default();
    let (cb, f, d) = (q("cb"), q("f"), q("d"));
    let sn = srv::clean_sn(&q("sn"));
    let app2 = app.clone();
    std::thread::spawn(move || {
        let c = srv::load(&app2);
        let (ct, dicom) = srv::probe(&srv::snap_roots(&c), &f, &sn, &d);
        reply(&app2, &cb, json!({"ct": ct, "dicom": dicom}));
    });
}

pub fn view(app: &AppHandle, url: &tauri::Url) {
    let q = |k: &str| url.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.into_owned()).unwrap_or_default();
    let cb = q("cb");
    let app2 = app.clone();
    let (src, how, id) = (q("src"), q("how"), q("id").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect::<String>());
    let (dl, zipf, f, sn, d, exe, args, proto) = (q("dl"), q("zip") == "1", q("f"), q("sn"), q("d"), q("exe"), q("args"), q("proto"));
    let keep: u64 = q("keep").parse().unwrap_or(7);
    let warm = q("warm") == "1";
    std::thread::spawn(move || {
        let app = app2;
        let c = srv::load(&app);
        cleanup(&app, keep);
        let res: Result<(), String> = (|| {
            // 0.6.7 (06.12): программа Morita из папки снимка — OneVolumeViewer.exe лежит в выгрузке i-Dixel «<Имя>_<дата>.CT».
            // Запускаем только этот файл, только из папки снимков этого компьютера, с папкой снимка как рабочей (так требует программа).
            if how == "morita" {
                let roots = srv::snap_roots(&c);
                let sn = srv::clean_sn(&sn);
                let dir = srv::find_local_ovv(&roots, &f, &sn, &d).ok_or("Снимок выгружен без программы Morita (только DICOM) — откройте его другой программой.")?;
                let exe = dir.join("OneVolumeViewer.exe");
                if !exe.is_file() || !srv::under_roots(&roots, &dir) { return Err("Программа Morita не найдена в папке снимка.".into()); }
                reply(&app, &cb, json!({"state": "open"}));
                return std::process::Command::new(&exe).current_dir(&dir).spawn().map(|_| ()).map_err(|e| format!("Программа не запустилась: {e}"));
            }
            // 1. Где снимок: на этом сервере (local), скачать (dl) или уже скачан (cache).
            let path: PathBuf = match src.as_str() {
                "local" => {
                    let roots = srv::snap_roots(&c);
                    let sn = srv::clean_sn(&sn);
                    srv::find_local(&roots, &f, &sn, &d).map(|p| srv::dicom_dir(&p))
                        .or_else(|| srv::find_dicom_by_tags(&roots, &sn, &d))   // 0.6.7: снимок только в DICOM (папка без фамилии)
                        .ok_or("Папку снимка на этом компьютере не нашли.")?
                }
                "dl" | "cache" => {
                    if id.is_empty() { return Err("Нет номера снимка.".into()); }
                    let dir = cache_dir(&app).ok_or("Нет папки для снимков.")?.join(&id);
                    if src == "dl" || !dir.exists() {
                        let u: tauri::Url = dl.parse().map_err(|_| "Неверная ссылка на снимок.")?;
                        if !host_ok(&u, &c) { return Err("Ссылка на снимок не с сайта 3D SCAN.".into()); }
                        let _ = std::fs::remove_dir_all(&dir);
                        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                        reply(&app, &cb, json!({"state": "dl", "pct": 0}));
                        let tmp = dir.join(if zipf { "study.zip" } else { "study.dat" });
                        download(&app, &cb, &u, &tmp)?;
                        if zipf { reply(&app, &cb, json!({"state": "unzip"})); unzip(&tmp, &dir)?; let _ = std::fs::remove_file(&tmp); }
                    }
                    // Папка с одним вложенным каталогом — открываем его.
                    let inner: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
                    if inner.len() == 1 && inner[0].is_dir() { inner[0].clone() } else { dir }
                }
                _ => return Err("Неизвестный источник снимка.".into()),
            };
            reply(&app, &cb, json!({"state": "open"}));
            // 2. Чем открыть.
            match how.as_str() {
                "explorer" => app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string()),
                "proto" => {
                    let u = proto.replace("{path}", &path.to_string_lossy()).replace("{url}", &dl);
                    let scheme = u.split(':').next().unwrap_or("").to_lowercase();
                    if !SCHEMES.contains(&scheme.as_str()) && !c.schemes.iter().any(|s| s.eq_ignore_ascii_case(&scheme)) {
                        return Err("Эта программа не разрешена в окне 3D SCAN.".into());
                    }
                    app.opener().open_url(u, None::<&str>).map_err(|e| e.to_string())
                }
                _ => {
                    // folder | file: программа + аргументы ({path} — снимок).
                    let list: Vec<String> = if exe.is_empty() { vec!["cfg".into()] } else { serde_json::from_str(&exe).unwrap_or_else(|_| vec![exe.clone()]) };
                    let prog = find_exe(&list, &c).ok_or("Программа просмотра не установлена на этом компьютере.")?;
                    let target = if how == "file" {
                        std::fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path())
                            .find(|p| p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("DICOMDIR")).unwrap_or(false)).unwrap_or(path.clone())
                    } else { path.clone() };
                    let tpl: Vec<String> = serde_json::from_str(&args).unwrap_or_else(|_| vec!["{path}".into()]);
                    // 0.6.3: Mac — «open -a Программа.app <снимок>» (программа получает папку снимка как документ).
                    // 0.6.5: OsiriX при холодном запуске теряет переданную папку (открывается пустая база). Если программа
                    // ещё не запущена — сначала запускаем её, ждём, пока поднимется (до 30 с + 4 с на загрузку), и только
                    // потом передаём снимок. Уже запущенной — сразу.
                    if is_app(&prog) {
                        if !app_running(&prog) {
                            reply(&app, &cb, json!({"state": "start"}));
                            std::process::Command::new("/usr/bin/open").arg("-a").arg(&prog).status()
                                .map_err(|e| format!("Программа не запустилась: {e}"))?;
                            for _ in 0..30 { if app_running(&prog) { break; } std::thread::sleep(std::time::Duration::from_secs(1)); }
                            std::thread::sleep(std::time::Duration::from_secs(4));
                        }
                        return std::process::Command::new("/usr/bin/open").arg("-a").arg(&prog).arg(&target)
                            .spawn().map(|_| ()).map_err(|e| format!("Программа не запустилась: {e}"));
                    }
                    // 0.6.7: Weasis на холодном запуске теряет команду открыть папку (открывается пустым, проверено 06.12).
                    // Сайт передаёт warm=1: если программа не запущена — сначала запускаем её, ждём, потом передаём снимок.
                    #[cfg(windows)]
                    if warm && !win_running(&prog) {
                        reply(&app, &cb, json!({"state": "start"}));
                        std::process::Command::new(&prog).spawn().map_err(|e| format!("Программа не запустилась: {e}"))?;
                        for _ in 0..40 { if win_running(&prog) { break; } std::thread::sleep(std::time::Duration::from_secs(1)); }
                        std::thread::sleep(std::time::Duration::from_secs(10));
                    }
                    #[cfg(not(windows))]
                    let _ = warm;
                    let mut cmd = std::process::Command::new(&prog);
                    for a in tpl.iter().take(10) {
                        if !arg_ok(a) { return Err("Неверные параметры программы.".into()); }
                        cmd.arg(fill_arg(a, &target.to_string_lossy()));
                    }
                    cmd.spawn().map(|_| ()).map_err(|e| format!("Программа не запустилась: {e}"))
                }
            }
        })();
        match res {
            Ok(()) => reply(&app, &cb, json!({"state": "ok"})),
            Err(m) => reply(&app, &cb, json!({"state": "err", "msg": m})),
        }
    });
}
