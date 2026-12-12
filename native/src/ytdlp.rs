//! Режим «Библиотека yt-dlp»: поиск, звук и видео YouTube через yt-dlp (без ключа API и без квоты).
//! yt-dlp.exe кладётся рядом с программой (установщик может его включать) или указывается в настройках.
use std::collections::HashMap;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Папка, куда распаковывается встроенный yt-dlp (рядом с кэшем приложения).
fn bin_dir() -> PathBuf {
    std::env::var_os("SILO_LOCAL_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("app.silo.player.native")).join("bin")
}

/// Состояние скачивания yt-dlp: (идёт ли скачивание, сообщение, была ли попытка).
static DL: Mutex<(bool, String, bool)> = Mutex::new((false, String::new(), false));
pub fn download_state() -> (bool, String) { let g = DL.lock().unwrap(); (g.0, g.1.clone()) }
pub fn download_attempted() -> bool { DL.lock().unwrap().2 }

/// Скачать официальный yt-dlp.exe (github.com/yt-dlp/yt-dlp/releases) в папку данных приложения и сверить SHA-256 с официальным списком.
/// Запускается один раз при первом обращении к режиму yt-dlp, если yt-dlp не найден. Ничего не запускает и не распаковывает скрытно.
pub fn start_download(rt: &tokio::runtime::Handle) {
    {
        let mut g = DL.lock().unwrap();
        if g.0 || g.2 { return; }
        *g = (true, "Скачиваю yt-dlp…".into(), true);
    }
    rt.spawn(async {
        let r = async {
            use sha2::{Digest, Sha256};
            let base = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
            let c = silo_core::http();
            let sums = c.get(format!("{base}/SHA2-256SUMS")).send().await.map_err(|e| e.to_string())?.text().await.map_err(|e| e.to_string())?;
            let want = sums.lines().find(|l| l.trim_end().ends_with(" yt-dlp_win.zip")).and_then(|l| l.split_whitespace().next()).map(|s| s.to_lowercase()).ok_or("нет суммы в списке")?;
            let bytes = c.get(format!("{base}/yt-dlp_win.zip")).timeout(std::time::Duration::from_secs(600)).send().await.map_err(|e| e.to_string())?.bytes().await.map_err(|e| e.to_string())?;
            let got = format!("{:x}", Sha256::digest(&bytes));
            if got != want { return Err("контрольная сумма yt-dlp не совпала".to_string()); }
            let dir = bin_dir();
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            // распаковываем во временную папку и переименовываем: обрыв посреди загрузки не оставляет битый yt-dlp
            let tmp = dir.join("yt-dlp.part");
            let _ = std::fs::remove_dir_all(&tmp);
            let mut a = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec())).map_err(|e| format!("архив повреждён: {e}"))?;
            a.extract(&tmp).map_err(|e| format!("не распаковался: {e}"))?;
            if !tmp.join("yt-dlp.exe").is_file() { let _ = std::fs::remove_dir_all(&tmp); return Err("в архиве нет yt-dlp.exe".to_string()); }
            let fin = dir.join("yt-dlp");
            let _ = std::fs::remove_dir_all(&fin);
            std::fs::rename(&tmp, &fin).map_err(|e| e.to_string())?;
            Ok::<(), String>(())
        }.await;
        let mut g = DL.lock().unwrap();
        *g = match r { Ok(()) => (false, "готово".into(), true), Err(e) => (false, format!("не удалось скачать yt-dlp: {e}"), true) };
    });
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Качество звука из настроек: low | normal | high. Наш декодер читает m4a (AAC), поэтому выбор идёт между m4a-потоками YouTube.
static QUALITY: Mutex<String> = Mutex::new(String::new());
pub fn set_quality(q: &str) { *QUALITY.lock().unwrap() = q.to_string(); }
fn audio_format() -> String {
    let preferred = match QUALITY.lock().unwrap().as_str() {
        "low" => "139[vcodec=none]/bestaudio[ext=m4a][abr<=64]/bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]",
        "high" => "141[vcodec=none]/bestaudio[ext=m4a][abr>=192]/bestaudio[ext=webm][acodec=opus][abr>=110]/251[vcodec=none]/bestaudio[ext=m4a]",
        _ => "251[vcodec=none]/140[vcodec=none]/bestaudio[ext=m4a]",
    };
    format!("{preferred}/bestaudio[ext=webm][acodec=opus]")
}

