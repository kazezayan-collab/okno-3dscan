// Сервер снимков (проверено 23.11): врач заходит на удалённый рабочий стол Windows по файлу «3D Scan.rdp», там RadiAnt DICOM Viewer.
//
// Кнопка «Открыть снимок» в окне ведёт на адрес okno://srv?code=НОМЕР. Программа:
//  1) копирует номер направления в буфер обмена (вставить в поиск RadiAnt);
//  2) режим А (сейчас): открывает подключение «3D Scan» — тот же файл .rdp, что на рабочем столе;
//  3) режим Б (заготовка, включается настройкой): если на сервере RadiAnt опубликован как RemoteApp и в файле настроек заданы
//     "remoteapp_program" и "study_path", программа собирает временный .rdp, и у врача сразу открывается RadiAnt
//     с исследованием этого направления. Настройки — %APPDATA%\kz.napravlenie3dscan.okno\okno.json (ставит специалист).
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Cfg {
    /// Путь к файлу подключения .rdp. Пусто — ищем «3D Scan.rdp» (или любой .rdp) на рабочем столе.
    #[serde(default)]
    pub rdp: Option<String>,
    /// Режим Б: имя опубликованной программы RemoteApp на сервере, например "||RadiAnt".
    #[serde(default)]
    pub remoteapp_program: Option<String>,
    /// Режим Б: путь к исследованию на сервере, {code} заменяется номером направления, например "D:\\Archive\\{code}".
    #[serde(default)]
    pub study_path: Option<String>,
    /// 0.6.0: папка снимков на этом компьютере (сервер снимков). Пусто — ищем X:\3D на дисках C–H.
    #[serde(default)]
    pub snap_root: Option<String>,
    /// 0.6.0: программа просмотра снимков. Пусто — ищем RadiAnt, иначе папка открывается в Проводнике.
    #[serde(default)]
    pub viewer: Option<String>,
    /// 0.6.0: дополнительные домены для скачивания снимков (например, будущий сервер снимков в КЗ). Ставит специалист.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// 0.6.0: дополнительные разрешённые ссылки программ (схемы вида weasis). Ставит специалист.
    #[serde(default)]
    pub schemes: Vec<String>,
}

fn cfg_path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("okno.json"))
}
pub fn load(app: &AppHandle) -> Cfg {
    cfg_path(app).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}
pub fn save(app: &AppHandle, c: &Cfg) {
    if let Some(p) = cfg_path(app) {
        if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(p, serde_json::to_string_pretty(c).unwrap_or_default());
    }
}

/// Файл подключения: из настроек, иначе «3D Scan.rdp» на рабочем столе, иначе первый .rdp на рабочем столе.
pub fn rdp_path(app: &AppHandle, c: &Cfg) -> Option<PathBuf> {
    if let Some(p) = c.rdp.as_ref().map(PathBuf::from).filter(|p| p.exists()) { return Some(p); }
    let desk = app.path().desktop_dir().ok()?;
    let named = desk.join("3D Scan.rdp");
    if named.exists() { return Some(named); }
    std::fs::read_dir(&desk).ok()?.flatten().map(|e| e.path())
        .find(|p| p.extension().map(|x| x.eq_ignore_ascii_case("rdp")).unwrap_or(false))
}

/// .rdp бывает в UTF-16 (с BOM) или в UTF-8.
fn read_text(p: &PathBuf) -> Option<String> {
    let b = std::fs::read(p).ok()?;
    if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16(&u).ok();
    }
    String::from_utf8(b).ok()
}
fn write_utf16(p: &PathBuf, s: &str) -> std::io::Result<()> {
    let mut out = vec![0xFF, 0xFE];
    for u in s.encode_utf16() { out.extend_from_slice(&u.to_le_bytes()); }
    std::fs::write(p, out)
}

/// Номер направления: только буквы, цифры и дефис (не больше 20 знаков) — в команду ничего постороннего не попадёт.
pub fn clean_code(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric() || *c == '-').take(20).collect()
}

