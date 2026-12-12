//! Самопроверка интерфейса: SILO_DEMO=<папка> проходит по экранам и сохраняет снимки окна (без доступа к экрану).
use eframe::egui;

use crate::app::{SiloApp, Tab};

pub struct Demo { dir: std::path::PathBuf, step: usize, at: f64, waiting: bool, done: std::sync::Arc<std::sync::atomic::AtomicBool>, saved: Option<String>, started: bool }

impl Demo {
    pub fn from_env() -> Option<Demo> {
        std::env::var_os("SILO_DEMO").map(|d| Demo { dir: d.into(), step: 0, at: 0.0, waiting: false, done: Default::default(), saved: None, started: false })
    }
}

const STEPS: [(&str, f64); 19] = [
    ("01-home", 6.0), ("02-search", 7.0), ("04-liked", 3.0), ("05-playlists", 3.0), ("06-history", 3.0),
    ("07-settings-look", 2.0), ("08-settings-yt", 2.0), ("09-settings-sound", 2.0), ("09b-ai-missing", 2.0), ("09c-ai-installing", 2.0), ("09d-ai-ready", 2.0), ("10-queue", 3.0), ("11-lyrics", 4.0), ("12-karaoke", 2.0), ("13-light", 3.0), ("14-preview", 8.0), ("15-youtube", 14.0), ("16-onb-welcome", 2.0), ("17-onb-artists", 2.0),
];