/// Где лежит yt-dlp: путь из настроек, рядом с программой, затем PATH.
pub fn find(custom: &str) -> Option<PathBuf> {
    let c = custom.trim().trim_matches('"');
    if !c.is_empty() {
        let p = PathBuf::from(c);
        if p.is_file() { return Some(p); }
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|x| x.parent().map(|p| p.to_path_buf())) {
        for n in ["yt-dlp.exe", "yt-dlp/yt-dlp.exe"] { let p = d.join(n); if p.is_file() { return Some(p); } }
    }
    // скачанный yt-dlp в папке данных приложения (onedir: yt-dlp\yt-dlp.exe быстрее одного файла)
    for n in ["yt-dlp/yt-dlp.exe", "yt-dlp.exe"] { let p = bin_dir().join(n); if p.is_file() { return Some(p); } }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join("yt-dlp.exe")).find(|p| p.is_file())
}

fn cmd(exe: &str) -> Command {
    let mut c = Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    c
}

/// yt-dlp лежит там, куда его поставили мы: в папке данных или рядом с программой.
fn is_managed(exe: &str) -> bool {
    let p = std::path::Path::new(exe);
    p.starts_with(bin_dir()) || std::env::current_exe().ok().and_then(|x| x.parent().map(|d| p.starts_with(d))).unwrap_or(false)
}

/// Знает ли эта версия yt-dlp флаг (проверяется один раз по --help, чтобы старая версия не падала от незнакомой опции).
fn knows(exe: &str, flag: &str) -> bool {
    // наш собственный свежий yt-dlp (скачанный или из установщика) флаги знает: --help (ещё один холодный старт) не запускаем
    if is_managed(exe) { return true; }
    static C: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let m = C.get_or_init(Default::default);
    let key = format!("{exe}|{flag}");
    if let Some(v) = m.lock().unwrap().get(&key) { return *v; }
    let v = cmd(exe).arg("--help").output().map(|o| String::from_utf8_lossy(&o.stdout).contains(flag)).unwrap_or(false);
    m.lock().unwrap().insert(key, v);
    v
}

/// Node.js нужен новым версиям yt-dlp для разбора защиты YouTube (по умолчанию он включён только для Deno).
fn node_path() -> Option<String> {
    let bundled = std::env::current_exe().ok().and_then(|path| path.parent().map(|dir| dir.join("runtime").join("node.exe")));
    if let Some(path) = bundled.filter(|path| path.is_file()) { return Some(path.to_string_lossy().into_owned()); }
    let p = std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join("node.exe")).find(|p| p.is_file()));
    p.or_else(|| ["C:\\Program Files\\nodejs\\node.exe"].iter().map(PathBuf::from).find(|p| p.is_file())).map(|p| p.to_string_lossy().to_string())
}

/// Штатный набор клиентов yt-dlp используется первым, остальные остаются запасными.
const CLIENTS: [&str; 3] = ["youtube:player_client=default", "youtube:player_client=web_embedded", "youtube:player_client=mweb"];
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Browser { Firefox, Chrome, Edge, Yandex }

impl Browser {
    pub const ALL: [Self; 4] = [Self::Firefox, Self::Chrome, Self::Edge, Self::Yandex];

    pub fn label(self, en: bool) -> &'static str {
        match self {
            Self::Firefox => "Firefox",
            Self::Chrome => "Google Chrome",
            Self::Edge => "Microsoft Edge",
            Self::Yandex if en => "Yandex Browser",
            Self::Yandex => "Яндекс Браузер",
        }
    }
}

static BROWSER_SESSION: Mutex<Option<Browser>> = Mutex::new(None);

pub fn browser_session() -> Option<Browser> { *BROWSER_SESSION.lock().unwrap() }
pub fn set_browser_session(browser: Option<Browser>) { *BROWSER_SESSION.lock().unwrap() = browser; }

fn add_browser_arg(command: &mut Command, browser: Option<Browser>, local: &std::path::Path) {
    let Some(browser) = browser else { return };
    let profile = match browser {
        Browser::Firefox => "firefox".into(),
        Browser::Chrome => "chrome".into(),
        Browser::Edge => "edge".into(),
        Browser::Yandex => format!("chromium:{}", local.join(r"Yandex\YandexBrowser\User Data").display()),
    };
    command.args(["--cookies-from-browser", &profile]);
}