/// 0.5.0: текст для буфера обмена — название папки снимка («3D SCAN Связь») бывает с пробелами, точками, подчёркиваниями.
/// Раньше он проходил через clean_code и обрезался до 20 букв и цифр — в поиск вставлялось не то.
fn clean_copy(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric() || " _-.,()".contains(*c)).take(120).collect::<String>().trim().to_string()
}
fn clean_prog(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || "|_-. ".contains(*c)).take(64).collect()
}
fn clean_path(s: &str) -> String {
    s.chars().filter(|c| !matches!(*c, '"' | '\r' | '\n' | '\0')).take(260).collect()
}
fn open_tmp(app: &AppHandle, lines: &[String]) -> Result<(), String> {
    // В Store-версии папка программы скрыта от «Подключения к удалённому рабочему столу» — файл кладём в «Документы\3D SCAN».
    let dir = if crate::packaged() { app.path().document_dir().map(|d| d.join("3D SCAN")) } else { app.path().app_cache_dir() };
    let tmp = dir.map_err(|e| e.to_string())?.join("snimok.rdp");
    if let Some(d) = tmp.parent() { let _ = std::fs::create_dir_all(d); }
    write_utf16(&tmp, &(lines.join("\r\n") + "\r\n")).map_err(|e| e.to_string())?;
    app.opener().open_path(tmp.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

// ---------- 0.6.0: окно на самом сервере снимков — папку снимка находим и открываем здесь, без RDP ----------

/// Папки снимков на этом компьютере: из настроек, иначе X:\3D на дисках D, E, C, F, G, H.
pub fn snap_roots(c: &Cfg) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(r) = c.snap_root.as_ref().map(PathBuf::from).filter(|p| p.is_dir()) { v.push(r); }
    #[cfg(windows)]
    for l in ['D', 'E', 'C', 'F', 'G', 'H'] {
        let p = PathBuf::from(format!("{}:\\3D", l));
        if !p.is_dir() { continue; }
        // 0.6.2: на сервере снимков у пользователя клиники обычно доступ только к своей папке X:\3D\<имя пользователя Windows>
        // (вся X:\3D закрыта) — тогда ищем в ней.
        // 0.6.7 (сервер Астаны 07.12): X:\3D открывается, но показывается пустой (видна только своя папка) — поэтому
        // своя папка X:\3D\<имя пользователя> добавляется всегда, а X:\3D — только если её можно прочитать.
        let own = std::env::var("USERNAME").ok().map(|u| p.join(u)).filter(|q| q.is_dir() && std::fs::read_dir(q).is_ok());
        if let Some(q) = own { if !v.contains(&q) { v.push(q); } }
        if std::fs::read_dir(&p).is_ok() && !v.contains(&p) { v.push(p); }
    }
    v
}

/// Латиница без различий в написании: Zhumabekov = Jumabekov, Khaliev = Haliev, Yerkebulan = Ierkebulan.
/// 0.6.9 (11.12): sn — фамилия или код направления (ast0007): буквы и цифры, не больше 40.
pub fn clean_sn(s: &str) -> String { s.chars().filter(|c| c.is_ascii_alphanumeric()).take(40).collect() }

/// 0.6.9: название папки подходит — есть sn (код с цифрами — целиком: ast0007 не подходит к ast00071) и дата ГГГГММДД.
/// 0.6.10 (11.12): sn — код направления (буквы + цифры, ast0007): ищем без даты — код у пациента один.
fn is_code(ns: &str) -> bool { ns.len() >= 5 && ns.starts_with(|c: char| c.is_ascii_alphabetic()) && ns.ends_with(|c: char| c.is_ascii_digit()) }

fn name_hit(s: &str, ns: &str, dd: &str) -> bool {
    if !s.contains(dd) { return false; }
    let n = norm(s);
    if !ns.ends_with(|c: char| c.is_ascii_digit()) { return n.contains(ns); }
    n.match_indices(ns).any(|(i, _)| !n[i + ns.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

fn norm(s: &str) -> String {
    let l: String = s.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    l.replace("shch", "sh").replace("kh", "h").replace("zh", "j").replace("ts", "c").replace("yu", "iu").replace("ya", "ia").replace('y', "i")
}

/// Все папки (и файлы) на глубине 1–2 под корнями: <корень>\<клиника>\<снимок> и <корень>\<снимок>. Не больше 30 000.
fn entries(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for r in roots {
        for e in std::fs::read_dir(r).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                for e2 in std::fs::read_dir(&p).into_iter().flatten().flatten() {
                    out.push(e2.path());
                    if out.len() > 30000 { return out; }
                }
            }
            out.push(p);
        }
    }
    out
}

/// Папка снимка: точное название от сайта («3D SCAN Связь»), иначе фамилия латиницей (+ дата снимка ГГГГММДД) — самая свежая.
pub fn find_local(roots: &[PathBuf], f: &str, sn: &str, d: &str) -> Option<PathBuf> {
    if roots.is_empty() { return None; }
    let all = entries(roots);
    let safe = |s: &str| !s.is_empty() && !s.contains(['\\', '/', ':']) && !s.contains("..");
    if safe(f) {
        let fl = f.to_lowercase();
        if let Some(p) = all.iter().find(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase() == fl).unwrap_or(false)) { return Some(p.clone()); }
    }
    let ns = norm(sn);
    if ns.len() < 3 { return None; }
    let dd: String = d.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
    let mtime = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    // 0.6.1: по фамилии — только папка с датой снимка в названии (у папок снимков Morita дата есть всегда, у папок клиник — нет).
    // Иначе фамилия совпала бы с папкой клиники («Probnyi») и программа открыла бы всех её пациентов.
    if dd.len() != 8 && !is_code(&ns) { return None; }
    let hits: Vec<&PathBuf> = all.iter().filter(|p| p.file_name().map(|n| { let s = n.to_string_lossy(); name_hit(&s, &ns, &dd) }).unwrap_or(false)).collect();
    hits.into_iter().max_by_key(|p| mtime(*p)).cloned()
}

/// 0.6.7 (06.12): папка снимка с программой Morita внутри (выгрузка i-Dixel «<Имя>_<дата>.CT» с OneVolumeViewer.exe).
/// Сначала точное название от сайта, иначе фамилия + дата — но только папки, где лежит OneVolumeViewer.exe.
pub fn find_local_ovv(roots: &[PathBuf], f: &str, sn: &str, d: &str) -> Option<PathBuf> {
    if roots.is_empty() { return None; }
    let has = |p: &PathBuf| p.join("OneVolumeViewer.exe").is_file();
    let all: Vec<PathBuf> = entries(roots).into_iter().filter(|p| p.is_dir() && has(p)).collect();
    let safe = |s: &str| !s.is_empty() && !s.contains(['\\', '/', ':']) && !s.contains("..");
    if safe(f) {
        let fl = f.to_lowercase();
        if let Some(p) = all.iter().find(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase() == fl).unwrap_or(false)) { return Some(p.clone()); }
    }
    let ns = norm(sn);
    let dd: String = d.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
    if ns.len() < 3 || (dd.len() != 8 && !is_code(&ns)) { return None; }
    let mtime = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    all.iter().filter(|p| p.file_name().map(|n| { let s = n.to_string_lossy(); name_hit(&s, &ns, &dd) }).unwrap_or(false))
        .max_by_key(|p| mtime(*p)).cloned()
}