/// Медленный кадр (>120 мс) пишем в diag.log: так видно, что тормозит у пользователя. В замере SILO_BENCH=wave ещё и копим максимум.
pub fn slow(what: &str, t0: std::time::Instant) {
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    BENCH_MAX.with(|m| { let mut m = m.borrow_mut(); if ms > *m { *m = ms; } });
    if ms > 120.0 { crate::app::diag(&format!("медленный кадр: {what} {ms:.0} мс")); }
}
pub struct SlowGuard(pub std::time::Instant, pub &'static str);
impl Drop for SlowGuard {
    fn drop(&mut self) {
        FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        HOVER_TIMINGS.with(|timings| {
            if let Some(samples) = timings.borrow_mut().as_mut() { samples.push(self.0.elapsed().as_secs_f64() * 1000.0); }
        });
        slow(self.1, self.0);
    }
}
pub static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn take_frames() -> u64 { FRAMES.swap(0, std::sync::atomic::Ordering::Relaxed) }
thread_local! { static BENCH_MAX: std::cell::RefCell<f64> = const { std::cell::RefCell::new(0.0) }; }
thread_local! { static HOVER_TIMINGS: std::cell::RefCell<Option<Vec<f64>>> = const { std::cell::RefCell::new(None) }; }
thread_local! { static SEARCH_TEST_KEY: std::cell::Cell<Option<egui::Key>> = const { std::cell::Cell::new(None) }; }
thread_local! { static SEARCH_TEST_FOCUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
fn take_max() -> f64 { BENCH_MAX.with(|m| std::mem::take(&mut *m.borrow_mut())) }

/// Замер волны: SILO_BENCH=wave (SILO_FAKE_YTDLP — путь к yt-dlp): запуск «Эхо», затем 6 пропусков раз в 6 с; в stderr — худший кадр и время до звука.
fn bench_wave(app: &mut SiloApp, ctx: &egui::Context) {
    let t = ctx.input(|i| i.time);
    let st = app.bench_step;
    let log = |app: &SiloApp, what: &str| eprintln!("[wave t={t:.1}] {what}: route={} playing={} pos={:.1} queue={} pos#={} src={}", app.route_name(), app.ps.playing, app.ps.pos, app.queue.len(), app.pos, app.last_src);
    match st {
        0 if t > 1.0 => {
            app.prefs.onboarded = true; app.prefs.volume = 0.0; app.set_volume_live(0.0);
            app.prefs.yt_mode = "ytdlp".into(); app.prefs.ytdlp_path = std::env::var("SILO_FAKE_YTDLP").unwrap_or_default();
            app.prefs.tastes = vec!["rock".into(), "indie".into()];
            if let Ok(u) = std::env::var("SILO_UPSCALE") { app.prefs.upscale = u.parse().unwrap_or(0); }
            app.tab = Tab::Home; app.start_wave(None, None); app.bench_step = 1; app.selftest_at = t; take_max(); take_frames(); log(app, "wave start");
        }
        1 if app.ps.playing && app.ps.pos > 0.3 => { eprintln!("[wave] первый звук через {:.1} с, худший кадр {:.0} мс", t - app.selftest_at, take_max()); app.bench_step = 2; app.selftest_at = t; take_frames(); }
        1 if t - app.selftest_at > 40.0 => { log(app, "NO SOUND"); std::process::exit(2); }
        s @ 2..=13 if s % 2 == 0 && t - app.selftest_at > 6.0 => { eprintln!("[wave] кадров за {:.0} с: {}", t - app.selftest_at, take_frames()); log(app, "skip"); take_max(); app.skip(1); app.bench_step += 1; app.selftest_at = t; }
        s @ 3..=13 if s % 2 == 1 && app.ps.playing && app.ps.pos > 0.3 && app.ps.pos < 5.0 => { eprintln!("[wave] пропуск {}: звук через {:.2} с, худший кадр {:.0} мс, {}", s / 2, t - app.selftest_at, take_max(), app.last_src); app.bench_step += 1; app.selftest_at = t; take_frames(); }
        s @ 3..=13 if s % 2 == 1 && t - app.selftest_at > 20.0 => { eprintln!("[wave] пропуск {}: НЕТ ЗВУКА 20 с, худший кадр {:.0} мс", s / 2, take_max()); app.bench_step += 1; app.selftest_at = t; }
        14 => { eprintln!("[wave] конец"); std::process::exit(0); }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(250));
}

/// Замеры: SILO_BENCH=preview|youtube — найти «кино группа крови» и включить превью (свой движок) или полный трек (официальный плеер), звук на нуле.
pub fn bench(app: &mut SiloApp, ctx: &egui::Context) {
    let Some(mode) = std::env::var("SILO_BENCH").ok() else { return };
    if mode == "wave" { bench_wave(app, ctx); return; }
    let t = ctx.input(|i| i.time);
    let step = app.bench_step;
    if step == 0 && t > 1.0 { app.prefs.volume = 0.0; app.set_volume_live(0.0); app.tab = Tab::Search; app.demo_query("кино группа крови"); app.bench_step = 1; }
    if step == 1 { if let Some(mut tr) = app.demo_first_result() { if mode == "preview" { tr.kind = "preview".into(); } if mode != "idle" { app.play(vec![tr], 0, false); } app.tab = Tab::Home; app.bench_step = 2; } }
    ctx.request_repaint_after(std::time::Duration::from_millis(200));
}

/// Самопроверка yt-dlp с поддельным yt-dlp.exe (SILO_SELFTEST=ytdlp, SILO_FAKE_YTDLP=<путь>): поиск → воспроизведение → перемотка. Журнал — в stderr.
pub fn selftest(app: &mut SiloApp, ctx: &egui::Context) {
    let Ok(mode) = std::env::var("SILO_SELFTEST") else { return };
    if mode == "enhance" { selftest_enhance(app, ctx); return; }
    if mode == "hover-ui" { selftest_hover_ui(app, ctx); return; }
    if mode == "local-audio" { selftest_local_audio(app, ctx); return; }
    if mode == "search-sections" { selftest_search_sections(app, ctx); return; }
    let test_failure = mode == "ytdlp-failure";
    let t = ctx.input(|i| i.time);
    let st = app.bench_step;
    let log = |app: &SiloApp, what: &str| eprintln!("[selftest t={:.1}] {what}: route={} playing={} pos={:.1} dur={:.1} results={} toasts={:?}", ctx.input(|i| i.time), app.route_name(), app.ps.playing, app.ps.pos, app.ps.dur, app.demo_result_count(), app.toasts.iter().map(|x| x.text.clone()).collect::<Vec<_>>());
    match st {
        0 if t > 1.0 => {
            app.prefs.onboarded = true;
            app.prefs.volume = 0.0; app.set_volume_live(0.0);
            app.prefs.yt_mode = if mode == "embed" { "embed".into() } else { "ytdlp".into() };
            app.prefs.ytdlp_path = std::env::var("SILO_FAKE_YTDLP").unwrap_or_default();
            if let Ok(u) = std::env::var("SILO_UPSCALE") { app.prefs.upscale = u.parse().unwrap_or(0); }
            if std::env::var("SILO_HOLD").is_ok() { app.prefs.repeat = "one".into(); app.prefs.gapless = false; }
            if mode == "wave" {
                app.start_wave(None, None);
                app.bench_step = 8;
                app.selftest_at = t;
                log(app, "wave requested on a clean profile");
                return;
            }
            if let Ok(id) = std::env::var("SILO_SELFTEST_VIDEO_ID") {
                app.play(vec![crate::ytdlp::yt_track(&id, "YouTube fixture", "", 0)], 0, false);
                app.bench_step = 2;
                app.selftest_at = t;
                log(app, "explicit YouTube track selected");
                ctx.request_repaint();
                return;
            }
            app.tab = Tab::Search; app.demo_query("кино группа крови");
            app.bench_step = 1; app.selftest_at = t; log(app, "search sent");
        }
        1 if app.demo_result_count() > 0 => {
            log(app, "results");
            if let Some(tr) = app.demo_first_result() {
                eprintln!("[selftest] first = {} / {} / {}s / {}", tr.name, tr.artist, tr.duration, tr.id);
                let mut queue = vec![tr];
                if test_failure {
                    queue.push(crate::ytdlp::yt_track("dQw4w9WgXcQ", "Next track", "Fixture", 180));
                }
                app.play(queue, 0, false);
            }
            app.bench_step = 2;
            app.selftest_at = t;
        }
        1 if t - app.selftest_at > 15.0 => { log(app, "NO RESULTS"); std::process::exit(2); }
        2 if test_failure => {
            if app.pos != 0 { log(app, "ERROR: skipped the failed track"); std::process::exit(3); }
            if app.toasts.iter().any(|toast| toast.text == app.t("webPlaybackFailed")) {
                if app.route_name() != "none" || app.ps.playing || !app.can_retry_ytdlp() {
                    log(app, "ERROR: retry was not available after the failure");
                    std::process::exit(4);
                }
                log(app, "media error displayed; original track retained");
                app.retry_failed_ytdlp();
                app.bench_step = 7;
                app.selftest_at = t;
            }
            if t - app.selftest_at > 40.0 { log(app, "ERROR: playback failure was not displayed"); std::process::exit(5); }
        }
        2 if std::env::var("SILO_HOLD").is_ok() => { if t - app.selftest_at > 3.0 { log(app, "playing (удержание для замера)"); app.bench_step = 99; } }
        2 if t - app.selftest_at > 28.0 => { log(app, "NO AUDIO"); std::process::exit(6); }
        2 if app.ps.playing && app.ps.started && app.ps.pos >= 0.5 => { log(app, "audio started"); app.seek(14.0); app.bench_step = 3; app.selftest_at = t; }
        3 if t - app.selftest_at > 1.5 => { log(app, "after seek (during download)"); app.bench_step = 4; app.selftest_at = t; }
        4 if t - app.selftest_at > 7.0 => { log(app, "after download"); app.seek(2.0); app.bench_step = 5; app.selftest_at = t; }
        5 if t - app.selftest_at > 2.0 => { log(app, "after seek back to 2s"); app.toggle(); app.bench_step = 6; app.selftest_at = t; }
        6 if t - app.selftest_at > 1.5 => { log(app, "paused"); std::process::exit(0); }
        7 if test_failure => {
            if app.pos != 0 || app.queue.len() != 2 { log(app, "ERROR: retry changed the queue"); std::process::exit(7); }
            if app.can_retry_ytdlp() {
                log(app, "manual retry restarted all attempts for the same track");
                std::process::exit(0);
            }
            if t - app.selftest_at > 40.0 { log(app, "ERROR: manual retry did not finish"); std::process::exit(8); }
        }
        8 => {
            if app.wave && app.queue.len() > 1 && app.ps.playing && app.ps.pos >= 0.5 {
                log(app, &format!("wave playing, tracks={}", app.queue.len()));
                std::process::exit(0);
            }
            if t - app.selftest_at > 45.0 {
                log(app, &format!("NO WAVE PLAYBACK, tracks={}", app.queue.len()));
                std::process::exit(9);
            }
        }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
}

pub fn hover_test_input(input: &mut egui::RawInput) {
    if SEARCH_TEST_FOCUS.with(|focused| focused.get()) { input.focused = true; }
    if let Some(key) = SEARCH_TEST_KEY.with(|key| key.take()) {
        for pressed in [true, false] {
            input.events.push(egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: egui::Modifiers::NONE });
        }
    }
    HOVER_TIMINGS.with(|timings| {
        if let Some(samples) = timings.borrow().as_ref() {
            let points = [(80.0, 142.0), (80.0, 186.0), (450.0, 252.0), (1058.0, 251.0), (1000.0, 305.0)];
            let (x, y) = points[samples.len() % points.len()];
            input.events.push(egui::Event::PointerMoved(egui::Pos2::new(x, y)));
        }
    });
}

fn selftest_hover_ui(app: &mut SiloApp, ctx: &egui::Context) {
    let time = ctx.input(|input| input.time);
    match app.bench_step {
        0 => {
            app.prefs.onboarded = true;
            app.tab = Tab::Search;
            let tracks = (0..100).map(|index| {
                let mut track = silo_core::model::Track::stub(&format!("local:{index}"), vec![]);
                track.source = "local".into();
                track.name = format!("Запись {index} — проверка наведения");
                track.artist = "Тестовая библиотека".into();
                track
            }).collect();
            app.pages.res = Some(std::sync::Arc::new(tracks));
            app.bench_step = 1;
        }
        1 if time > 1.5 => {
            HOVER_TIMINGS.with(|timings| *timings.borrow_mut() = Some(Vec::with_capacity(150)));
            app.bench_step = 2;
        }
        2 if HOVER_TIMINGS.with(|timings| timings.borrow().as_ref().is_some_and(|samples| samples.len() >= 150)) => {
            let mut timings = HOVER_TIMINGS.with(|timings| timings.borrow_mut().take().unwrap());
            timings.sort_by(f64::total_cmp);
            let n = timings.len();
            eprintln!("[hover-ui] {n} frames; median {:.2} ms; p95 {:.2} ms; max {:.2} ms", timings[n / 2], timings[n * 95 / 100], timings[n - 1]);
            std::process::exit(0);
        }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(16));
}

fn selftest_local_audio(app: &mut SiloApp, ctx: &egui::Context) {
    let t = ctx.input(|i| i.time);
    let soak_until = std::env::var("SILO_LOCAL_SOAK_SECONDS").ok().and_then(|seconds| seconds.parse::<f64>().ok()).unwrap_or_default();
    let step = app.bench_step.checked_sub(1).map_or(0, |step| step % 3 + 1);
    let cycle = app.bench_step.saturating_sub(1) / 3 + 1;
    match step {
        0 if t > 1.0 => {
            let dir = std::path::PathBuf::from(std::env::var_os("SILO_DATA_DIR").expect("isolated self-test directory"));
            let path = dir.join("audio-test.wav");
            let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut wav = hound::WavWriter::create(&path, spec).unwrap();
            for frame in 0..48_000 * 4 {
                let phase = frame as f32 * std::f32::consts::TAU * 440.0 / 48_000.0;
                wav.write_sample((phase.sin() * 2000.0) as i16).unwrap();
            }
            wav.finalize().unwrap();
            let mut track = silo_core::model::Track::stub("local:audio-test", vec![]);
            track.name = "Native audio test".into();
            track.source = "local".into();
            track.duration = 4;
            track.audio = path.to_string_lossy().into_owned();
            app.prefs.onboarded = true;
            app.prefs.volume = 0.0;
            app.set_volume_live(0.0);
            let tracks = if soak_until > 0.0 {
                app.prefs.repeat = "all".into();
                (0..3).map(|index| silo_core::model::Track { id: format!("local:audio-test-{index}"), ..track.clone() }).collect()
            } else { vec![track] };
            app.play(tracks, 0, false);
            app.bench_step = 1;
            app.selftest_at = t;
            take_max();
        }
        1 if app.ps.playing && app.ps.started && app.ps.pos >= 0.1 => {
            let max_ui = take_max();
            if cycle % 60 == 1 {
                eprintln!("[local-audio] cycle {cycle}; WASAPI advanced in {:.0} ms; max UI work {:.0} ms", (t - app.selftest_at) * 1000.0, max_ui);
            }
            app.seek(2.0);
            app.bench_step += 1;
            app.selftest_at = t;
        }
        2 if t - app.selftest_at > 0.4 && app.ps.pos > 2.2 => {
            app.toggle();
            app.bench_step += 1;
        }
        3 if !app.ps.playing && t < soak_until => {
            app.skip(1);
            app.bench_step += 1;
            app.selftest_at = t;
        }
        3 if !app.ps.playing => { eprintln!("[local-audio] {cycle} playback, seek and pause cycles passed"); std::process::exit(0); }
        1..=3 if t - app.selftest_at > 8.0 => { eprintln!("[local-audio] timed out"); std::process::exit(1); }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(25));
}

fn selftest_search_sections(app: &mut SiloApp, ctx: &egui::Context) {
    let t = ctx.input(|i| i.time);
    match app.bench_step {
        0 if t > 1.0 => {
            // Сценарий пишет только во временную базу самопроверки.
            assert!(std::env::var_os("SILO_DATA_DIR").is_some());
            app.prefs.onboarded = true;
            app.prefs.yt_mode = "ytdlp".into();
            app.prefs.ytdlp_path = std::env::var("SILO_FAKE_YTDLP").unwrap_or_default();
            let mut local = silo_core::model::Track::stub("local:fixture", vec![]);
            local.name = "Example local search fixture".into();
            local.source = "local".into();
            let file = std::path::PathBuf::from(std::env::var_os("SILO_DATA_DIR").unwrap()).join("fixture.wav");
            std::fs::write(&file, []).unwrap();
            local.audio = file.to_string_lossy().into_owned();
            crate::backend::db(&app.be).save_download(&local, &local.audio).unwrap();
            app.tab = Tab::Search;
            app.demo_query("search fixture");
            app.pages.focus_search = true;
            SEARCH_TEST_FOCUS.with(|focused| focused.set(true));
            app.bench_step = 1;
            app.selftest_at = t;
        }
        1 if app.demo_search_sections() == (1, 0, true) => {
            eprintln!("[search-sections] local result visible while online is pending");
            SEARCH_TEST_KEY.with(|key| key.set(Some(egui::Key::ArrowDown)));
            app.bench_step = 2;
        }
        2 if app.demo_search_selected() == Some("local:fixture") => {
            SEARCH_TEST_KEY.with(|key| key.set(Some(egui::Key::Enter)));
            app.bench_step = 3;
        }
        3 if app.demo_search_sections() == (1, 1, false) => {
            assert_eq!(app.queue.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(), ["local:fixture", "youtube:GFDuNIFqnjc"]);
            assert_eq!(app.cur().map(|track| track.id.as_str()), Some("local:fixture"));
            assert_eq!(app.demo_search_selected(), Some("local:fixture"));
            eprintln!("[search-sections] Enter started the selected track; online results preserved selection and joined the queue");
            let first = app.demo_results().pop().unwrap();
            let mut second = first.clone();
            second.id = "youtube:dQw4w9WgXcQ".into();
            for track in [&first, &second] {
                let key = crate::cache::key(&track.id);
                let path = app.cache.path_for(&key, if track.id == second.id { "webm" } else { "m4a" });
                std::fs::write(&path, [0; 10_000]).unwrap();
                app.cache.finish(&key, Some(path), t);
            }
            app.apply(crate::app::Act::DownloadAll(std::sync::Arc::new(vec![first.clone(), first, second])));
            app.bench_step = 4;
        }
        4 if app.download_progress.is_none() => {
            let paths = crate::backend::db(&app.be).download_paths().unwrap();
            let first = &paths["local:youtube:GFDuNIFqnjc"];
            let second = &paths["local:youtube:dQw4w9WgXcQ"];
            assert_ne!(first, second);
            assert!(second.ends_with(".webm"));
            assert!(std::path::Path::new(first).is_file() && std::path::Path::new(second).is_file());
            assert_eq!(paths.len(), 3);
            eprintln!("[search-sections] batch saved both distinct tracks from cache and deduplicated the repeated entry");
            app.demo_query("Track under test");
            app.bench_step = 5;
        }
        5 if app.demo_search_sections() == (2, 0, false) => {
            eprintln!("[search-sections] saved and online copies of the same ID occupy one row");
            std::process::exit(0);
        }
        1..=5 if t - app.selftest_at > 12.0 => {
            eprintln!("[search-sections] not observed: {:?}", app.demo_search_sections());
            std::process::exit(2);
        }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
}

/// Самопроверка подготовки наперёд и «Сильного» апскейла с поддельными yt-dlp и Python (SILO_SELFTEST=enhance).
fn selftest_enhance(app: &mut SiloApp, ctx: &egui::Context) {
    let t = ctx.input(|i| i.time);
    let st = app.bench_step;
    let files = |d: &std::path::Path| -> String { let mut v: Vec<String> = std::fs::read_dir(d).map(|rd| rd.flatten().map(|e| format!("{}({}K)", e.file_name().to_string_lossy().chars().take(8).collect::<String>(), e.metadata().map(|m| m.len() / 1024).unwrap_or(0))).collect()).unwrap_or_default(); v.sort(); v.join(" ") };
    let log = |app: &SiloApp, what: &str| eprintln!("[enh t={:.1}] {what}: route={} playing={} pos={:.1} src={} | cache[{}] enh[{}] queue={:?} state={:?}", ctx.input(|i| i.time), app.route_name(), app.ps.playing, app.ps.pos, format!("{} fx={}", app.last_src, app.last_fx_up), files(&app.cache.dir), files(&app.cache.enh_dir), app.enh.queue_info(), app.enh.state());
    match st {
        0 if t > 1.0 => {
            app.prefs.onboarded = true;
            app.prefs.volume = 0.0; app.set_volume_live(0.0);
            app.prefs.yt_mode = "ytdlp".into();
            app.prefs.ytdlp_path = std::env::var("SILO_FAKE_YTDLP").unwrap_or_default();
            app.prefs.upscale = 2;
            app.tab = Tab::Search; app.demo_query("кино группа крови");
            app.bench_step = 1; app.selftest_at = t; log(app, "start");
        }
        1 if app.demo_result_count() > 0 => { let all = app.demo_results(); app.play(all, 0, false); app.bench_step = 2; app.selftest_at = t; log(app, "playing #1"); }
        2 if t - app.selftest_at > 5.0 => { log(app, "5s after start"); app.bench_step = 3; app.selftest_at = t; }
        3 if t - app.selftest_at > 8.0 => { log(app, "13s after start"); app.skip(1); app.bench_step = 4; app.selftest_at = t; }
        4 if t - app.selftest_at > 2.5 => { log(app, "track #2 playing"); app.skip(1); app.bench_step = 5; app.selftest_at = t; }
        5 if t - app.selftest_at > 2.5 => { log(app, "track #3 playing"); std::process::exit(0); }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
}

pub fn frame(app: &mut SiloApp, ctx: &egui::Context) {
    selftest(app, ctx);
    bench(app, ctx);
    let Some(mut d) = app.demo.take() else { return };
    let now = ctx.input(|i| i.time);
    // готовый снимок
    if d.waiting && d.done.swap(false, std::sync::atomic::Ordering::SeqCst) {
        d.step += 1;
        d.waiting = false;
        d.at = now;
        if d.step >= STEPS.len() {
            // вернуть настройки как были до самопроверки
            if let Some(s) = &d.saved { let _ = crate::backend::set_setting(&app.be, "prefs".into(), s.clone()); }
            std::process::exit(0);
        }
    }
    if d.at == 0.0 { d.at = now; d.saved = serde_json::to_string(&app.prefs).ok(); app.prefs.onboarded = true; }
    if !d.waiting {
        // подготовка шага
        let step = STEPS[d.step].0;
        match step {
            "01-home" => app.tab = Tab::Home,
            "02-search" => { if app.tab != Tab::Search { app.tab = Tab::Search; app.demo_query("кино группа крови"); } }
            "04-liked" => app.tab = Tab::Liked,
            "05-playlists" => app.tab = Tab::Playlists,
            "06-history" => app.tab = Tab::History,
            "07-settings-look" => { app.tab = Tab::Settings; app.demo_set_tab("look"); }
            "08-settings-yt" => app.demo_set_tab("yt"),
            "09-settings-sound" => { app.demo_set_tab("sound"); app.prefs.eq_on = true; }
            "09b-ai-missing" => { app.pages.focus_ai = true; }
            "09c-ai-installing" => { app.enh.demo_state(crate::enhance::Install::Installing { step: "3/6 PyTorch (≈ 2,7 ГБ, самый долгий шаг)".into(), detail: "1234 МБ, прошло 3 мин".into(), frac: None }); app.pages.focus_ai = true; }
            "09d-ai-ready" => { app.enh.demo_state(crate::enhance::Install::Ready); app.pages.focus_ai = true; }
            "10-queue" => { app.tab = Tab::Home; app.show_q = true; }
            "11-lyrics" => { app.show_q = false; app.show_l = true; app.load_lyrics(); }
            "12-karaoke" => { app.show_l = false; app.stage = true; app.karaoke = true; app.load_lyrics(); }
            "13-light" => { app.stage = false; app.karaoke = false; app.prefs.theme = "sage".into(); }
            "14-preview" => if !d.started {
                d.started = true;
                app.prefs.theme = "amber".into();
                app.stage = true; app.karaoke = true;
                app.prefs.volume = 0.0; app.set_volume_live(0.0);
                if let Some(mut t) = app.demo_first_result() { t.kind = "preview".into(); app.play(vec![t], 0, false); }
            },
            "16-onb-welcome" => app.demo_onboarding(0),
            "17-onb-artists" => app.demo_onboarding(1),
            "15-youtube" => if !d.started {
                d.started = true;
                app.stage = false; app.karaoke = false;
                app.prefs.show_video = true;
                app.tab = Tab::Search;
                if let Some(t) = app.demo_first_result() { app.play(vec![t], 0, false); }
            },
            _ => {}
        }
        if now - d.at > STEPS[d.step].1 {
            let log = format!("{}: route={:?} playing={} pos={:.1} dur={:.1} toasts={:?}
", STEPS[d.step].0, app.route_name(), app.ps.playing, app.ps.pos, app.ps.dur, app.toasts.iter().map(|t| t.text.clone()).collect::<Vec<_>>());
            { use std::io::Write; if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.dir.join("log.txt")) { let _ = f.write_all(log.as_bytes()); } }
            d.started = false;
            let (path, done, c2) = (d.dir.join(format!("{}.png", STEPS[d.step].0)), d.done.clone(), ctx.clone());
            let _ = std::fs::create_dir_all(&d.dir);
            ctx.request_screenshot(move |img| {
                let [w, h] = img.size;
                let raw: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Some(b) = image::RgbaImage::from_raw(w as u32, h as u32, raw) { let _ = b.save(&path); }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                c2.request_repaint();
            });
            d.waiting = true;
        }
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    app.demo = Some(d);
}