// Attempt 3 uses the public stream even when the browser session was readable but rejected.
pub fn next_audio_attempt(n: u8, connected: bool, error: &str) -> Option<u8> {
    if n >= 3 { return None; }
    let signin = requires_youtube_signin(error);
    if connected && (signin || browser_read_failed(error) || n == 2) { return Some(3); }
    if signin || n == 2 { None } else { Some(n + 1) }
}

#[test]
fn sound_upgrade_retry_limits() {
    let denied = "Sign in to confirm you're not a bot";
    assert_eq!(next_audio_attempt(0, true, denied), Some(3));
    assert_eq!(next_audio_attempt(3, true, denied), None);
    assert_eq!(next_audio_attempt(0, false, denied), None);
    assert_eq!(next_audio_attempt(2, true, "403"), Some(3));
    assert_eq!(next_audio_attempt(0, true, "could not find firefox cookies database"), Some(3));
}

pub fn browser_read_failed(error: &str) -> bool {
    let msg = error.to_ascii_lowercase();
    ["failed to decrypt", "cookie database", "cookies database", "could not find firefox profile", "failed to load cookies"]
        .iter().any(|needle| msg.contains(needle))
}

/// Папка генератора PO-токенов (bgutil-ytdlp-pot-provider/server), её кладёт установщик рядом с программой.
fn pot_home() -> Option<PathBuf> {
    let d = std::env::current_exe().ok()?.parent()?.join("pot").join("server");
    d.join("build").join("generate_once.js").is_file().then_some(d)
}

/// Команда yt-dlp для получения звука и видео: общие параметры и клиенты YouTube для этой попытки (0, 1, 2).
/// PO-токены выдаёт локальный сервер bgutil (127.0.0.1:4416), плагин yt-dlp находит его сам.
fn media(exe: &str, attempt: usize) -> Command {
    let mut c = base(exe);
    let client = if attempt == 3 { 0 } else { attempt.min(2) };
    c.args(["--socket-timeout", "8", "--retries", "1", "--extractor-retries", "0", "--extractor-args", CLIENTS[client]]);
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    add_browser_arg(&mut c, if attempt == 3 { None } else { browser_session() }, &local);
    c
}

static POT: Mutex<Option<Child>> = Mutex::new(None);
/// Запустить генератор PO-токенов (Node.js, сервер bgutil) в фоне, если он установлен и есть Node. Токен живёт часами,
/// поэтому сервер держим всё время работы программы: так yt-dlp получает токен мгновенно (в режиме скрипта — 14 с на трек).
pub fn start_pot(rt: &tokio::runtime::Handle) {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_err() { return; }
    rt.spawn_blocking(launch_pot);
}

fn launch_pot() {
    let (Some(node), Some(home)) = (node_path(), pot_home()) else { return };
    let mut c = Command::new(node);
    c.creation_flags(CREATE_NO_WINDOW).current_dir(&home).arg(home.join("build").join("main.js")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match c.spawn() {
        Ok(ch) => { kill_with_us(&ch); crate::app::diag("генератор PO-токенов запущен"); *POT.lock().unwrap() = Some(ch); }
        Err(e) => crate::app::diag(&format!("генератор PO-токенов не запустился: {e}")),
    }
}
/// Привязать процесс к заданию Windows «закрыть вместе с нами»: при любом выходе Silo (даже при вылете) сервер Node тоже закрывается,
/// и установщик может перезаписать его файлы.
pub(crate) fn kill_with_us(ch: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::*;
    static JOB: OnceLock<usize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() { return 0; }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const core::ffi::c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32) == 0 {
            CloseHandle(job);
            return 0;
        }
        // дескриптор задания не закрываем: он живёт, пока жива программа
        job as usize
    });
    if job != 0 { unsafe { AssignProcessToJobObject(job as _, ch.as_raw_handle() as _); } }
}
/// Остановить генератор при выходе из программы.
pub fn stop_pot() { if let Some(mut c) = POT.lock().unwrap_or_else(|e| e.into_inner()).take() { kill_tree(c.id()); let _ = c.wait(); } }

/// Команда yt-dlp с общими параметрами: тайм-ауты, повторы, среда выполнения JS, если она есть.