/// 0.6.7 (проверка 06.12): папка со срезами DICOM для программ просмотра. Окно находит выгрузку Morita «<Имя>_<дата>.CT» (там нет .dcm),
/// а срезы i-Dixel лежат рядом в папке «<№ пациента>_<дата выгрузки>». № пациента берём из ver_ctrl.txt выгрузки (PatientID = "…").
/// Есть ли в папке срезы DICOM (*.dcm или DICOMDIR).
pub fn has_dcm(d: &Path) -> bool {
    std::fs::read_dir(d).into_iter().flatten().flatten()
        .any(|e| e.path().extension().map(|x| x.eq_ignore_ascii_case("dcm")).unwrap_or(false) || e.file_name().to_string_lossy().eq_ignore_ascii_case("DICOMDIR"))
}

/// 0.6.8 (08.12): что лежит на этом сервере снимков для снимка — (КТ Morita с программой, срезы DICOM).
/// Ищет так же, как «Открыть»: КТ — папка «<Имя>_<дата>.CT» с OneVolumeViewer.exe; DICOM — срезы в папке снимка,
/// рядом с выгрузкой Morita («<№ пациента>_<дата>») или папка только с DICOM по меткам срезов.
pub fn probe(roots: &[PathBuf], f: &str, sn: &str, d: &str) -> (bool, bool) {
    if roots.is_empty() { return (false, false); }
    let ct = find_local_ovv(roots, f, sn, d).is_some();
    let mut dicom = find_local(roots, f, sn, d).map(|p| has_dcm(&dicom_dir(&p))).unwrap_or(false);
    if !dicom { dicom = find_dicom_by_tags(roots, sn, d).is_some(); }
    (ct, dicom)
}