fn base(exe: &str) -> Command {
    let mut c = cmd(exe);
    c.args(["--no-warnings", "--socket-timeout", "20", "--retries", "3"]);
    if let Some(n) = node_path() {
        if knows(exe, "--js-runtimes") { c.args(["--js-runtimes", &format!("node:{n}")]); }
    }
    c
}

pub fn last_line(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    s.lines().filter(|l| l.contains("ERROR")).last().or_else(|| s.lines().last()).unwrap_or("yt-dlp").trim().to_string()
}

pub fn requires_youtube_signin(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("sign in to confirm") && error.contains("not a bot")
}

/// Версия yt-dlp (для проверки в настройках).
pub fn version(exe: &str) -> Result<String, String> {
    let o = cmd(exe).arg("--version").output().map_err(|e| e.to_string())?;
    if !o.status.success() { return Err(last_line(&o.stderr)); }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Обновить yt-dlp (YouTube часто меняется, и старая версия перестаёт работать). Запускается по кнопке в настройках.
pub fn update(exe: &str) -> Result<String, String> {
    let o = cmd(exe).arg("-U").output().map_err(|e| e.to_string())?;
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    if !o.status.success() { return Err(last_line(text.as_bytes())); }
    Ok(text.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("готово").trim().to_string())
}

/// Раз в сутки тихо запустить «yt-dlp -U» для своего (скачанного или установленного) yt-dlp. Результат пишется в журнал.
pub fn auto_update(rt: &tokio::runtime::Handle, exe: String) {
    static DONE: OnceLock<()> = OnceLock::new();
    if DONE.set(()).is_err() || !is_managed(&exe) { return; }
    let mark = bin_dir().join("last-update");
    let fresh = std::fs::metadata(&mark).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs() < 86400).unwrap_or(false);
    if fresh { return; }
    rt.spawn_blocking(move || {
        let r = update(&exe);
        let _ = std::fs::create_dir_all(bin_dir());
        let _ = std::fs::write(&mark, "");
        crate::app::diag(&format!("обновление yt-dlp: {}", match r { Ok(m) => m, Err(e) => e }));
    });
}

/// Процесс, который пишет звуковую дорожку (m4a/AAC, её умеет наш декодер) в stdout.
pub fn audio_pipe(exe: &str, vid: &str) -> Result<Child, String> {
    // «#alt1», «#alt2» — повтор после отказа YouTube: другой набор клиентов
    let (vid, attempt) = match vid.split_once("#alt") { Some((v, n)) => (v, n.parse().unwrap_or(1)), None => (vid, 0) };
    let url = format!("https://www.youtube.com/watch?v={vid}");
    let mut c = media(exe, attempt);
    c.args(["-f", &audio_format(), "--no-playlist", "--no-part", "--quiet", "-o", "-", &url])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = c.spawn().map_err(|e| format!("yt-dlp не запустился: {e}"))?;
    kill_with_us(&child);
    Ok(child)
}

/// Скачать звуковую дорожку в файл (для заранее подготовленных треков).
pub fn audio_file(exe: &str, vid: &str, out: &std::path::Path) -> Result<&'static str, String> {
    audio_file_with_cancel(exe, vid, out, None)
}