pub fn dicom_dir(p: &PathBuf) -> PathBuf {
    let has_dcm = |d: &PathBuf| has_dcm(d);
    if !p.is_dir() || has_dcm(p) { return p.clone(); }
    let id: String = std::fs::read_to_string(p.join("ver_ctrl.txt")).ok()
        .and_then(|t| t.lines().find(|l| l.trim_start().starts_with("PatientID")).map(String::from))
        .and_then(|l| l.split('"').nth(1).map(String::from))
        .map(|v| v.chars().filter(|c| c.is_ascii_alphanumeric()).take(30).collect()).unwrap_or_default();
    let Some(parent) = p.parent() else { return p.clone() };
    if id.len() < 3 { return p.clone(); }
    let pref = format!("{}_", id.to_lowercase());
    let mtime = |q: &PathBuf| std::fs::metadata(q).and_then(|m| m.modified()).ok();
    std::fs::read_dir(parent).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|q| q.is_dir() && q.file_name().map(|n| n.to_string_lossy().to_lowercase().starts_with(&pref)).unwrap_or(false) && has_dcm(q))
        .max_by_key(|q| mtime(q)).unwrap_or_else(|| p.clone())
}

/// 0.6.7 (07.12): снимок «только DICOM» — папка «<№ пациента>_<дата выгрузки>» без фамилии. Фамилию и дату снимка
/// читаем из самого среза: метки (0010,0010) «Фамилия^Имя» и (0008,0020) дата исследования. Читается только начало файла,
/// на этом же компьютере (сервер снимков), никуда не передаётся. DICOM с заголовком «DICM» и без него (срезы i-Dixel).
pub fn dcm_name_date(p: &Path) -> Option<(String, String)> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).ok()?;
    let mut b = vec![0u8; 256 * 1024];
    let n = f.read(&mut b).ok()?;
    b.truncate(n);
    let mut off = if b.len() > 132 && &b[128..132] == b"DICM" { 132 } else { 0 };
    let long_vr = ["OB", "OW", "OF", "SQ", "UT", "UN", "OD", "OL", "UC", "UR", "UV", "SV", "OV"];
    let (mut name, mut date) = (String::new(), String::new());
    while off + 8 <= b.len() {
        let g = u16::from_le_bytes([b[off], b[off + 1]]);
        let e = u16::from_le_bytes([b[off + 2], b[off + 3]]);
        if g == 0x7fe0 || g > 0x0010 && g != 0x0002 && !name.is_empty() && !date.is_empty() { break; }
        let vr = &b[off + 4..off + 6];
        let explicit = vr[0].is_ascii_uppercase() && vr[1].is_ascii_uppercase();
        let (len, hdr) = if explicit {
            let v = std::str::from_utf8(vr).unwrap_or("");
            if long_vr.contains(&v) { if off + 12 > b.len() { break; } (u32::from_le_bytes([b[off + 8], b[off + 9], b[off + 10], b[off + 11]]) as usize, 12) }
            else { (u16::from_le_bytes([b[off + 6], b[off + 7]]) as usize, 8) }
        } else { (u32::from_le_bytes([b[off + 4], b[off + 5], b[off + 6], b[off + 7]]) as usize, 8) };
        if len == 0xFFFF_FFFF { break; }
        let start = off + hdr;
        let end = start.checked_add(len)?;
        if end > b.len() { break; }
        let val = || String::from_utf8_lossy(&b[start..end]).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
        if g == 0x0010 && e == 0x0010 { name = val(); }
        if g == 0x0008 && e == 0x0020 { date = val(); }
        if !name.is_empty() && !date.is_empty() { break; }
        off = end;
    }
    if name.is_empty() { None } else { Some((name, date)) }
}

/// Папка только с DICOM по фамилии и дате снимка из меток срезов. Кандидаты — папки «<цифры>_<14 цифр>» (самые свежие — первыми, не больше 300).
pub fn find_dicom_by_tags(roots: &[PathBuf], sn: &str, d: &str) -> Option<PathBuf> {
    let ns = norm(sn);
    let dd: String = d.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
    if ns.len() < 3 || dd.len() != 8 { return None; }
    let is_id_dir = |p: &PathBuf| p.is_dir() && p.file_name().map(|n| { let s = n.to_string_lossy(); let mut it = s.splitn(2, '_');
        let a = it.next().unwrap_or(""); let b = it.next().unwrap_or("");
        !a.is_empty() && a.chars().all(|c| c.is_ascii_digit()) && b.len() >= 8 && b.chars().all(|c| c.is_ascii_digit()) }).unwrap_or(false);
    let mut cands: Vec<PathBuf> = entries(roots).into_iter().filter(|p| is_id_dir(p)).collect();
    let mtime = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    cands.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
    for c in cands.into_iter().take(300) {
        let first = std::fs::read_dir(&c).into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.extension().map(|x| x.eq_ignore_ascii_case("dcm")).unwrap_or(false)).min();
        let Some(f) = first else { continue };
        if let Some((name, date)) = dcm_name_date(&f) {
            let date8: String = date.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
            if norm(&name).contains(&ns) && date8 == dd { return Some(c); }
        }
    }
    None
}

/// Лежит ли путь внутри одной из папок снимков (для запуска программы Morita из папки снимка).
pub fn under_roots(roots: &[PathBuf], p: &PathBuf) -> bool {
    let s = p.to_string_lossy().to_lowercase();
    !s.contains("..") && roots.iter().any(|r| { let rs = r.to_string_lossy().to_lowercase(); !rs.is_empty() && s.starts_with(&rs) })
}

/// Программа просмотра: из настроек, иначе RadiAnt в обычных папках установки.
pub fn viewer_path(c: &Cfg) -> Option<PathBuf> {
    if let Some(v) = c.viewer.as_ref().map(PathBuf::from).filter(|p| p.is_file() || (p.is_dir() && p.extension().map(|x| x.eq_ignore_ascii_case("app")).unwrap_or(false))) { return Some(v); }
    [
        "C:\\Program Files\\RadiAntViewer64bit\\RadiAntViewer.exe",
        "C:\\Program Files\\RadiAnt DICOM Viewer\\RadiAntViewer.exe",
        "C:\\Program Files (x86)\\RadiAntViewer32bit\\RadiAntViewer.exe",
        "C:\\Program Files (x86)\\RadiAnt DICOM Viewer\\RadiAntViewer.exe",
    ].iter().map(PathBuf::from).find(|p| p.is_file())
}