pub fn audio_file_with_cancel(exe: &str, vid: &str, out: &std::path::Path, cancel: Option<&AtomicBool>) -> Result<&'static str, String> {
    let url = format!("https://www.youtube.com/watch?v={vid}");
    let cancelled = || cancel.is_some_and(|flag| flag.load(Relaxed));
    static RUN_UNTIL_DONE: AtomicBool = AtomicBool::new(false);
    // подготовка наперёд идёт по одной: всплески запросов чаще вызывают бот-проверку YouTube
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // подготовка наперёд: при отказе YouTube ждём и повторяем другим клиентом (до двух повторов)
    let mut err = String::new();
    let mut ok = false;
    let mut attempt = 0;
    while attempt < 4 {
        if cancelled() { break; }
        if attempt > 0 && attempt < 3 {
            let until = Instant::now() + Duration::from_millis(1500 * attempt);
            while Instant::now() < until && !cancelled() { std::thread::sleep(Duration::from_millis(50)); }
            if cancelled() { break; }
        }
        let mut c = media(exe, attempt as usize);
        c.args(["-f", &audio_format(), "--no-playlist", "--no-part", "--force-overwrites", "--quiet", "-o"]).arg(out).arg(&url);
        let (status, stderr) = match prefetch_output(&mut c, cancel.unwrap_or(&RUN_UNTIL_DONE)) {
            Ok(Some(output)) => output,
            Ok(None) => break,
            Err(e) => { err = e; break; }
        };
        if status.success() { ok = true; break; }
        err = last_line(&stderr);
        crate::app::diag(&format!("подготовка {vid}, попытка {}: {err}", attempt + 1));
        let Some(next) = next_audio_attempt(attempt as u8, browser_session().is_some(), &err) else { break };
        attempt = u64::from(next);
    }
    if !ok || cancelled() {
        let _ = std::fs::remove_file(out);
        return Err(if cancelled() { "Подготовка отменена".into() } else { err });
    }
    if std::fs::metadata(out).map(|m| m.len()).unwrap_or(0) < 10_000 { let _ = std::fs::remove_file(out); return Err("yt-dlp: файл пустой".into()); }
    let mut signature = [0; 8];
    let result = std::fs::File::open(out).and_then(|mut file| file.read_exact(&mut signature)).map_err(|error| error.to_string())
        .and_then(|()| audio_extension(signature).ok_or_else(|| "yt-dlp вернул неподдерживаемый аудиофайл".to_owned()));
    if result.is_err() { let _ = std::fs::remove_file(out); }
    result
}

pub(crate) fn audio_extension(signature: [u8; 8]) -> Option<&'static str> {
    if signature.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) { Some("webm") }
    else if &signature[4..] == b"ftyp" { Some("m4a") }
    else { None }
}

fn prefetch_output(cmd: &mut Command, cancel: &AtomicBool) -> Result<Option<(std::process::ExitStatus, Vec<u8>)>, String> {
    let mut child = cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("yt-dlp не запустился: {e}"))?;
    kill_with_us(&child);
    let stderr = child.stderr.take().map(read_pipe);
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(Some(status)),
            Ok(None) if cancel.load(Relaxed) => break Ok(None),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => break Err(error.to_string()),
        }
    };
    if !matches!(outcome, Ok(Some(_))) {
        kill_tree(child.id());
        let _ = child.kill();
        let _ = child.wait();
    }
    outcome.map(|status| status.map(|value| (value, stderr.and_then(|worker| worker.join().ok()).unwrap_or_default())))
}

/// Остановить yt-dlp вместе с дочерними процессами (Node/Deno).
/// 
pub fn kill_tree(pid: u32) {
    let _ = cmd("taskkill").args(["/F", "/T", "/PID", &pid.to_string()]).output();
}

/// Прямая ссылка на видеодорожку H.264 (без звука, до 720p): её открывает Media Foundation.
pub fn video_url(exe: &str, vid: &str, cancel: &AtomicBool) -> Result<String, String> {
    let url = format!("https://www.youtube.com/watch?v={vid}");
    let (stdout, stderr, status) = capture_cancellable(
        media(exe, 0)
            .args(["-f", "bestvideo[vcodec^=avc1][height<=720][ext=mp4]/best[vcodec^=avc1][height<=720]/18", "--no-playlist", "-g", &url]),
        cancel,
        Duration::from_secs(30),
        "Загрузка клипа отменена",
        "YouTube не вернул ссылку на клип вовремя",
    )?;
    if !status.success() { return Err(last_line(&stderr)); }
    String::from_utf8_lossy(&stdout).lines().next().map(|x| x.trim().to_string()).filter(|x| x.starts_with("http")).ok_or_else(|| "yt-dlp не вернул ссылку на видео".into())
}

/// Запустить yt-dlp с аргументами и разобрать JSON-вывод (-J).
pub fn json(exe: &str, args: &[String]) -> Result<serde_json::Value, String> {
    let o = base(exe).args(args).output().map_err(|e| format!("yt-dlp не запустился: {e}"))?;
    if !o.status.success() { return Err(last_line(&o.stderr)); }
    serde_json::from_slice(&o.stdout).map_err(|e| format!("yt-dlp: непонятный ответ ({e})"))
}

#[derive(Clone, Copy)]
pub enum SearchSource {
    Music,
    Videos,
}

/// Плоский поиск не извлекает медиа. При новом запросе останавливаем старый процесс.
pub fn search(exe: &str, q: &str, n: u32, source: SearchSource, cancel: &AtomicBool) -> Result<Vec<silo_core::model::Track>, String> {
    let target = match source {
        SearchSource::Music => song_search_url(q),
        SearchSource::Videos => format!("ytsearch{n}:{q}"),
    };
    flat_tracks(exe, &target, n, cancel)
}

pub fn radio_tracks(exe: &str, vid: &str) -> Result<Vec<silo_core::model::Track>, String> {
    if vid.len() != 11 || !vid.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) {
        return Err("Некорректный идентификатор трека".into());
    }
    let url = format!("https://www.youtube.com/watch?v={vid}&list=RD{vid}");
    flat_tracks(exe, &url, 45, &AtomicBool::new(false))
}

fn flat_tracks(exe: &str, target: &str, n: u32, cancel: &AtomicBool) -> Result<Vec<silo_core::model::Track>, String> {
    let (stdout, stderr, status) = capture_cancellable(
        cmd(exe)
            .args(["--no-warnings", "--socket-timeout", "6", "--retries", "0", "--extractor-retries", "0", "--flat-playlist", "-J"])
            .args(["--playlist-end", &n.to_string(), target]),
        cancel,
        Duration::from_secs(9),
        "Поиск отменён",
        "YouTube не ответил на поиск вовремя",
    )?;
    if !status.success() { return Err(last_line(&stderr)); }
    let v = serde_json::from_slice(&stdout).map_err(|e| format!("yt-dlp: непонятный ответ ({e})"))?;
    Ok(tracks_of(&v))
}

fn capture_cancellable(
    command: &mut Command,
    cancel: &AtomicBool,
    timeout: Duration,
    cancelled: &str,
    expired: &str,
) -> Result<(Vec<u8>, Vec<u8>, std::process::ExitStatus), String> {
    if cancel.load(Relaxed) { return Err(cancelled.into()); }
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("yt-dlp не запустился: {e}"))?;
    let stdout = read_pipe(child.stdout.take().unwrap());
    let stderr = read_pipe(child.stderr.take().unwrap());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if cancel.load(Relaxed) => break Err(cancelled.to_owned()),
            Ok(None) if Instant::now() >= deadline => break Err(expired.to_owned()),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => break Err(e.to_string()),
        }
    };
    if status.is_err() {
        kill_tree(child.id());
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = status?;
    let stderr = stderr.join().unwrap_or_default();
    let stdout = stdout.join().unwrap_or_default();
    Ok((stdout, stderr, status))
}