/// Открыть папку снимка: в программе просмотра (папка — один аргумент, без командной строки), иначе в Проводнике.
fn open_local(app: &AppHandle, c: &Cfg, p: &PathBuf, how: &str) -> Result<(), String> {
    if how != "explorer" {
        if let Some(v) = viewer_path(c) {
            // 0.6.7: RadiAnt открывает папку снимка только с ключом -d (проверено на сервере снимков 05.12).
            let radiant = v.file_name().map(|n| n.to_string_lossy().to_lowercase().contains("radiantviewer")).unwrap_or(false);
            let mut cmd = std::process::Command::new(&v);
            if radiant { cmd.arg("-d"); }
            if cmd.arg(p).spawn().is_ok() { return Ok(()); }
        }
    }
    app.opener().open_path(p.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

/// okno://srv?code=…[&app=||RadiAnt&path=D:\3D\{code}]
/// 0.5.0: режим Б может задать сам сайт (app, path) — без настройки okno.json на каждом компьютере.
/// Сервер — только из файла .rdp врача (0.5.1: адрес от сайта не принимается).
pub fn open(app: &AppHandle, url: &tauri::Url) -> Result<(), String> {
    let qp = |k: &str| url.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.into_owned());
    let raw = qp("code").unwrap_or_default();
    let code = clean_code(&raw);
    let copy = clean_copy(&raw);
    if !copy.is_empty() {
        let _ = app.clipboard().write_text(copy.clone());
        // 0.5.1: в названии папки снимка бывает ФИО — через 2 минуты убираем его из буфера обмена, если он не менялся.
        let app2 = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(120));
            if app2.clipboard().read_text().map(|t| t == copy).unwrap_or(false) {
                let _ = app2.clipboard().write_text(String::new());
            }
        });
    }
    let c = load(app);
    // 0.6.0: на сервере снимков (есть папка X:\3D) — ищем папку снимка здесь и открываем её, без подключения по RDP.
    let roots = snap_roots(&c);
    if !roots.is_empty() {
        let f = qp("f").map(|v| clean_copy(&v)).unwrap_or_default();
        let sn = clean_sn(&qp("sn").unwrap_or_default());
        let d = qp("d").unwrap_or_default();
        let how = qp("how").unwrap_or_default();
        if let Some(p) = find_local(&roots, &f, &sn, &d).map(|p| dicom_dir(&p)).or_else(|| find_dicom_by_tags(&roots, &sn, &d)) { return open_local(app, &c, &p, &how); }
        if rdp_path(app, &c).is_none() {
            let _ = app.opener().open_path(roots[0].to_string_lossy(), None::<&str>);
            return Err("Папку этого снимка не нашли автоматически. Открыта папка снимков — вставьте в поиск папки (Ctrl+V) скопированное название или найдите пациента по фамилии.".into());
        }
    }
    let prog = qp("app").map(|v| clean_prog(&v)).filter(|p| p.starts_with("||") && p.len() > 2).or_else(|| c.remoteapp_program.clone());
    let pat = qp("path").map(|v| clean_path(&v)).filter(|p| !p.is_empty()).or_else(|| c.study_path.clone());
    // 0.5.1: адрес сервера от сайта не принимаем (подмена сервера = кража пароля) — только файл .rdp врача.
    let rdp = rdp_path(app, &c);
    let base: String = match &rdp {
        Some(p) => read_text(p).ok_or("Не удалось прочитать файл подключения.")?,
        None => return Err("Не найден файл подключения к серверу снимков. В значке 3D SCAN у часов выберите «Файл сервера снимков…».".into()),
    };

    // Режим Б — RemoteApp: сразу программа просмотра с исследованием этого направления.
    if let (Some(prog), Some(pat), false) = (prog.as_ref(), pat.as_ref(), code.is_empty()) {
        let mut lines: Vec<String> = base.lines().filter(|l| !l.to_lowercase().starts_with("remoteapplication") && !l.to_lowercase().starts_with("disableremoteappcapscheck")).map(String::from).collect();
        let study = pat.replace("{code}", &code);
        lines.push("remoteapplicationmode:i:1".into());
        lines.push(format!("remoteapplicationprogram:s:{}", prog));
        lines.push("remoteapplicationname:s:RadiAnt".into());
        lines.push(format!("remoteapplicationcmdline:s:\"{}\"", study));
        lines.push("disableremoteappcapscheck:i:1".into());
        return open_tmp(app, &lines);
    }
    // Режим А — просто подключение «3D Scan» (файл с рабочего стола).
    let _ = base;
    match rdp {
        Some(p) => app.opener().open_path(p.to_string_lossy(), None::<&str>).map_err(|e| e.to_string()),
        None => Err("Не найден файл подключения к серверу снимков.".into()),
    }
}

// Автотест поиска папки снимка (02.12: проверить без тестовой папки на сервере).
// Структура как на сервере снимков: <корень>\<папка клиники>\<папки снимков Morita>. Имена вымышленные.
#[cfg(test)]
mod tests {
    use super::*;