pub fn read_pipe(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

/// Треки из ответа yt-dlp (поиск или плейлист в режиме --flat-playlist).
pub fn tracks_of(v: &serde_json::Value) -> Vec<silo_core::model::Track> {
    v["entries"].as_array().cloned().unwrap_or_default().iter().filter_map(|e| {
        let id = e["id"].as_str()?;
        if id.len() != 11 { return None; }
        let title = e["title"].as_str()?.trim();
        if title.is_empty() { return None; }
        let credited = e["artist"].as_str().filter(|s| !s.trim().is_empty())
            .or_else(|| e["artists"].as_array()?.iter().filter_map(|a| a.as_str()).find(|s| !s.trim().is_empty()));
        let channel = e["channel"].as_str().filter(|s| !s.trim().is_empty()).or_else(|| e["uploader"].as_str()).unwrap_or("");
        let mut track = yt_track(id, title, channel, e["duration"].as_f64().unwrap_or(0.0) as u32);
        if let Some(artist) = credited { track.artist = artist.trim().into(); }
        Some(track)
    }).collect()
}

pub fn video_artist<'a>(title: &'a str, channel: &'a str) -> &'a str {
    let name = silo_core::echo::artist_name(channel);
    if name != channel.trim() { return name; }
    // У клипов на канале лейбла исполнитель обычно указан в начале заголовка.
    for separator in [" - ", " — ", " – "] {
        if let Some((artist, song)) = title.split_once(separator) {
            let artist = artist.trim();
            if !song.trim().is_empty() && artist.chars().any(char::is_alphanumeric)
                && artist.split_whitespace().count() <= 7 && !artist.contains(['[', '(', '|', ':'])
                && !song.trim().eq_ignore_ascii_case(name) {
                return silo_core::echo::artist_name(artist);
            }
        }
    }
    name
}

/// Трек YouTube по id видео (обложка — миниатюра видео).
pub fn yt_track(id: &str, title: &str, channel: &str, dur: u32) -> silo_core::model::Track {
    let mut t = silo_core::model::Track::stub(&format!("youtube:{id}"), vec![]);
    let page = format!("https://www.youtube.com/watch?v={id}");
    t.source = "youtube".into();
    t.url = page.clone();
    t.license_url = page;
    t.name = title.to_string();
    t.artist = video_artist(title, channel).to_string();
    t.image = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
    t.duration = dur;
    t
}

/// Процентное кодирование для адресов (кириллица, пробелы, &, #).
pub fn urlenc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn song_search_url(q: &str) -> String {
    format!("https://music.youtube.com/search?q={}#songs", urlenc(q))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_read_failures_are_distinct_from_youtube_failures() {
        assert!(browser_read_failed("ERROR: Failed to decrypt with DPAPI."));
        assert!(browser_read_failed("ERROR: Could not copy Chrome cookie database."));
        assert!(!browser_read_failed("ERROR: HTTP Error 403: Forbidden"));
        assert!(!browser_read_failed("ERROR: Requested format is not available"));
    }

    #[test]
    fn disabled_video_does_not_spawn_its_extractor() {
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            video_url("missing-silo-test-executable", "dQw4w9WgXcQ", &cancelled).unwrap_err(),
            "Загрузка клипа отменена",
        );
    }
    #[test]
    fn browser_access_is_explicit_and_uses_the_selected_browser() {
        let local = std::path::Path::new(r"C:\Test User\AppData\Local");
        let cases = [
            (Browser::Firefox, "firefox"),
            (Browser::Chrome, "chrome"),
            (Browser::Edge, "edge"),
            (Browser::Yandex, r"chromium:C:\Test User\AppData\Local\Yandex\YandexBrowser\User Data"),
        ];
        let mut command = Command::new("yt-dlp");
        add_browser_arg(&mut command, None, local);
        assert_eq!(command.get_args().len(), 0);
        for (browser, expected) in cases {
            let mut command = Command::new("yt-dlp");
            add_browser_arg(&mut command, Some(browser), local);
            assert_eq!(command.get_args().collect::<Vec<_>>(), ["--cookies-from-browser", expected]);
        }
    }
    #[test]
    fn only_explicit_youtube_bot_check_requires_signin() {
        assert!(requires_youtube_signin("ERROR: Sign in to confirm you’re not a bot."));
        assert!(!requires_youtube_signin("Requested format is not available"));
        assert!(!requires_youtube_signin("Sign in to confirm your age"));
    }
    #[test]
    fn identifies_saved_aac_and_opus_containers() {
        assert_eq!(audio_extension(*b"\0\0\0\x18ftyp"), Some("m4a"));
        assert_eq!(audio_extension([0x1a, 0x45, 0xdf, 0xa3, 0, 0, 0, 0]), Some("webm"));
        assert_eq!(audio_extension(*b"<!doctyp"), None);
    }
    #[test]
    fn cancelled_prefetch_stops_child_promptly() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let signal = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            flag.store(true, Relaxed);
        });
        let start = Instant::now();
        let outcome = prefetch_output(cmd("ping.exe").args(["-n", "10", "127.0.0.1"]), &cancel);
        signal.join().unwrap();
        assert!(matches!(outcome, Ok(None)));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn parses_flat_search() {
        let j = serde_json::json!({"_type":"playlist","entries":[
            {"_type":"url","id":"tLVVhfJqohU","title":"Группа крови","duration":284.0,"channel":"Kino - Topic","uploader":"Kino"},
            {"_type":"url","id":"UCxxxxxxxxxxxxxxxxxxxxxx","title":"канал"},
            {"_type":"url","id":"J6x7N_SDkyU","title":"Без длины","uploader":"X"}]});
        let t = tracks_of(&j);
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].id.as_str(), t[0].artist.as_str(), t[0].duration), ("youtube:tLVVhfJqohU", "Kino", 284));
        assert_eq!(t[1].duration, 0);
    }
    #[test]
    fn encodes_query() {
        assert_eq!(urlenc("a b&c"), "a%20b%26c");
        assert_eq!(urlenc("кино"), "%D0%BA%D0%B8%D0%BD%D0%BE");
    }
}