    fn mk(root: &PathBuf, rel: &str) -> PathBuf { let p = root.join(rel); std::fs::create_dir_all(&p).unwrap(); p }
    fn root(tag: &str) -> PathBuf {
        let r = std::env::temp_dir().join(format!("okno-test-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(&r).unwrap();
        r
    }

    #[test]
    fn nahodit_tolko_papku_snimka() {
        let r = root("a");
        mk(&r, "Probnyi");
        let want = mk(&r, "Probnyi/Probnyi Test_20261201094512.CT");
        mk(&r, "Probnyi/Ivanov Ivan_20261201101010.CT");
        mk(&r, "Probnyi/Probnyi Drugoi_20261115080000.CT");
        mk(&r, "Drugaya klinika/Petrov Petr_20261201111111.CT");
        let got = find_local(&[r.clone()], "", "Probnyi", "20261201");
        assert_eq!(got, Some(want), "должна открыться папка снимка с фамилией и датой");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn papka_kliniki_ne_otkryvaetsya() {
        let r = root("b");
        mk(&r, "Probnyi/Ivanov Ivan_20261201101010.CT");
        // фамилия совпадает с папкой клиники, снимка с этой датой нет — ничего не открываем
        assert_eq!(find_local(&[r.clone()], "", "Probnyi", "20261201"), None);
        // даты нет — тоже ничего (0.6.1)
        assert_eq!(find_local(&[r.clone()], "", "Probnyi", ""), None);
        // короткая фамилия — ничего
        assert_eq!(find_local(&[r.clone()], "", "Iv", "20261201"), None);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn raznoe_napisanie_familii() {
        let r = root("c");
        let want = mk(&r, "Klinika/Jumabekov Madi_20261201120000.CT");
        mk(&r, "Klinika/Zhumabekov Madi_20261130120000.CT");
        assert_eq!(find_local(&[r.clone()], "", "Zhumabekov", "2026-12-01"), Some(want));
        let want2 = mk(&r, "Klinika/Haliev Arman_20261202090000.CT");
        assert_eq!(find_local(&[r.clone()], "", "Khaliev", "20261202"), Some(want2));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn tochnoe_nazvanie_ot_svyazi_vazhnee() {
        let r = root("d");
        let want = mk(&r, "Klinika/00000000058_Snimok_Panorama");
        mk(&r, "Klinika/Probnyi Test_20261201094512.CT");
        assert_eq!(find_local(&[r.clone()], "00000000058_snimok_panorama", "Probnyi", "20261201"), Some(want));
        // название с путём от сайта не принимается — ищем как обычно по фамилии и дате
        let got = find_local(&[r.clone()], "..\\Klinika", "Probnyi", "20261201");
        assert_eq!(got.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()), Some("Probnyi Test_20261201094512.CT".into()));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn morita_iz_papki_snimka() {
        let r = root("f");
        let ct = mk(&r, "Probniy/Dauren Kulzhanov_20261205165215.CT");
        std::fs::write(ct.join("OneVolumeViewer.exe"), b"x").unwrap();
        mk(&r, "Probniy/000000000003_20261206173018");   // DICOM-срезы без программы
        mk(&r, "Probniy/Dauren Kulzhanov_20261205120155.CT"); // старая выгрузка без программы
        assert_eq!(find_local_ovv(&[r.clone()], "", "Kulzhanov", "20261205"), Some(ct.clone()));
        assert_eq!(find_local_ovv(&[r.clone()], "Dauren Kulzhanov_20261205165215.CT", "", ""), Some(ct.clone()));
        assert_eq!(find_local_ovv(&[r.clone()], "", "Kulzhanov", ""), None, "без даты не ищем");
        assert!(under_roots(&[r.clone()], &ct));
        assert!(!under_roots(&[r.clone()], &PathBuf::from("C:\\Windows")));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn sreazy_ryadom_s_vygruzkoi_morita() {
        let r = root("g");
        let ct = mk(&r, "Probniy/Dauren Kulzhanov_20261205165215.CT");
        std::fs::write(ct.join("ver_ctrl.txt"), "Ver = \"1.73\"\r\nPatientID = \"000000000003\"   'Patient ID\r\n").unwrap();
        let old = mk(&r, "Probniy/000000000003_20261205171416");
        std::fs::write(old.join("SLZ+000.dcm"), b"x").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let newer = mk(&r, "Probniy/000000000003_20261206173018");
        std::fs::write(newer.join("SLZ+000.dcm"), b"x").unwrap();
        mk(&r, "Probniy/000000000004_20261206173018");
        assert_eq!(dicom_dir(&ct), newer, "срезы этого пациента, самая свежая выгрузка");
        assert_eq!(dicom_dir(&newer), newer, "папка со срезами — как есть");
        let _ = std::fs::remove_dir_all(&r);
    }

    /// Срез без заголовка DICM (как у i-Dixel), неявный VR: (0008,0020) дата, (0010,0010) ФИО.
    fn fake_dcm(path: &Path, name: &str, date: &str) {
        let mut b: Vec<u8> = Vec::new();
        let mut el = |g: u16, e: u16, v: &str| { let mut v = v.as_bytes().to_vec(); if v.len() % 2 == 1 { v.push(b' '); }
            b.extend_from_slice(&g.to_le_bytes()); b.extend_from_slice(&e.to_le_bytes()); b.extend_from_slice(&(v.len() as u32).to_le_bytes()); b.extend_from_slice(&v); };
        el(0x0008, 0x0020, date);
        el(0x0008, 0x0060, "CT");
        el(0x0010, 0x0010, name);
        el(0x0010, 0x0030, "20011225");
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn tolko_dicom_po_metkam() {
        let r = root("h");
        let want = mk(&r, "Probniy/000000000003_20261206173018");
        fake_dcm(&want.join("SLZ+000.dcm"), "Kulzhanov^Dauren", "20261205");
        let other = mk(&r, "Probniy/000000000004_20261206173018");
        fake_dcm(&other.join("SLZ+000.dcm"), "Ivanov^Ivan", "20261205");
        assert_eq!(dcm_name_date(&want.join("SLZ+000.dcm")), Some(("Kulzhanov^Dauren".to_string(), "20261205".to_string())));
        assert_eq!(find_dicom_by_tags(&[r.clone()], "Kulzhanov", "20261205"), Some(want));
        assert_eq!(find_dicom_by_tags(&[r.clone()], "Kulzhanov", "20261130"), None, "другая дата снимка");
        assert_eq!(find_dicom_by_tags(&[r.clone()], "Petrov", "20261205"), None);
        let _ = std::fs::remove_dir_all(&r);
    }

    /// 0.6.8: «Открыть» решает по тому, что лежит на сервере: только КТ / только DICOM / оба.
    #[test]
    fn probe_kt_dicom() {
        let r = root("p");
        // только КТ (папка Morita с программой, срезов нет)
        let a = mk(&r, "Probniy/Ivanov Ivan_20261201101010.CT");
        std::fs::write(a.join("OneVolumeViewer.exe"), b"x").unwrap();
        assert_eq!(probe(&[r.clone()], "", "Ivanov", "20261201"), (true, false));
        // КТ + DICOM рядом (№ пациента из ver_ctrl.txt)
        let b = mk(&r, "Probniy/Petrov Petr_20261202101010.CT");
        std::fs::write(b.join("OneVolumeViewer.exe"), b"x").unwrap();
        std::fs::write(b.join("ver_ctrl.txt"), "PatientID = \"000000000007\"\r\n").unwrap();
        let bd = mk(&r, "Probniy/000000000007_20261202111111");
        std::fs::write(bd.join("SLZ+000.dcm"), b"x").unwrap();
        assert_eq!(probe(&[r.clone()], "", "Petrov", "20261202"), (true, true));
        // только DICOM (папка без фамилии, по меткам)
        let c = mk(&r, "Probniy/000000000009_20261203121212");
        fake_dcm(&c.join("SLZ+000.dcm"), "Sidorov^Sidor", "20261203");
        assert_eq!(probe(&[r.clone()], "", "Sidorov", "20261203"), (false, true));
        // ничего
        assert_eq!(probe(&[r.clone()], "", "Kuznetsov", "20261204"), (false, false));
        assert_eq!(probe(&[], "", "Ivanov", "20261201"), (false, false));
        // 0.6.9: по коду направления — целиком, с цифрами
        let k = mk(&r, "Probniy/AST-0007 Test Ssylka_20261211101010.CT");
        std::fs::write(k.join("OneVolumeViewer.exe"), b"x").unwrap();
        let k2 = mk(&r, "Probniy/AST-0008 Drugoi_20261211111111.CT");
        std::fs::write(k2.join("OneVolumeViewer.exe"), b"x").unwrap();
        assert_eq!(find_local_ovv(&[r.clone()], "", &clean_sn("ast0007"), "20261211"), Some(k.clone()));
        assert_eq!(find_local_ovv(&[r.clone()], "", &clean_sn("ast0008"), "20261211"), Some(k2.clone()));
        assert_eq!(find_local_ovv(&[r.clone()], "", &clean_sn("ast0009"), "20261211"), None);
        assert_eq!(find_local_ovv(&[r.clone()], "", &clean_sn("ast0007"), "20261212"), None);
        // 0.6.10: код без даты — находит в любой день, фамилия без даты — нет
        assert_eq!(find_local_ovv(&[r.clone()], "", &clean_sn("ast0007"), ""), Some(k.clone()));
        assert_eq!(find_local_ovv(&[r.clone()], "", &clean_sn("ast0009"), ""), None);
        assert_eq!(find_local_ovv(&[r.clone()], "", "Ivanov", ""), None);
        assert_eq!(find_local_ovv(&[r.clone()], "", &clean_sn("ast000"), ""), None);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn papka_iz_nastroek() {
        let r = root("e");
        let c = Cfg { snap_root: Some(r.to_string_lossy().into_owned()), ..Default::default() };
        assert_eq!(snap_roots(&c).first(), Some(&r));
        let c2 = Cfg { snap_root: Some(r.join("net-takoi").to_string_lossy().into_owned()), ..Default::default() };
        assert!(!snap_roots(&c2).contains(&r.join("net-takoi")));
        let _ = std::fs::remove_dir_all(&r);
    }
}
