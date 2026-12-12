//! Логика приложения, перенесённая из src-tauri/src/lib.rs без изменения поведения: те же команды, но вызываются напрямую из нативного интерфейса.
#![allow(dead_code, clippy::all)]
use silo_core::{db::Db, deezer, ytmatch, echo, jamendo, lbradio, lrclib, model::*, opencat, soundcloud, youtube};
use std::collections::HashMap;
use std::{path::PathBuf, sync::Mutex};
use crate::ytdlp::SearchSource;

pub struct App {
    pub db: Mutex<Db>,
    pub music_dir: PathBuf,
}
type R<T> = Result<T, String>;
pub fn e<E: std::fmt::Display>(x: E) -> String {
    x.to_string()
}
pub fn db<'a>(s: &'a App) -> std::sync::MutexGuard<'a, Db> {
    s.db.lock().unwrap()
}
pub fn setting(s: &App, key: &str) -> R<String> {
    // режим yt-dlp: ключ API не нужен и не используется (запросы идут через yt-dlp)
    if key == "youtube_api_key" && ytdlp_mode().is_some() { return Ok("yt-dlp".into()); }
    Ok(db(s).get_setting(key).map_err(e)?.unwrap_or_default())
}

/// Режим сервиса: "api" (поиск по ключам) или "link" (только вставка ссылок). По умолчанию API, если ключи заданы.
pub fn api_on(s: &App, svc: &str, keys: &[&str]) -> bool {
    if svc == "youtube" && ytdlp_mode().is_some() { return true; }
    match setting(s, &format!("mode_{svc}")).unwrap_or_default().as_str() {
        "api" => true,
        "link" => false,
        _ => keys.iter().all(|k| !setting(s, k).unwrap_or_default().trim().is_empty()),
    }
}
/// Исполнители, которых человек попросил не рекомендовать (в нижнем регистре).
pub fn blocked_artists(s: &App) -> std::collections::HashSet<String> {
    serde_json::from_str::<Vec<String>>(&setting(s, "blocked_artists").unwrap_or_default()).unwrap_or_default().into_iter().map(|x| x.to_lowercase()).collect()
}
/// Убрать забаненные треки и заблокированных исполнителей.
pub fn drop_banned(s: &App, v: &mut Vec<Track>) {
    let r = db(s).ratings().unwrap_or_default();
    let ba = blocked_artists(s);
    let banned: std::collections::HashSet<_> = r.iter().filter(|(_, rating)| **rating == -2)
        .map(|(id, _)| track_identity(id)).collect();
    v.retain(|t| !banned.contains(track_identity(&t.id)) && !ba.iter().any(|name| same_artist(name, &t.artist)));
}
pub fn download_dir(s: &App) -> R<PathBuf> {
    let d = setting(s, "download_dir")?;
    Ok(if d.trim().is_empty() { s.music_dir.clone() } else { PathBuf::from(d) })
}

const KEYS: [&str; 16] = ["blocked_artists", "music_folder", "daily", "listenbrainz_token", "prefs", "download_dir", "jamendo_client_id", "youtube_api_key", "soundcloud_client_id", "soundcloud_client_secret", "mode_youtube", "mode_soundcloud", "google_cse_key", "google_cse_cx", "session", "search_history"];

pub fn get_setting(s: &App, key: String) -> R<String> {
    if !KEYS.contains(&key.as_str()) {
        return Err("неизвестная настройка".into());
    }
    Ok(db(s).get_setting(&key).map_err(e)?.unwrap_or_default())
}
pub fn set_setting(s: &App, key: String, value: String) -> R<()> {
    if !KEYS.contains(&key.as_str()) {
        return Err("неизвестная настройка".into());
    }
    db(&s).set_setting(&key, value.trim()).map_err(e)
}
// ---- YouTube: кэш и защита от исчерпания квоты (поиск стоит 100 из 10 000 единиц в сутки) ----
static YT_BLOCK_UNTIL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
const YT_QUOTA_MSG: &str = "YouTube: лимит запросов на сегодня исчерпан, сбрасывается в 11:00 по Москве. Пока работаю с другими источниками.";
const DAY: i64 = 86400;
pub fn now_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
/// Квота сбрасывается в полночь по тихоокеанскому времени = 08:00 UTC = 11:00 МСК.
pub fn next_quota_reset(now: i64) -> i64 {
    let t = now - now.rem_euclid(DAY) + 8 * 3600;
    if t > now { t } else { t + DAY }
}
pub fn yt_blocked() -> bool {
    if ytdlp_mode().is_some() { return false; }
    YT_BLOCK_UNTIL.load(std::sync::atomic::Ordering::Relaxed) > now_s() || YT_USED.load(std::sync::atomic::Ordering::Relaxed) >= YT_SEARCH_LIMIT
}
/// Лимит поисков YouTube в сутки (search.list стоит 100 из 10 000 единиц).
const YT_SEARCH_LIMIT: u32 = 100;
static YT_USED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Сутки квоты по тихоокеанскому времени: сброс в 08:00 UTC = 11:00 МСК.
pub fn pt_day(now: i64) -> i64 { (now - 8 * 3600).div_euclid(DAY) }
/// Поисков YouTube за текущие сутки квоты (хранится в базе, переживает перезапуск).
pub fn yt_used(s: &App) -> u32 {
    let n = db(s).cache_get(&format!("yt:used:{}", pt_day(now_s())), 2 * DAY).ok().flatten().and_then(|x| x.parse().ok()).unwrap_or(0);
    YT_USED.store(n, std::sync::atomic::Ordering::Relaxed);
    n
}
/// Отметить один потраченный поиск YouTube.
pub fn yt_note(s: &App) {
    let n = yt_used(s) + 1;
    let _ = db(s).cache_put(&format!("yt:used:{}", pt_day(now_s())), &n.to_string());
    YT_USED.store(n, std::sync::atomic::Ordering::Relaxed);
}
pub fn yt_usage(s: &App) -> (u32, u32) { (yt_used(&s), YT_SEARCH_LIMIT) }
pub fn yt_err(x: silo_core::Error) -> String {
    let m = x.to_string();
    if m.to_lowercase().contains("quota") {
        YT_BLOCK_UNTIL.store(next_quota_reset(now_s()), std::sync::atomic::Ordering::Relaxed);
        YT_QUOTA_MSG.into()
    } else { m }
}
/// Поиск видео YouTube: сперва кэш (ttl секунд), затем сеть; при исчерпанной квоте сразу понятное сообщение без запроса.
/// Треки жанра для «Эхо» почти без квоты: плейлист жанра ищется раз в 30 дней (100 ед.), его треки берутся за 1 ед. и кэшируются на 7 дней.
/// Волна: похожие исполнители + жанр (или вкус, если поиски кончились).
pub async fn yt_genre_tracks(s: &App, key: &str, text: &str, region: &str, fav: &[String]) -> R<Vec<Track>> {
    // лимит поисков берегём, а обычных запросов (10 000 в день) хватает: каналы из лайков подмешиваем всегда
    // порядок важен: сначала любимые и похожие, затем каналы из лайков, жанр и только потом популярное
    let mut v = yt_similar_tracks(s, key, fav).await;
    v.extend(yt_taste_tracks(s, key, region, false).await.unwrap_or_default());
    if v.len() < 30 { v.extend(yt_genre_core(s, key, text, region).await?); }
    Ok(v)
}
/// Как LB Radio: исполнители из лайков и дослушанного → похожие по ListenBrainz → их треки на YouTube.
/// Поиск YouTube — один на нового исполнителя, кэш 30 дней; MBID и похожие — в кэше на 30 и 7 дней.
pub async fn yt_similar_tracks(s: &App, key: &str, fav: &[String]) -> Vec<Track> {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as usize).unwrap_or(0);
    let seeds: Vec<String> = {
        let d = db(s);
        let mut v: Vec<Track> = d.rated_tracks(1).unwrap_or_default();
        v.extend(d.play_events(300).unwrap_or_default().into_iter().filter(|(_, f, _)| *f >= 0.7).map(|(t, _, _)| t));
        // любимые исполнители из знакомства и Настроек — первыми
        let mut names: Vec<String> = fav.iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
        for t in v { let a = t.artist.trim().trim_end_matches(" - Topic").to_string(); if !a.is_empty() && !names.iter().any(|x| x.eq_ignore_ascii_case(&a)) { names.push(a); } }
        names
    };
    if seeds.is_empty() { return vec![]; }
    let nfav = fav.len().min(seeds.len());
    let mut fresh = 0;
    // сами любимые исполнители: их топ на YouTube (поиск один раз на исполнителя, кэш 30 дней)
    let mut out: Vec<Track> = vec![];
    let favs: Vec<String> = seeds.iter().take(nfav.min(10)).cloned().collect();
    let got = yt_artist_batch(s, key, &favs, 4).await;
    fresh += got.1;
    for a in &favs {
        let Some(v) = got.0.get(&a.to_lowercase()) else { continue };
        // не всегда первые три из десяти: иначе волна по любимому исполнителю крутит одни и те же песни
        let rot = if v.is_empty() { 0 } else { (n / 11 + a.len()) % v.len() };
        out.extend(v.iter().cycle().skip(rot).take(3.min(v.len())).cloned());
    }
    let mut sim: Vec<String> = vec![];
    let mut mb_calls = 0;
    // для похожих: все любимые плюс два случайных исполнителя из лайков
    let picks: Vec<&String> = seeds.iter().take(nfav).chain((0..2.min(seeds.len() - nfav)).map(|k| &seeds[nfav + (n / 7 + k) % (seeds.len() - nfav)])).take(8).collect();
    for a in picks {
        let mk = format!("mb:{}", a.to_lowercase());
        let cached = db(s).cache_get(&mk, 30 * DAY).ok().flatten();
        let id = match cached {
            Some(x) => x,
            None => {
                if mb_calls > 0 { tokio::time::sleep(std::time::Duration::from_millis(1100)).await; } // MusicBrainz: не чаще 1 запроса в секунду
                mb_calls += 1;
                let x = lbradio::mbid(a).await.ok().flatten().unwrap_or_default();
                let _ = db(s).cache_put(&mk, &x);
                x
            }
        };
        if id.is_empty() { continue; }
        let lk = format!("lb:{id}");
        let hit: Option<Vec<String>> = db(s).cache_get(&lk, 7 * DAY).ok().flatten().and_then(|j| serde_json::from_str(&j).ok());
        let list = match hit { Some(v) => v, None => { let v = lbradio::similar(&id, 20).await.unwrap_or_default(); let _ = db(s).cache_put(&lk, &serde_json::to_string(&v).unwrap_or_default()); v } };
        for x in list { if !seeds.iter().any(|y| y.eq_ignore_ascii_case(&x)) && !sim.iter().any(|y| y.eq_ignore_ascii_case(&x)) { sim.push(x); } }
    }
    // похожих берём по кругу; новых (без кэша) ищем не больше 3 сверх любимых, чтобы беречь лимит поисков
    let sims: Vec<String> = (0..sim.len().min(20)).map(|k| sim[(n / 13 + k * 3) % sim.len()].clone()).collect();
    let got = yt_artist_batch(s, key, &sims, 7usize.saturating_sub(fresh)).await;
    for a in &sims {
        let Some(v) = got.0.get(&a.to_lowercase()) else { continue };
        // не всегда первые три из десяти: иначе волна по любимому исполнителю крутит одни и те же песни
        let rot = if v.is_empty() { 0 } else { (n / 11 + a.len()) % v.len() };
        out.extend(v.iter().cycle().skip(rot).take(3.min(v.len())).cloned());
    }
    out
}
/// Треки исполнителей на YouTube: из кэша (30 дней), а новых — не больше max_fresh, и все новые поиски идут одновременно
/// (через yt-dlp каждый поиск — отдельный процесс на 2–4 с; по очереди волна собиралась больше 10 с).
async fn yt_artist_batch(s: &App, key: &str, names: &[String], max_fresh: usize) -> (HashMap<String, Vec<Track>>, usize) {
    let mut out: HashMap<String, Vec<Track>> = HashMap::new();
    let mut miss: Vec<String> = vec![];
    for a in names {
        let ck = format!("yt:art:{}", a.to_lowercase());
        match db(s).cache_get(&ck, 30 * DAY).ok().flatten().and_then(|j| serde_json::from_str::<Vec<Track>>(&j).ok()) {
            Some(v) => { out.insert(a.to_lowercase(), v); }
            None => if miss.len() < max_fresh && !yt_blocked() && !miss.iter().any(|x| x.eq_ignore_ascii_case(a)) { miss.push(a.clone()); },
        }
    }
    let n = miss.len();
    let res = futures::future::join_all(miss.into_iter().map(|a| async move {
        yt_note(s);
        let v = ytw::search(key, &a, 10).await.map_err(yt_err).ok()?;
        let v = ytw::keep_music(key, v).await.unwrap_or_default();
        let _ = db(s).cache_put(&format!("yt:art:{}", a.to_lowercase()), &serde_json::to_string(&v).unwrap_or_default());
        Some((a.to_lowercase(), v))
    })).await;
    out.extend(res.into_iter().flatten());
    (out, n)
}
pub async fn yt_genre_core(s: &App, key: &str, text: &str, region: &str) -> R<Vec<Track>> {
    // лимит поисков исчерпан или плейлист не нашёлся: берём популярную музыку (1 ед., другой лимит)
    let pl = yt_search_playlists(s, key, text, 30 * DAY).await.unwrap_or_default();
    let Some(first) = pl.first() else { return yt_taste_tracks(s, key, region, false).await };
    let id = first.id.trim_start_matches("youtube:").to_string();
    let ck = format!("yt:pm:{id}");
    let hit = db(s).cache_get(&ck, 7 * DAY).map_err(e)?.and_then(|j| serde_json::from_str::<Vec<Track>>(&j).ok());
    let v = match hit {
        Some(v) => v,
        None => {
            let v = ytw::playlist_items(key, &id).await.unwrap_or_default();
            let mut v = ytw::keep_music(key, v).await.unwrap_or_default();
            youtube::cap_artist(&mut v, 3);
            let _ = db(s).cache_put(&ck, &serde_json::to_string(&v).unwrap_or_default());
            v
        }
    };
    // в плейлисте одни часовые миксы или он недоступен: берём по вкусу и популярное
    if v.len() < 5 { let mut t = yt_taste_tracks(s, key, region, false).await?; t.extend(v); return Ok(t); }
    Ok(v)
}
/// Популярная музыка на YouTube в стране языка, кэш на сутки.
pub async fn yt_chart(s: &App, key: &str, region: &str) -> R<Vec<Track>> {
    let ck = format!("yt:chart2:{region}");
    if let Some(v) = db(s).cache_get(&ck, DAY).map_err(e)?.and_then(|j| serde_json::from_str::<Vec<Track>>(&j).ok()) { return Ok(v); }
    let mut v = ytw::music_chart(key, region).await.map_err(e)?;
    v.retain(|t| (60..=720).contains(&t.duration));
    let _ = db(s).cache_put(&ck, &serde_json::to_string(&v).unwrap_or_default());
    Ok(v)
}
/// Без лимита поисков, по вкусу: свежие треки с каналов, которые человек лайкал или дослушивал (по 1 ед.), плюс популярное в стране языка.
pub async fn yt_taste_tracks(s: &App, key: &str, region: &str, with_chart: bool) -> R<Vec<Track>> {
    let ids: Vec<String> = {
        let d = db(s);
        let mut v: Vec<Track> = d.rated_tracks(1).map_err(e)?;
        v.extend(d.play_events(300).map_err(e)?.into_iter().filter(|(_, f, _)| *f >= 0.7).map(|(t, _, _)| t));
        let mut ids: Vec<String> = vec![];
        for t in v { if let Some(id) = t.id.strip_prefix("youtube:") { if !ids.iter().any(|x| x == id) && ids.len() < 50 { ids.push(id.to_string()); } } }
        ids
    };
    let mut out: Vec<Track> = vec![];
    if !ids.is_empty() {
        let ck = format!("yt:ch:{}", ids.join(","));
        let hit: Option<Vec<String>> = db(s).cache_get(&ck, 7 * DAY).map_err(e)?.and_then(|j| serde_json::from_str(&j).ok());
        let chans: Vec<String> = match hit {
            Some(c) => c,
            None => { let c = ytw::channels_of(key, &ids).await.map_err(e)?; let _ = db(s).cache_put(&ck, &serde_json::to_string(&c).unwrap_or_default()); c }
        };
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as usize).unwrap_or(0);
        let mut picked: Vec<Track> = vec![];
        for k in 0..chans.len().min(25) {
            let c = &chans[(n + k) % chans.len()];
            let Some(rest) = c.strip_prefix("UC") else { continue };
            let pl = format!("UU{rest}");
            let pk = format!("yt:pm:{pl}");
            let hit = db(s).cache_get(&pk, 7 * DAY).map_err(e)?.and_then(|j| serde_json::from_str::<Vec<Track>>(&j).ok());
            let items = match hit {
                Some(v) => v,
                // только музыка: проверка категории и длины, результат в кэше на 7 дней
                None => match ytw::playlist_items(key, &pl).await {
                    Ok(v) => { let m = ytw::keep_music(key, v).await.unwrap_or_default(); let _ = db(s).cache_put(&pk, &serde_json::to_string(&m).unwrap_or_default()); m }
                    Err(_) => vec![],
                },
            };
            picked.extend(items.into_iter().take(10));
        }
        youtube::cap_artist(&mut picked, 3);
        out.extend(picked);
    }
    // популярное — только если по вкусу набралось мало
    if with_chart { if let Ok(mut v) = yt_chart(s, key, region).await { youtube::cap_artist(&mut v, 2); out.extend(v); } }
    Ok(out)
}
pub async fn yt_search(s: &App, key: &str, q: &str, limit: u32, ttl: i64) -> R<Vec<Track>> {
    let ck = format!("yt:s:{limit}:{}", q.trim().to_lowercase());
    let hit = db(s).cache_get(&ck, ttl).map_err(e)?;
    if let Some(v) = hit.and_then(|j| serde_json::from_str::<Vec<Track>>(&j).ok()) { return Ok(v); }
    if yt_blocked() { return Err(YT_QUOTA_MSG.into()); }
    yt_note(s);
    let v = ytw::search(key, q, limit).await.map_err(yt_err)?;
    let _ = db(s).cache_put(&ck, &serde_json::to_string(&v).unwrap_or_default());
    Ok(v)
}
pub async fn yt_search_playlists(s: &App, key: &str, q: &str, ttl: i64) -> R<Vec<PlaylistRef>> {
    let ck = format!("yt:p:{}", q.trim().to_lowercase());
    let hit = db(s).cache_get(&ck, ttl).map_err(e)?;
    if let Some(v) = hit.and_then(|j| serde_json::from_str::<Vec<PlaylistRef>>(&j).ok()) { return Ok(v); }
    if yt_blocked() { return Err(YT_QUOTA_MSG.into()); }
    yt_note(s);
    let v = ytw::search_playlists(key, q).await.map_err(yt_err)?;
    let _ = db(s).cache_put(&ck, &serde_json::to_string(&v).unwrap_or_default());
    Ok(v)
}

/// Открыть https-ссылку в системном браузере (только для справки о получении ключей).
pub fn open_url(url: String) -> R<()> {
    const OK: [&str; 5] = ["https://devportal.jamendo.com", "https://console.cloud.google.com", "https://developers.google.com", "https://soundcloud.com", "https://developers.soundcloud.com"];
    if !OK.iter().any(|p| url == *p || url.starts_with(&format!("{p}/"))) {
        return Err("ссылка не разрешена".into());
    }
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&url).spawn();
    r.map(|_| ()).map_err(|x| x.to_string())
}
/// Обзор Jamendo по жанрам/языку.
pub async fn search_tracks(s: &App, params: SearchParams) -> R<Vec<Track>> {
    let id = setting(&s, "jamendo_client_id")?;
    let v = jamendo::search(&id, &params).await.map_err(e)?;
    db(&s).note_seen(&v).map_err(e)?;
    Ok(v)
}
/// Поиск ссылок YouTube и SoundCloud через официальный Google Custom Search JSON API (режим «по ссылке»).
pub async fn cse_search(key: &str, cx: &str, q: &str, yt: bool, sc: bool) -> R<Vec<Track>> {
    let sites = [(yt, "site:youtube.com"), (sc, "site:soundcloud.com")].iter().filter(|x| x.0).map(|x| x.1).collect::<Vec<_>>().join(" OR ");
    let query = format!("{q} ({sites})");
    let r = silo_core::http().get("https://www.googleapis.com/customsearch/v1")
        .query(&[("key", key), ("cx", cx), ("q", query.as_str()), ("num", "10")]).send().await.map_err(e)?;
    let ok = r.status().is_success();
    let v: serde_json::Value = r.json().await.map_err(e)?;
    if !ok { return Err(format!("Google Custom Search: {}", v["error"]["message"].as_str().unwrap_or("ошибка"))); }
    let mut out = vec![];
    for it in v["items"].as_array().cloned().unwrap_or_default() {
        let link = it["link"].as_str().unwrap_or("").to_string();
        let raw = it["title"].as_str().unwrap_or("").to_string();
        let img = it["pagemap"]["cse_thumbnail"][0]["src"].as_str().unwrap_or("").to_string();
        let mut name = raw.trim_end_matches(" - YouTube").split(" | ").next().unwrap_or("").to_string();
        let (id, source, url, mut artist) = if let Some(vid) = link.split(['?', '&']).find_map(|p| p.strip_prefix("v=")).filter(|_| link.contains("youtube.com/watch")) {
            (format!("youtube:{vid}"), "youtube", format!("https://www.youtube.com/watch?v={vid}"), String::new())
        } else if let Some(path) = link.strip_prefix("https://soundcloud.com/").or_else(|| link.strip_prefix("https://m.soundcloud.com/")) {
            let segs: Vec<&str> = path.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').split('/').collect();
            let track = segs.len() == 2 && !["sets", "tracks", "albums", "likes", "reposts", "followers", "following", "popular-tracks", "spotlight"].contains(&segs[1]);
            if !(track || (segs.len() == 3 && segs[1] == "sets")) { continue; }
            (format!("soundcloud:link:{}", segs.join("/")), "soundcloud", format!("https://soundcloud.com/{}", segs.join("/")), segs[0].to_string())
        } else { continue };
        // «Stream Song by Artist» → название и исполнитель
        if let Some(x) = name.strip_prefix("Stream ") { name = x.to_string(); }
        if let Some((n, a)) = name.rsplit_once(" by ").map(|(n, a)| (n.to_string(), a.to_string())) { if source == "soundcloud" { name = n; artist = a; } }
        if source == "youtube" { if let Some((a, n)) = name.split_once(" - ").map(|(a, n)| (a.to_string(), n.to_string())) { artist = a; name = n; } }
        out.push(Track { id, source: source.into(), kind: "music".into(), url: url.clone(), name, artist, album: String::new(), image: img,
            audio: String::new(), download_url: String::new(), download_allowed: false, duration: 0, tags: vec![], license_url: url, pop: 0.0 });
    }
    Ok(out)
}
/// Единый поиск: local, jamendo, youtube, soundcloud. Ошибка одного источника не мешает остальным.
pub async fn search_all(s: &App, params: SearchParams) -> R<SearchAll> {
    let q = params.query.clone().unwrap_or_default();
    let want = |n: &str| params.sources.is_empty() || params.sources.iter().any(|x| x == n);
    let mut out = SearchAll::default();
    if want("local") {
        out.tracks.extend(db(&s).search_downloads(&q).map_err(e)?);
    }
    if want("jamendo") && !setting(&s, "jamendo_client_id")?.trim().is_empty() {
        match jamendo::search(&setting(&s, "jamendo_client_id")?, &params).await {
            Ok(v) => out.tracks.extend(v),
            Err(x) => out.errors.push(format!("Jamendo: {x}")),
        }
    }
    // текстовый поиск — только YouTube (в режиме yt-dlp через yt-dlp: без ключа API и квоты); Deezer в нативной версии не используется
    if want("youtube") && !q.trim().is_empty() && api_on(&s, "youtube", &["youtube_api_key"]) {
        let key = setting(&s, "youtube_api_key")?;
        match yt_search(&s, &key, &q, 15, 30 * DAY).await { Ok(v) => out.tracks.extend(v), Err(x) => out.errors.push(x) }
    }
    if want("soundcloud") && !q.trim().is_empty() && api_on(&s, "soundcloud", &["soundcloud_client_id", "soundcloud_client_secret"]) {
        let (id, sec) = (setting(&s, "soundcloud_client_id")?, setting(&s, "soundcloud_client_secret")?);
        match soundcloud::search(&id, &sec, &q, 15).await {
            Ok(v) => out.tracks.extend(v),
            Err(x) => out.errors.push(x.to_string()),
        }
    }
    // режим «по ссылке» + ключ Google Custom Search: ищем ссылки YouTube/SoundCloud по названию
    let yt_link = want("youtube") && !api_on(&s, "youtube", &["youtube_api_key"]);
    let sc_link = want("soundcloud") && !api_on(&s, "soundcloud", &["soundcloud_client_id", "soundcloud_client_secret"]);
    let (gk, gcx) = (setting(&s, "google_cse_key")?, setting(&s, "google_cse_cx")?);
    if (yt_link || sc_link) && !q.trim().is_empty() && !gk.trim().is_empty() && !gcx.trim().is_empty() {
        match cse_search(gk.trim(), gcx.trim(), q.trim(), yt_link, sc_link).await { Ok(v) => out.tracks.extend(v), Err(x) => out.errors.push(x) }
    }
    let qq = if q.trim().is_empty() { params.tags.join(" ") } else { q.clone() };
    if params.sources.iter().any(|x| x == "ccmixter") && !qq.trim().is_empty() {
        match opencat::ccmixter(&qq, 10).await { Ok(v) => out.tracks.extend(v), Err(x) => out.errors.push(format!("ccMixter: {x}")) }
    }
    if params.sources.iter().any(|x| x == "archive") && !qq.trim().is_empty() {
        match opencat::archive(&qq, 6).await { Ok(v) => out.tracks.extend(v), Err(x) => out.errors.push(format!("Internet Archive: {x}")) }
    }
    drop_banned(&s, &mut out.tracks);
    // строгий язык: по умолчанию включён; отбрасываем треки других языков из всех источников
    if let Some(l) = params.lang.as_deref().filter(|l| !l.is_empty()) {
        if params.lang_strict != Some(false) { silo_core::langfilter::retain(&mut out.tracks, l); }
    }
    Ok(out)
}
/// Поиск Deezer с кэшем на сутки: подсказки и повторные запросы не упираются в лимит 50 запросов за 5 с.
pub async fn deezer_search(s: &App, q: &str, limit: u32) -> R<Vec<Track>> {
    let ck = format!("dz:{limit}:{}", q.trim().to_lowercase());
    if let Some(v) = db(s).cache_get(&ck, DAY).map_err(e)?.and_then(|j| serde_json::from_str::<Vec<Track>>(&j).ok()) { return Ok(v); }
    let v = deezer::search(q, limit).await.map_err(|x| format!("Deezer: {}", x.to_string().trim_start_matches("Deezer: ")))?;
    let _ = db(s).cache_put(&ck, &serde_json::to_string(&v).unwrap_or_default());
    Ok(v)
}
async fn search_with_ytdlp(s: &App, exe: String, q: &str, source: SearchSource, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) -> R<Vec<Track>> {
    use std::sync::atomic::Ordering::Relaxed;
    let kind = match source { SearchSource::Music => "songs", SearchSource::Videos => "videos" };
    let ck = format!("yt:dlp:{kind}:{}", q.to_lowercase());
    if let Some(v) = db(s).cache_get(&ck, 900).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()) {
        return Ok(v);
    }
    let query = q.to_string();
    let cancel_process = cancel.clone();
    let started = std::time::Instant::now();
    let result = tokio::task::spawn_blocking(move || crate::ytdlp::search(&exe, &query, 20, source, &cancel_process))
        .await.map_err(e)?;
    if cancel.load(Relaxed) { return result; }
    match result {
        Ok(v) if !v.is_empty() => {
            crate::app::diag(&format!("поиск yt-dlp: {} результатов за {:.1} с", v.len(), started.elapsed().as_secs_f64()));
            if let Ok(json) = serde_json::to_string(&v) { let _ = db(s).cache_put(&ck, &json); }
            Ok(v)
        }
        other => {
            if let Err(error) = &other { crate::app::diag(&format!("поиск yt-dlp: {error}")); }
            other
        }
    }
}

fn search_rank(q: &str, track: &Track) -> u8 {
    let artist = echo::artist_key(&track.artist);
    let title = track.name.to_lowercase();
    if artist == q || title == q { return 0; }
    let text = format!("{artist} {title}");
    if text.contains(q) { 1 } else if silo_core::db::search_text_matches(q, &text) { 2 } else { 3 }
}

pub async fn search_music_online(s: &App, exe: Option<String>, q: &str, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) -> R<Vec<Track>> {
    use std::sync::atomic::Ordering::Relaxed;
    let q = q.trim().to_lowercase();
    let mut tracks: Vec<Track> = Vec::new();
    let mut ids = std::collections::HashSet::new();
    let mut error = None;
    // Даже бессмысленный запрос может вернуть полную страницу нерелевантных треков.
    let alternate = silo_core::db::alternate_keyboard_layout(&q);
    let latin = silo_core::db::transliterate(&q);
    let queries = [(Some(&q), SearchSource::Music), (Some(&q), SearchSource::Videos),
        (alternate.as_ref(), SearchSource::Videos), ((latin != q && !latin.is_empty()).then_some(&latin), SearchSource::Videos)];
    for (i, (query, source)) in queries.into_iter().enumerate() {
        let Some(query) = query else { continue };
        if cancel.load(Relaxed) { break; }
        let relevant = tracks.iter().filter(|t| search_rank(&q, t) < 3).count();
        if relevant > 0 && (i >= 2 || tracks.len() >= 5) { break; }
        match search_youtube_online(s, exe.clone(), query, source, cancel.clone()).await {
            Ok(mut batch) => {
                if cancel.load(Relaxed) { break; }
                batch.retain(|t| ids.insert(t.id.clone()));
                if i == 0 { fill_youtube_artists(s, &mut batch).await; }
                tracks.extend(batch);
            }
            Err(e) => { error = Some(e); if i > 0 { break; } }
        }
    }
    if tracks.is_empty() { if let Some(e) = error { return Err(e); } }
    tracks.sort_by_cached_key(|t| search_rank(&q, t));
    tracks.truncate(40);
    Ok(tracks)
}

async fn search_youtube_online(s: &App, exe: Option<String>, q: &str, source: SearchSource, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) -> R<Vec<Track>> {
    if let Some(exe) = exe.filter(|exe| !exe.is_empty()) {
        return search_with_ytdlp(s, exe, q, source, cancel).await;
    }
    let key = setting(s, "youtube_api_key").unwrap_or_default();
    if !key.trim().is_empty() && ytdlp_mode().is_none() {
        return yt_search(s, key.trim(), q, 20, 30 * 86400).await;
    }
    let path = loop {
        if let Some(path) = crate::ytdlp::find("") { break path; }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("Поиск отменён".into()); }
        if !crate::ytdlp::download_state().0 { return Err("Не удалось подготовить поиск YouTube".into()); }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    search_with_ytdlp(s, path.to_string_lossy().into_owned(), q, source, cancel).await
}

async fn echo_youtube_tracks(s: &App, mode: Option<String>, key: &str, text: &str, source: SearchSource, fav: &[String]) -> R<Vec<Track>> {
    match mode {
        Some(exe) => {
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let result = search_youtube_online(s, Some(exe), text, source, cancel).await;
            let mut tracks = match result {
                Ok(tracks) if !tracks.is_empty() => tracks,
                result => {
                    let fallback = tokio::time::timeout(
                        std::time::Duration::from_secs(5), ytmatch::free_search(text, FREE_START.load(std::sync::atomic::Ordering::Relaxed)),
                    ).await.ok().flatten();
                    match fallback {
                        Some((index, tracks)) if !tracks.is_empty() => {
                            FREE_START.store(index, std::sync::atomic::Ordering::Relaxed);
                            tracks.into_iter().map(|t| crate::ytdlp::yt_track(&t.vid, &t.title, &t.channel, t.duration)).collect()
                        }
                        _ => result?,
                    }
                }
            };
            tracks.retain(|t| t.duration <= 1800);
            Ok(tracks)
        }
        None => yt_genre_tracks(s, key, text, "", fav).await,
    }
}
fn echo_music_candidate(t: &Track) -> bool {
    let title = t.name.to_lowercase();
    let non_music = ["full album", "полный альбом", "full concert", "полный концерт", "reaction to", "реакция на", "interview with", "интервью с", "podcast", "подкаст", "documentary", "документальный фильм", "tutorial", "урок игры"];
    !non_music.iter().any(|phrase| title.contains(phrase))
}

fn echo_event_tags(t: &Track) -> Vec<String> {
    // У старых YouTube-треков из волны теги были скопированы из поискового запроса.
    if t.source == "youtube" || track_identity(&t.id).starts_with("youtube:") { vec![] } else { t.tags.clone() }
}

pub async fn fill_youtube_artists(s: &App, tracks: &mut [Track]) {
    use futures::StreamExt;
    let missing = tracks.iter_mut().filter_map(|track| {
        if !track.artist.trim().is_empty() { return None; }
        let vid = track_identity(&track.id).strip_prefix("youtube:")?;
        if vid.len() != 11 || !vid.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') { return None; }
        let key = format!("yt:credit:{vid}");
        if let Some(known) = db(s).cache_get(&key, 30 * DAY).ok().flatten() {
            track.artist = known;
            return None;
        }
        let page = format!("https://www.youtube.com/watch?v={vid}");
        Some((track, key, page))
    }).take(24);
    futures::stream::iter(missing).for_each_concurrent(8, |(track, key, page)| async move {
        if let Ok(Ok(metadata)) = tokio::time::timeout(std::time::Duration::from_secs(2), link_track(page)).await {
            if !metadata.artist.trim().is_empty() {
                track.artist = metadata.artist;
                let _ = db(s).cache_put(&key, &track.artist);
            }
        }
    }).await;
}
static FREE_START: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Трек Deezer → видео YouTube при нажатии play. Порядок: кэш в базе → YouTube Data API (1 поиск) → Piped/Invidious.
/// Метаданные (название, исполнитель, обложка, длительность) остаются от Deezer. Не нашлось — играет 30-секундное превью.
pub async fn resolve_track(s: &App, track: Track) -> R<Track> {
    if track.source != "deezer" { return Ok(track); }
    let as_yt = |vid: &str| { let mut t = track.clone(); t.id = format!("youtube:{vid}"); t.source = "youtube".into(); t.url = format!("https://www.youtube.com/watch?v={vid}"); t.audio = String::new(); t };
    let hit = db(&s).yt_match_get(&track.id).map_err(e)?;
    if let Some(vid) = hit { return Ok(as_yt(&vid)); }
    let q = ytmatch::query(&track);
    let key = setting(&s, "youtube_api_key")?;
    yt_used(&s);
    if !key.trim().is_empty() && api_on(&s, "youtube", &["youtube_api_key"]) && !yt_blocked() {
        yt_note(&s);
        match ytw::search(&key, &q, 10).await {
            Ok(v) => if let Some(c) = ytmatch::best(&track, &ytmatch::from_tracks(&v)) {
                let _ = db(&s).yt_match_put(&track.id, &c.vid, "api");
                return Ok(as_yt(&c.vid));
            },
            Err(x) => { let _ = yt_err(x); }
        }
    }
    // квота кончилась, ключа нет или ничего похожего: бесплатный запасной путь
    if let Some((i, v)) = ytmatch::free_search(&q, FREE_START.load(std::sync::atomic::Ordering::Relaxed)).await {
        FREE_START.store(i, std::sync::atomic::Ordering::Relaxed);
        if let Some(c) = ytmatch::best(&track, &v) {
            let _ = db(&s).yt_match_put(&track.id, &c.vid, "free");
            return Ok(as_yt(&c.vid));
        }
    }
    let mut t = track;
    t.kind = "preview".into();
    Ok(t)
}
/// Ссылка на публичный плейлист (YouTube, SoundCloud, Jamendo) → id для open_playlist.
pub async fn resolve_playlist(s: &App, url: String) -> R<String> {
    let u = url.trim();
    let rest = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")).ok_or("нужна ссылка, начинающаяся с https://")?;
    let host = rest.split('/').next().unwrap_or("").trim_start_matches("www.").trim_start_matches("m.");
    if host == "youtube.com" || host == "music.youtube.com" || host == "youtu.be" {
        let list = u.split(['?', '&']).find_map(|p| p.strip_prefix("list=")).ok_or("в ссылке YouTube нет плейлиста (list=…)")?;
        return Ok(format!("youtube:{list}"));
    }
    if host == "soundcloud.com" {
        let (i, sec) = (setting(&s, "soundcloud_client_id")?, setting(&s, "soundcloud_client_secret")?);
        let id = soundcloud::resolve_playlist_id(&i, &sec, u).await.map_err(e)?;
        return Ok(format!("soundcloud:{id}"));
    }
    if host == "jamendo.com" {
        let id = rest.split('/').skip_while(|p| *p != "playlist").nth(1).filter(|p| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty()).ok_or("не нашёл номер плейлиста Jamendo в ссылке")?;
        return Ok(format!("jamendo:{id}"));
    }
    Err("поддерживаются ссылки YouTube, SoundCloud и Jamendo".into())
}
/// Поиск готовых плейлистов: Jamendo, YouTube, SoundCloud.
pub async fn search_playlists(s: &App, query: String, sources: Vec<String>) -> R<PlaylistHits> {
    let want = |n: &str| sources.is_empty() || sources.iter().any(|x| x == n);
    let mut out = PlaylistHits::default();
    fn push(out: &mut PlaylistHits, r: silo_core::Result<Vec<PlaylistRef>>) {
        match r {
            Ok(v) => out.playlists.extend(v),
            Err(x) => out.errors.push(x.to_string()),
        }
    }
    if want("jamendo") {
        push(&mut out, jamendo::search_playlists(&setting(&s, "jamendo_client_id")?, &query).await);
    }
    if want("youtube") {
        let key = setting(&s, "youtube_api_key")?;
        match yt_search_playlists(&s, &key, &query, 30 * DAY).await {
            Ok(v) => out.playlists.extend(v),
            Err(x) => out.errors.push(x),
        }
    }
    if want("soundcloud") {
        let (id, sec) = (setting(&s, "soundcloud_client_id")?, setting(&s, "soundcloud_client_secret")?);
        push(&mut out, soundcloud::search_playlists(&id, &sec, &query).await);
    }
    Ok(out)
}
/// Ссылка SoundCloud (трек или плейлист) без ключей API: название и обложка из oEmbed, играет встроенный плеер.
pub async fn link_track(url: String) -> R<Track> {
    let u = url.trim().split('?').next().unwrap_or("").trim_end_matches('/').to_string();
    let rest = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")).ok_or("нужна ссылка, начинающаяся с https://")?;
    let host = rest.split('/').next().unwrap_or("").trim_start_matches("www.").trim_start_matches("m.");
    if ["youtube.com", "music.youtube.com", "youtu.be"].contains(&host) {
        let full = url.trim();
        let vid = full.split(['?', '&']).find_map(|p| p.strip_prefix("v=")).map(String::from)
            .or_else(|| (host == "youtu.be").then(|| rest.split('/').nth(1).unwrap_or("").to_string()))
            .or_else(|| rest.split("/shorts/").nth(1).map(|x| x.split('/').next().unwrap_or("").to_string()))
            .filter(|v| !v.is_empty()).ok_or("в ссылке YouTube нет видео")?;
        let page = format!("https://www.youtube.com/watch?v={vid}");
        let v: serde_json::Value = silo_core::http().get("https://www.youtube.com/oembed").query(&[("format", "json"), ("url", page.as_str())])
            .send().await.map_err(e)?.json().await.map_err(|_| "YouTube не отдаёт это видео (закрыто или удалено)".to_string())?;
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        return Ok(Track {
            id: format!("youtube:{vid}"), source: "youtube".into(), kind: "music".into(), url: page.clone(), name: s("title"),
            artist: crate::ytdlp::video_artist(&s("title"), &s("author_name")).into(),
            album: String::new(), image: s("thumbnail_url"), audio: String::new(), download_url: String::new(), download_allowed: false,
            duration: 0, tags: vec![], license_url: page, pop: 0.0,
        });
    }
    if host != "soundcloud.com" && host != "on.soundcloud.com" { return Err("поддерживаются ссылки YouTube и SoundCloud".into()); }
    let r = silo_core::http().get("https://soundcloud.com/oembed").query(&[("format", "json"), ("url", u.as_str())]).send().await.map_err(e)?;
    if !r.status().is_success() { return Err("SoundCloud не нашёл трек по этой ссылке (он удалён или закрыт)".into()); }
    let v: serde_json::Value = r.json().await.map_err(e)?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let (title, artist) = (s("title"), s("author_name"));
    let name = title.strip_suffix(&format!(" by {artist}")).unwrap_or(&title).to_string();
    // короткая ссылка on.soundcloud.com: настоящий адрес берём из html виджета
    let real = s("html").split("url=").nth(1).and_then(|x| x.split('&').next()).map(|x| x.replace("%3A", ":").replace("%2F", "/"))
        .filter(|x| x.starts_with("https://api.soundcloud.com/")).unwrap_or(u.clone());
    Ok(Track {
        id: format!("soundcloud:link:{}", rest.trim_start_matches(host).trim_start_matches('/')),
        source: "soundcloud".into(), kind: "music".into(), url: real, name, artist, album: String::new(),
        image: s("thumbnail_url"), audio: String::new(), download_url: String::new(), download_allowed: false,
        duration: 0, tags: vec![], license_url: u, pop: 0.0,
    })
}
/// Топ-треки исполнителя на YouTube для переноса плейлистов: общий кэш с волной (30 дней), поиск — один на исполнителя.
/// Возвращает треки и признак, был ли потрачен поиск.
pub async fn artist_tracks(s: &App, artist: String) -> R<(Vec<Track>, bool)> {
    let a = artist.trim().to_string();
    if a.is_empty() { return Ok((vec![], false)); }
    let ck = format!("yt:art:{}", a.to_lowercase());
    let hit: Option<Vec<Track>> = db(&s).cache_get(&ck, 30 * DAY).map_err(e)?.and_then(|j| serde_json::from_str(&j).ok());
    if let Some(v) = hit { return Ok((v, false)); }
    let key = setting(&s, "youtube_api_key")?;
    if key.trim().is_empty() || yt_blocked() { return Ok((vec![], false)); }
    yt_note(&s);
    let v = ytw::search(&key, &a, 10).await.map_err(yt_err)?;
    let v = ytw::keep_music(&key, v).await.unwrap_or_default();
    let _ = db(&s).cache_put(&ck, &serde_json::to_string(&v).unwrap_or_default());
    Ok((v, true))
}
pub fn same_artist(a: &str, b: &str) -> bool {
    let (a, b) = (echo::artist_key(a), echo::artist_key(b));
    if a.is_empty() || b.is_empty() { return false; }
    a == b || (a.is_ascii() != b.is_ascii() && silo_core::db::transliterate(&a) == silo_core::db::transliterate(&b))
}

pub async fn group_tracks(s: &App, artist: &str) -> R<Vec<Track>> {
    let artist = echo::artist_name(artist);
    if artist.is_empty() { return Ok(vec![]); }
    let query = format!("{artist} songs");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (songs, videos) = tokio::join!(
        search_youtube_online(s, ytdlp_mode(), artist, SearchSource::Music, cancel.clone()),
        search_youtube_online(s, ytdlp_mode(), &query, SearchSource::Videos, cancel.clone())
    );
    let mut tracks = songs.unwrap_or_default();
    let videos = videos.unwrap_or_default();
    for t in tracks.iter_mut().filter(|t| t.artist.is_empty()) {
        if let Some(v) = videos.iter().find(|v| v.id == t.id) { t.artist.clone_from(&v.artist); }
    }
    fill_youtube_artists(s, &mut tracks).await;
    tracks.extend(videos);
    let mut seen = std::collections::HashSet::new();
    tracks.retain(|t| same_artist(&t.artist, artist) && t.duration <= 1800 && echo_music_candidate(t)
        && seen.insert(track_identity(&t.id).to_owned()));
    drop_banned(s, &mut tracks);
    Ok(tracks)
}
/// Текст песни (LRCLIB). Для YouTube название часто «Исполнитель - Песня (Official Video)»: чистим.
pub async fn lyrics(artist: String, title: String, duration: u32) -> R<(String, String)> {
    let mut a = artist.trim_end_matches(" - Topic").trim().to_string();
    let mut t = title.clone();
    for cut in ["(", "[", "|", " ft.", " feat."] { if let Some(i) = t.find(cut) { if i > 0 { t.truncate(i); } } }
    if let Some((x, y)) = t.split_once(" - ") { a = x.trim().to_string(); t = y.to_string(); }
    lrclib::lyrics(&a, t.trim(), duration).await.map_err(e)
}
pub fn rename_playlist(s: &App, id: i64, name: String) -> R<()> { db(&s).rename_playlist(id, name.trim()).map_err(e) }
/// Итоги: топ исполнителей и треков и часы прослушивания (за 30 дней и за всё время).
pub fn stats(s: &App) -> R<serde_json::Value> {
    let ev = db(&s).play_events(100000).map_err(e)?;
    let mut out = serde_json::Map::new();
    for (key, max_age) in [("month", 30 * DAY), ("all", i64::MAX)] {
        let mut secs = 0f64;
        let mut arts: HashMap<String, u32> = HashMap::new();
        let mut trs: HashMap<String, (Track, u32)> = HashMap::new();
        for (t, f, age) in ev.iter().filter(|(_, _, a)| *a <= max_age) {
            secs += t.duration as f64 * f.clamp(0.0, 1.0);
            if *f >= 0.5 {
                *arts.entry(t.artist.trim_end_matches(" - Topic").to_string()).or_default() += 1;
                trs.entry(t.id.clone()).or_insert((t.clone(), 0)).1 += 1;
                let _ = age;
            }
        }
        let mut a: Vec<_> = arts.into_iter().filter(|(k, _)| !k.is_empty()).collect(); a.sort_by(|x, y| y.1.cmp(&x.1)); a.truncate(10);
        let mut t: Vec<_> = trs.into_values().collect(); t.sort_by(|x, y| y.1.cmp(&x.1)); t.truncate(10);
        out.insert(key.into(), serde_json::json!({ "hours": (secs / 360.0).round() / 10.0, "artists": a, "tracks": t.into_iter().map(|(t, n)| serde_json::json!({ "track": t, "plays": n })).collect::<Vec<_>>() }));
    }
    Ok(serde_json::Value::Object(out))
}
/// Скробблинг в ListenBrainz: только если человек сам вписал свой токен.
pub async fn scrobble(s: &App, track: Track) -> R<()> {
    let token = setting(&s, "listenbrainz_token")?;
    if token.trim().is_empty() { return Ok(()); }
    let body = serde_json::json!({ "listen_type": "single", "payload": [{ "listened_at": now_s(),
        "track_metadata": { "artist_name": track.artist.trim_end_matches(" - Topic"), "track_name": track.name, "additional_info": { "origin_url": track.url, "media_player": "Silo Player" } } }] });
    let r = silo_core::http().post("https://api.listenbrainz.org/1/submit-listens").header("Authorization", format!("Token {}", token.trim())).json(&body).send().await.map_err(e)?;
    if r.status().is_success() { Ok(()) } else { Err(format!("ListenBrainz: {}", r.status())) }
}
/// Порядок трека в плейлисте (перетаскивание).
pub fn reorder_playlist(s: &App, id: i64, from: usize, to: usize) -> R<()> { db(&s).reorder_playlist(id, from, to).map_err(e) }
/// Своя музыкальная папка: mp3/flac/ogg/m4a/wav с тегами (lofty) попадают в библиотеку («Скачано»), поиск и «Эхо».
pub async fn scan_folder(s: &App, path: String) -> R<usize> {
    let root = PathBuf::from(path.trim());
    if !root.is_dir() { return Err("папка не найдена".into()); }
    db(&s).set_setting("music_folder", &root.to_string_lossy()).map_err(e)?;
    let files = tokio::task::spawn_blocking(move || {
        use lofty::prelude::*;
        let mut out = vec![];
        let mut stack = vec![root];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for en in rd.flatten() {
                let p = en.path();
                if p.is_dir() { stack.push(p); continue; }
                let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
                if !["mp3", "flac", "ogg", "opus", "m4a", "wav", "aac"].contains(&ext.as_str()) { continue; }
                let stem = p.file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string();
                let (mut name, mut artist, mut album, mut genre, mut dur) = (stem.clone(), String::new(), String::new(), String::new(), 0u32);
                if let Some((a, b)) = stem.split_once(" - ") { artist = a.trim().into(); name = b.trim().into(); }
                if let Ok(tf) = lofty::read_from_path(&p) {
                    dur = tf.properties().duration().as_secs() as u32;
                    if let Some(t) = tf.primary_tag().or_else(|| tf.first_tag()) {
                        if let Some(x) = t.title() { name = x.to_string(); }
                        if let Some(x) = t.artist() { artist = x.to_string(); }
                        if let Some(x) = t.album() { album = x.to_string(); }
                        if let Some(x) = t.genre() { genre = x.to_lowercase(); }
                    }
                }
                let ps = p.to_string_lossy().to_string();
                out.push(Track { id: format!("local:file:{ps}"), source: "local".into(), kind: "music".into(), url: String::new(), name, artist, album,
                    image: String::new(), audio: ps, download_url: String::new(), download_allowed: false, duration: dur,
                    tags: if genre.is_empty() { vec![] } else { vec![genre] }, license_url: String::new(), pop: 0.0 });
            }
        }
        out
    }).await.map_err(e)?;
    let d = db(&s);
    for t in &files { d.save_download(t, &t.audio).map_err(e)?; }
    Ok(files.len())
}
/// Открыть подборку: id вида "youtube:PL…", "soundcloud:123", "jamendo:45".
pub async fn open_playlist(s: &App, id: String, lang: Option<String>) -> R<Vec<Track>> {
    let (src, raw) = id.split_once(':').ok_or("плохой id")?;
    let mut v = match src {
        "jamendo" => jamendo::playlist_tracks(&setting(&s, "jamendo_client_id")?, raw).await,
        "youtube" => ytw::playlist_items(&setting(&s, "youtube_api_key")?, raw).await.map_err(|x| silo_core::Error::Msg(yt_err(x))),
        "soundcloud" => {
            let (i, sec) = (setting(&s, "soundcloud_client_id")?, setting(&s, "soundcloud_client_secret")?);
            soundcloud::playlist_tracks(&i, &sec, raw).await
        }
        _ => Err("неизвестный источник".into()),
    }
    .map_err(e)?;
    if let Some(l) = lang.as_deref().filter(|l| !l.is_empty()) { silo_core::langfilter::retain(&mut v, l); }
    Ok(v)
}
pub fn save_playlist(s: &App, name: String, tracks: Vec<Track>) -> R<i64> {
    db(&s).save_playlist(&name, &tracks).map_err(e)
}
pub fn history(s: &App) -> R<Vec<Track>> {
    db(&s).history(200).map_err(e)
}
pub fn clear_history(s: &App) -> R<()> {
    db(&s).clear_history().map_err(e)
}
/// Размер папки загрузок в байтах и сама папка.
pub fn downloads_info(s: &App) -> R<(u64, String)> {
    let dir = download_dir(&s)?;
    let size = std::fs::read_dir(&dir).map(|d| d.flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
    Ok((size, dir.to_string_lossy().into()))
}

pub fn rate_track(s: &App, track: Track, value: i32) -> R<()> {
    // -2 = бан трека (раньше ошибочно обрезался до -1 и становился дизлайком)
    db(&s).set_rating(&track, value.clamp(-2, 1)).map_err(e)
}
pub fn liked_tracks(s: &App) -> R<Vec<Track>> {
    db(&s).rated_tracks(1).map_err(e)
}

pub struct EchoArtist {
    pub seed: echo::SeedArtist,
    pub cover: String,
}

pub fn echo_artists(s: &App, favorites: &[echo::SeedArtist]) -> R<Vec<EchoArtist>> {
    let blocked = blocked_artists(s);
    let (liked, plays, ratings) = {
        let d = db(s);
        (d.rated_tracks(1).map_err(e)?, d.play_events(4000).map_err(e)?, d.ratings().map_err(e)?)
    };
    let plays = plays.into_iter().filter(|(track, _, _)| ratings.get(&track.id).copied().unwrap_or(0) >= 0);
    Ok(pick_echo_artists(favorites, liked, plays, &blocked))
}

fn pick_echo_artists(
    favorites: &[echo::SeedArtist],
    liked: impl IntoIterator<Item = Track>,
    plays: impl IntoIterator<Item = (Track, f64, i64)>,
    blocked: &std::collections::HashSet<String>,
) -> Vec<EchoArtist> {
    struct Group {
        artist: echo::SeedArtist,
        favorite: Option<usize>,
        likes: usize,
        recent: usize,
        last: i64,
        first: i64,
        albums: std::collections::BTreeMap<String, (usize, String)>,
    }

    let mut groups = std::collections::BTreeMap::new();
    let mut add = |name: &str, tags: Vec<String>, favorite: Option<usize>, liked: bool, age: Option<i64>, album: Option<(String, String)>| {
        let name = name.trim();
        let name = if name.to_ascii_lowercase().ends_with(" - topic") { name[..name.len() - 8].trim_end() } else { name };
        let key = name.to_lowercase();
        if key.is_empty() || blocked.contains(&key) { return; }
        let group = groups.entry(key).or_insert_with(|| Group {
            artist: echo::SeedArtist { name: name.into(), tags: Vec::new() },
            favorite: None,
            likes: 0,
            recent: 0,
            last: i64::MAX,
            first: -1,
            albums: Default::default(),
        });
        if group.artist.tags.is_empty() { group.artist.tags = tags; }
        if group.favorite.is_none() { group.favorite = favorite; }
        group.likes += usize::from(liked);
        if let Some((title, cover)) = album {
            if !title.trim().is_empty() && !cover.is_empty() {
                group.albums.entry(title.trim().to_lowercase()).or_insert((0, cover)).0 += 1;
            }
        }
        if let Some(age) = age {
            let age = age.max(0);
            group.recent += usize::from(age <= 14 * DAY);
            group.first = group.first.max(age);
            group.last = group.last.min(age);
        }
    };
    for (index, artist) in favorites.iter().enumerate() { add(&artist.name, artist.tags.clone(), Some(index), false, None, None); }
    for track in liked { add(&track.artist, track.tags, None, true, None, Some((track.album, track.image))); }
    for (track, fraction, age) in plays {
        if fraction >= 0.5 { add(&track.artist, track.tags, None, false, Some(age), Some((track.album, track.image))); }
    }

    type Score = fn(&Group) -> Option<(i64, i64)>;
    let scores: [Score; 4] = [
        |group| group.favorite.map(|index| (1, -(index as i64))).or_else(|| (group.likes > 0).then_some((0, group.likes as i64))),
        |group| (group.recent > 0).then_some((group.recent as i64, -group.last)),
        |group| (group.first >= 0 && group.last >= 30 * DAY).then_some((group.last, group.likes as i64)),
        |group| (0..=14 * DAY).contains(&group.first).then_some((-group.first, group.recent as i64)),
    ];
    let mut picks = Vec::new();
    for score in scores {
        let best = groups.iter().filter_map(|(name, group)| score(group).map(|score| (name, score)))
            .max_by_key(|(_, score)| *score).map(|(name, _)| name.clone());
        if let Some(group) = best.and_then(|name| groups.remove(&name)) {
            let cover = group.albums.into_values().max_by_key(|(count, _)| *count).map(|(_, image)| image).unwrap_or_default();
            picks.push(EchoArtist { seed: group.artist, cover });
        }
    }
    picks
}

pub async fn echo_album_cover(s: &App, name: &str) -> R<String> {
    let key = format!("echo-album-cover:{}", name.to_lowercase());
    if let Some(cover) = db(s).cache_get(&key, 7 * DAY).map_err(e)? { return Ok(cover); }

    static MUSICBRAINZ: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let http = silo_core::http();
    let query = format!("artist:{} AND primarytype:album AND status:official AND NOT secondarytype:(live OR compilation OR remix OR demo)", serde_json::to_string(name).map_err(e)?);
    let results: serde_json::Value = {
        let _slot = MUSICBRAINZ.lock().await;
        let response = http.get("https://musicbrainz.org/ws/2/release-group/")
            .header("User-Agent", concat!("SiloPlayer/", env!("CARGO_PKG_VERSION"), " (https://github.com/Yamato0874/Silo-Music)"))
            .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "25")])
            .timeout(std::time::Duration::from_secs(5))
            .send().await.and_then(reqwest::Response::error_for_status);
        tokio::time::sleep(std::time::Duration::from_millis(1050)).await;
        response.map_err(e)?.json().await.map_err(e)?
    };
    let expected = name.to_lowercase();
    let mut albums: Vec<_> = results["release-groups"].as_array().into_iter().flatten().filter(|group| {
        group["artist-credit"].as_array().filter(|credits| credits.len() == 1).is_some_and(|credits| {
            [&credits[0]["name"], &credits[0]["artist"]["name"]].iter().any(|value| {
                value.as_str().is_some_and(|value| value.to_lowercase() == expected)
            })
        })
    }).collect();
    albums.sort_by_key(|album| std::cmp::Reverse(album["release-count"].as_u64().unwrap_or_default()));
    let mut cover = String::new();
    for id in albums.into_iter().filter_map(|album| album["id"].as_str()).take(3) {
        let url = format!("https://coverartarchive.org/release-group/{id}/front-250");
        let response = http.head(&url).timeout(std::time::Duration::from_secs(4)).send().await.map_err(e)?;
        if response.status().is_success() {
            cover = url;
            break;
        }
        if response.status() != reqwest::StatusCode::NOT_FOUND { return Err(response.status().to_string()); }
    }
    db(s).cache_put(&key, &cover).map_err(e)?;
    Ok(cover)
}

pub fn banned_tracks(s: &App) -> R<Vec<Track>> {
    db(&s).rated_tracks(-2).map_err(e)
}
/// «Сбросить вкусы»: очистить историю и обнулить влияние прошлых оценок на «Эхо».
/// Группы «Понравившиеся/Бан» трогаются только при clear_groups = true.
pub fn reset_taste(s: &App, clear_groups: bool) -> R<()> {
    db(&s).reset_taste(clear_groups).map_err(e)
}
pub fn all_ratings(s: &App) -> R<HashMap<String, i32>> {
    db(&s).ratings().map_err(e)
}
pub fn record_play(s: &App, track: Track, fraction: f64) -> R<()> {
    db(&s).record_play(&track, fraction).map_err(e)
}
/// «Эхо»: адаптивная модель вкуса (бета-распределение «понравится» по жанрам), которая строится из журнала
/// прослушиваний (доля прослушанного, пропуски, 👍/👎, давность). Подборка выбирается выборкой Томпсона: исследование
/// возникает из неопределённости и склонности самого человека, а не из фиксированного процента.
/// `diversity` (familiar | balanced | discovery) меняет склонность к близким новым жанрам.
pub async fn echo_mix(
    s: &App,
    excluded: std::collections::HashSet<String>,
    audio_format: Option<String>,
    seed_tags: Option<Vec<String>>,
    seed_lang: Option<String>,
    diversity: Option<String>,
    seed_artists: Option<Vec<echo::SeedArtist>>,
    lang_strict: Option<bool>,
) -> R<EchoOut> {
    echo_mix_focused(s, excluded, audio_format, seed_tags, seed_lang, diversity, seed_artists, lang_strict, None).await
}

// Use public track mixes as a neighbourhood when tags and similar-artist data are sparse.
async fn radio_neighbours(s: &App, exe: &str, vid: &str) -> Vec<Track> {
    let cache = format!("wave:radio:{vid}");
    if let Some(v) = db(s).cache_get(&cache, 6 * 3600).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()) {
        return v;
    }
    let (exe, id) = (exe.to_owned(), vid.to_owned());
    let Ok(Ok(tracks)) = tokio::task::spawn_blocking(move || crate::ytdlp::radio_tracks(&exe, &id)).await else { return vec![] };
    if !tracks.is_empty() {
        if let Ok(json) = serde_json::to_string(&tracks) { let _ = db(s).cache_put(&cache, &json); }
    }
    tracks
}

pub async fn echo_mix_focused(
    s: &App,
    excluded: std::collections::HashSet<String>,
    audio_format: Option<String>,
    seed_tags: Option<Vec<String>>,
    _seed_lang: Option<String>,
    diversity: Option<String>,
    seed_artists: Option<Vec<echo::SeedArtist>>,
    _lang_strict: Option<bool>,
    focus: Option<String>,
) -> R<EchoOut> {
    use std::collections::HashSet;
    let id = setting(&s, "jamendo_client_id")?;
    let yt_key = setting(&s, "youtube_api_key")?;
    let (sc_id, sc_sec) = (setting(&s, "soundcloud_client_id")?, setting(&s, "soundcloud_client_secret")?);
    let has_jam = !id.trim().is_empty();
    let yt_mode = ytdlp_mode().or_else(|| yt_key.trim().is_empty().then(String::new));
    let has_yt = yt_mode.is_some() || !yt_key.trim().is_empty();
    let has_sc = !sc_id.trim().is_empty() && !sc_sec.trim().is_empty();
    let mut out_info = EchoOut::default();
    if !has_jam { out_info.missing.push("jamendo".into()); }
    if !has_yt { out_info.missing.push("youtube".into()); }
    if !has_sc { out_info.missing.push("soundcloud".into()); }
    let (mut local, download_paths): (Vec<_>, Vec<_>) = db(s).list_downloads().map_err(e)?.into_iter().unzip();
    fill_youtube_artists(s, &mut local).await;
    let mode = echo::Mode::parse(diversity.as_deref().unwrap_or("balanced"));
    let seed = seed_tags.unwrap_or_default();
    let blocked: HashSet<_> = blocked_artists(s).iter().map(|name| echo::artist_key(name)).collect();
    let seed_artists: Vec<_> = seed_artists.unwrap_or_default().into_iter()
        .filter(|artist| !blocked.contains(&echo::artist_key(&artist.name)))
        .collect();
    let focus = focus.as_deref().map(echo::artist_name)
        .filter(|a| !a.is_empty() && !blocked.contains(&echo::artist_key(a)));
    let downloads: HashMap<_, _> = local.iter().map(|t| (track_identity(&t.id), t)).collect();
    let mut anchors = Vec::<(String, String, f64)>::new();
    let mut remember = |t: &Track, score: f64| {
        if let Some(id) = track_identity(&t.id).strip_prefix("youtube:").filter(|id| id.len() == 11) {
            if focus.is_none_or(|name| same_artist(name, &t.artist)) {
                anchors.push((id.to_string(), echo::artist_key(&t.artist), score));
            }
        }
    };
    let (model, played, rated, banned_keys, preferences) = {
        let d = db(&s);
        let epoch = d.taste_epoch().map_err(e)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs() as i64).unwrap_or(0);
        let fresh = |age: i64| now - age >= epoch; // события до «Сбросить вкусы» модель не учитывает
        let mut memo: HashMap<String, Option<f64>> = HashMap::new();
        let mut events: Vec<echo::Event> = vec![];
        let rated = d.ratings().map_err(e)?;
        let mut ratings = d.rating_events().map_err(e)?;
        ratings.sort_by_key(|(_, v, age)| (*v != -2, *age));
        let banned_ids: HashSet<_> = ratings.iter().filter(|(_, v, _)| *v == -2).map(|(t, _, _)| track_identity(&t.id).to_owned()).collect();
        let banned_keys: HashSet<_> = ratings.iter().filter(|(_, v, _)| *v == -2).map(|(t, _, _)| echo::track_key(t)).collect();
        let eligible = |t: &Track| !banned_ids.contains(track_identity(&t.id))
            && !banned_keys.contains(&echo::track_key(t)) && !blocked.contains(&echo::artist_key(&t.artist));
        let mut preferences = HashMap::<String, f64>::new();
        let mut repetitions = HashMap::<String, usize>::new();
        for (t, f, age) in d.play_events(1500).map_err(e)? {
            let identity = track_identity(&t.id);
            let t = downloads.get(identity).copied().filter(|x| !x.artist.is_empty()).unwrap_or(&t);
            if !fresh(age) || !eligible(&t) { continue; }
            let q = *memo.entry(t.id.clone()).or_insert_with(|| d.quality_of(&t).ok().flatten());
            let mut event = echo::play_event(echo_event_tags(t), f, age).with_quality(q).with_artist(&t.artist);
            // Повтор одной песни даёт меньше информации, чем знакомство с новой.
            let count = repetitions.entry(identity.into()).or_default();
            *count += 1;
            event.weight /= *count as f64;
            if f >= 0.7 && *count == 1 { remember(t, f / (1.0 + age as f64 / (30 * DAY) as f64)); }
            if age < 30 * DAY {
                *preferences.entry(identity.into()).or_default() += event.weight * (event.reward - 0.5);
            }
            events.push(event);
        }
        let mut rated_ids = HashSet::new();
        for (t, v, age) in ratings {
            let identity = track_identity(&t.id);
            if !rated_ids.insert(identity.to_owned()) || v == -2 { continue; }
            let downloaded = downloads.get(identity).copied();
            let t = downloaded.filter(|x| !x.artist.is_empty()).unwrap_or(&t);
            if !fresh(age) || !eligible(&t) { continue; }
            let q = *memo.entry(t.id.clone()).or_insert_with(|| d.quality_of(&t).ok().flatten());
            let mut event = echo::rating_event(echo_event_tags(t), v, age).with_quality(q).with_artist(&t.artist);
            if v > 0 && downloaded.is_some() { event.weight += 1.5; }
            if v > 0 { remember(t, event.weight / (1.0 + age as f64 / (90 * DAY) as f64)); }
            *preferences.entry(identity.into()).or_default() += if v > 0 { event.weight } else { -3.0 };
            events.push(event);
        }
        let mut download_ids = HashSet::new();
        for (track, path) in local.iter().zip(&download_paths) {
            let identity = track_identity(&track.id);
            if rated_ids.contains(identity) || !eligible(track) || !download_ids.insert(identity) { continue; }
            let timestamp = std::fs::metadata(path).and_then(|f| f.modified()).ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|t| t.as_secs() as i64);
            if epoch > 0 && timestamp.is_none_or(|ts| ts < epoch) { continue; }
            let age = timestamp.map_or(0, |ts| now.saturating_sub(ts).max(0));
            remember(track, 1.2);
            events.push(echo::download_event(echo_event_tags(track), age).with_artist(&track.artist));
        }
        (
            echo::Model::build(&events, mode, &seed).with_seed_artists(&seed_artists),
            d.played_ids(100).map_err(e)?.iter().map(|id| track_identity(id).to_owned()).collect::<HashSet<_>>(),
            rated,
            banned_keys,
            preferences,
        )
    };
    // A missing file still informs taste, but cannot occupy a playable slot.
    let local: Vec<_> = local.into_iter().zip(&download_paths)
        .filter_map(|(track, path)| std::path::Path::new(path).is_file().then_some(track)).collect();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    let mut rng = echo::Rng::new(nanos);
    let mut slots = echo::plan(&model, 24, &mut rng);
    let preferred = model.preferred_artists(&blocked);
    let artist_limit = match mode { echo::Mode::Familiar => 5, echo::Mode::Balanced => 4, echo::Mode::Discovery => 3 };
    let focus_key = focus.map(echo::artist_key);
    let mut artists: Vec<String> = focus.into_iter().map(str::to_owned)
        .chain(preferred.iter().filter(|a| focus_key.as_ref() != Some(&echo::artist_key(a))).cloned())
        .take(12).collect();
    // Сохраняем две сильнейшие опоры, меняем остальную часть подборки.
    for index in 2..artists.len() {
        let next = index + rng.below(artists.len() - index);
        artists.swap(index, next);
    }
    artists.truncate(artist_limit);
    // Подмешиваем похожего исполнителя, опираясь на вкус, а не только на общий жанр.
    let known_count = artists.len();
    if let Some(seed_artist) = artists.get(if focus.is_some() { 0 } else { rng.below(artists.len().min(2)) }).cloned() {
        let cache_key = format!("echo:related:{}", echo::artist_key(&seed_artist));
        let cached: Option<Vec<String>> = db(s).cache_get(&cache_key, 7 * DAY).ok().flatten().and_then(|v| serde_json::from_str(&v).ok());
        let related = match cached {
            Some(v) => v,
            None => {
                let result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                    let id = lbradio::mbid(&seed_artist).await.ok().flatten()?;
                    lbradio::similar(&id, 20).await.ok()
                }).await.ok().flatten().unwrap_or_default();
                if !result.is_empty() { let _ = db(s).cache_put(&cache_key, &serde_json::to_string(&result).unwrap_or_default()); }
                result
            }
        };
        let mut seen: HashSet<_> = artists.iter().map(|name| echo::artist_key(name)).collect();
        let mut candidates: Vec<_> = related.into_iter().filter(|name| {
            let key = echo::artist_key(name);
            !key.is_empty() && !blocked.contains(&key) && !model.knows_artist(name) && seen.insert(key)
        }).collect();
        let count = if focus.is_some() || mode == echo::Mode::Discovery { 3 } else { 2 };
        for _ in 0..count.min(candidates.len()) {
            let index = rng.below(candidates.len().min(8));
            artists.push(candidates.remove(index));
        }
    }
    let api_artists: Vec<_> = artists.iter().take(4).cloned().collect();
    // Never use chart/genre pools to fill a personalized station, even if a service fails.
    let personal = !artists.is_empty() || !anchors.is_empty();
    let yt_genre_limit = if yt_mode.is_none() { 1 } else if mode == echo::Mode::Discovery || artists.is_empty() { 3 } else { 2 };
    let sc_genre_limit = if artists.is_empty() { 2 } else { 1 };
    // не больше 6 запросов к Jamendo за раз
    let mut tags: Vec<String> = vec![];
    for sl in slots.iter().filter(|_| !personal) {
        if !tags.contains(&sl.tag) && tags.len() < 6 {
            tags.push(sl.tag.clone());
        }
    }
    let mut pool: HashMap<String, Vec<Track>> = HashMap::new();
    let mut last_err = None;
    let genre_requests = tags.iter().enumerate().map(|(pos, tag)| {
        let explore = !slots.iter().any(|sl| &sl.tag == tag && !sl.explore);
        let p = SearchParams {
            tags: silo_core::taxonomy::get().query_tags(tag),
            lang: None,
            order: Some(if explore { "popularity_month" } else { "popularity_week" }.into()),
            offset: rng.below(if explore { 60 } else { 25 }) as u32,
            limit: 30,
            audio_format: audio_format.clone(),
            ..Default::default()
        };
        let qt = silo_core::taxonomy::get().query_tags(tag);
        let text = format!("{} music", qt.first().unwrap_or(tag));
        let (yt_mode, yt_key, api_artists) = (yt_mode.clone(), &yt_key, &api_artists);
        let (sc_id, sc_sec, id) = (&sc_id, &sc_sec, &id);
        async move {
            let yt_f = async {
                if has_yt && pos < yt_genre_limit {
                    let mut result = echo_youtube_tracks(s, yt_mode, yt_key, &text, SearchSource::Music, api_artists).await;
                    if let Ok(tracks) = result.as_mut() { fill_youtube_artists(s, tracks).await; }
                    Some(result)
                } else { None }
            };
            let sc_f = async { if pos < sc_genre_limit && has_sc { Some(soundcloud::search(sc_id, sc_sec, &text, 10).await) } else { None } };
            let jam_f = async { if has_jam { jamendo::search(id, &p).await } else { Ok(vec![]) } };
            (tag, qt, futures::join!(yt_f, sc_f, jam_f))
        }
    }).collect::<Vec<_>>();
    let artist_requests = artists.into_iter().enumerate().map(|(pos, artist)| {
        let yt_mode = yt_mode.clone();
        let (yt_key, sc_id, sc_sec) = (&yt_key, &sc_id, &sc_sec);
        async move {
            let query = format!("{artist} songs");
            let yt = async {
                if let Some(exe) = yt_mode {
                    // Плоская выдача YouTube Music часто не содержит исполнителя.
                    Some(echo_youtube_tracks(s, Some(exe), yt_key, &query, SearchSource::Videos, &[]).await)
                } else if pos < 2 || pos == known_count {
                    let (mut batch, _) = yt_artist_batch(s, yt_key, std::slice::from_ref(&artist), 1).await;
                    batch.remove(&artist.to_lowercase()).map(Ok)
                } else { None }
            };
            let sc = async { if has_sc && pos == 0 { Some(soundcloud::search(sc_id, sc_sec, &query, 10).await) } else { None } };
            let results = futures::join!(yt, sc);
            (artist, results)
        }
    });
    let radio_exe = yt_mode.as_deref().filter(|exe| !exe.is_empty());
    anchors.retain(|(vid, _, _)| preferences.get(&format!("youtube:{vid}")).is_none_or(|score| *score >= 0.0));
    for (_, _, weight) in &mut anchors { *weight *= 0.5 + rng.f(); }
    anchors.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut used = HashSet::new();
    let mut seeds: Vec<_> = anchors.iter().filter(|(_, key, _)| used.insert(key)).take(4).collect();
    // With only one favourite group, use different songs rather than one recurring mix.
    for candidate in &anchors {
        if seeds.len() >= 3 { break; }
        if !seeds.iter().any(|seed| seed.0 == candidate.0) { seeds.push(candidate); }
    }
    let neighbours = async {
        let Some(exe) = radio_exe else { return vec![] };
        futures::future::join_all(seeds.iter().map(|(vid, _, _)| radio_neighbours(s, exe, vid))).await
    };
    let (genres, artists, mut mixes) = futures::join!(
        futures::future::join_all(genre_requests),
        futures::future::join_all(artist_requests),
        neighbours,
    );
    let banned_ids: HashSet<_> = rated.iter().filter(|(_, rating)| **rating == -2).map(|(id, _)| track_identity(id)).collect();
    let eligible = |t: &Track| echo_music_candidate(t)
        && !played.contains(track_identity(&t.id))
        && !rated.get(&t.id).is_some_and(|v| *v < 0)
        && !preferences.get(track_identity(&t.id)).is_some_and(|v| *v <= -2.0)
        && !banned_keys.contains(&echo::track_key(t))
        && !banned_ids.contains(track_identity(&t.id))
        && !blocked.contains(&echo::artist_key(&t.artist));
    let (target, wq) = model.quality_target();
    for (tag, qt, (ytr, scr, jam)) in genres {
        let mut cand: Vec<Track> = local.iter().filter(|t| t.tags.iter().any(|x| qt.contains(x))).cloned().collect();
        match ytr {
            Some(Ok(v)) => cand.extend(v),
            Some(Err(x)) => { if !out_info.errors.contains(&x) { out_info.errors.push(x); } }
            None => {}
        }
        match scr {
            Some(Ok(v)) => cand.extend(v),
            Some(Err(x)) => out_info.errors.push(format!("SoundCloud: {x}")),
            None => {}
        }
        match jam {
            Ok(mut v) => {
                v.extend(cand);
                v.retain(&eligible);
                // мягкая подстройка порядка под привычную для человека «топовость» внутри жанра
                let qs: HashMap<String, Option<f64>> = {
                    let d = db(&s);
                    d.note_seen(&v.iter().filter(|t| t.source == "jamendo").cloned().collect::<Vec<_>>()).map_err(e)?;
                    v.iter().map(|t| (t.id.clone(), d.quality_of(t).ok().flatten())).collect()
                };
                // порядок внутри жанра: слегка к привычной «топовости» и к исполнителям, которые нравятся (и без запретов)
                echo::rerank(
                    &mut v,
                    &|t| qs.get(&t.id).copied().flatten(),
                    target,
                    wq,
                    &|t| model.artist_affinity(&t.artist, &t.tags),
                    model.artist_weight(),
                    &mut rng,
                );
                pool.insert(tag.clone(), v);
            }
            Err(x) => {
                last_err = Some(e(&x));
                out_info.errors.push(format!("Jamendo: {x}"));
                cand.retain(&eligible);
                if !cand.is_empty() { pool.insert(tag.clone(), cand); }
            }
        }
    }
    // Onboarding / group radio may have an artist but no previously played video.
    if let Some(exe) = radio_exe {
        let fresh_count = mixes.iter().flatten().filter(|t| !model.knows_artist(&t.artist)
            && !t.artist.is_empty() && eligible(t)).map(|t| echo::artist_key(&t.artist)).collect::<HashSet<_>>().len();
        if personal && fresh_count < if mode == echo::Mode::Discovery { 24 } else { 12 } {
            let mut ids = HashSet::new();
            let extra: Vec<_> = artists.iter().take(known_count)
                .filter(|(name, _)| focus.is_none_or(|a| same_artist(a, name)))
                .flat_map(|(name, (result, _))| {
                    result.as_ref().and_then(|r| r.as_ref().ok()).into_iter().flatten()
                        .filter(move |t| same_artist(name, &t.artist))
                        .filter(|t| eligible(t) && (45..=900).contains(&t.duration))
                        .filter_map(|t| t.id.strip_prefix("youtube:").filter(|v| v.len() == 11))
                        .filter(|v| !seeds.iter().any(|s| s.0 == *v))
                        .take(if known_count == 1 || focus.is_some() { 2 } else { 1 })
                }).filter(|v| ids.insert(*v)).take(if mode == echo::Mode::Discovery { 5 } else { 3 }).collect();
            mixes.extend(futures::future::join_all(extra.into_iter().map(|id| radio_neighbours(s, exe, id))).await);
        }
    }
    // More than one independent track mix pointing at a band is stronger evidence.
    let mut support = HashMap::<String, usize>::new();
    for mix in &mixes {
        for key in mix.iter().map(|t| echo::artist_key(&t.artist)).collect::<HashSet<_>>() {
            *support.entry(key).or_default() += 1;
        }
    }
    let mut radio_tags = Vec::new();
    let mut known_radio = Vec::new();
    let anchor_ids: HashSet<_> = seeds.iter().map(|s| s.0.as_str()).collect();
    for (i, mix) in mixes.into_iter().enumerate() {
        let mut ranked = Vec::new();
        for (idx, t) in mix.into_iter().enumerate() {
            if !eligible(&t) || t.artist.trim().is_empty() || !(45..=900).contains(&t.duration)
                || t.id.strip_prefix("youtube:").is_some_and(|v| anchor_ids.contains(v))
                || preferences.get(track_identity(&t.id)).is_some_and(|score| *score < 0.0) { continue; }
            if model.knows_artist(&t.artist) {
                if preferred.iter().any(|known| same_artist(known, &t.artist)) { known_radio.push(t); }
                continue;
            }
            let links = support.get(&echo::artist_key(&t.artist)).copied().unwrap_or(1);
            let score = idx as f64 + rng.f() * 12.0 - 9.0 * (links - 1) as f64;
            ranked.push((score, t));
        }
        if ranked.is_empty() { continue; }
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let tag = format!("radio:{i}");
        pool.insert(tag.clone(), ranked.into_iter().map(|(_, t)| t).collect());
        radio_tags.push(tag);
    }
    let mut artist_slots = Vec::new();
    let mut related_slots = Vec::new();
    for (pos, (artist, (yt, sc))) in artists.into_iter().enumerate() {
        let key = echo::artist_key(&artist);
        let mut candidates: Vec<Track> = local.iter().filter(|t| same_artist(&t.artist, &artist)).cloned().collect();
        candidates.extend(known_radio.iter().filter(|t| same_artist(&t.artist, &artist)).cloned());
        let sc = sc.map(|result| result.map_err(|err| format!("SoundCloud: {err}")));
        for result in [yt, sc].into_iter().flatten() {
            match result {
                Ok(tracks) => candidates.extend(tracks.into_iter().filter(|t| same_artist(&t.artist, &artist))),
                Err(err) => {
                    if !out_info.errors.contains(&err) { out_info.errors.push(err); }
                }
            }
        }
        candidates.retain(&eligible);
        if !candidates.is_empty() {
            // Сначала локальная копия. Перемешиваем весь каталог, а не только точку старта.
            let mut ids = HashSet::new();
            candidates.retain(|t| ids.insert(track_identity(&t.id).to_owned()));
            echo::rerank(&mut candidates, &|_| None, target, 0.0, &|t| {
                let score = preferences.get(track_identity(&t.id)).copied().unwrap_or_default();
                0.5 + 0.5 * (score / 2.0).tanh()
            }, 0.65, &mut rng);
            let tag = format!("artist:{key}");
            pool.insert(tag.clone(), candidates);
            let explore = pos >= known_count;
            let list = if explore { &mut related_slots } else { &mut artist_slots };
            list.push(echo::Slot { tag, explore });
        }
    }
    // Discovery uses a separate pool so a depleted source cannot pull the queue
    // back toward familiar artists. Select discoveries before choosing anchors.
    let discovery = personal && mode == echo::Mode::Discovery;
    let mut discovery_tracks = Vec::new();
    let known_artist = |name: &str| model.knows_artist(name) || focus.is_some_and(|artist| same_artist(artist, name));
    if discovery {
        let discovery_tags: Vec<_> = related_slots.iter().map(|slot| &slot.tag).chain(radio_tags.iter()).collect();
        let mut discovered = HashSet::new();
        let mut lists: Vec<_> = discovery_tags.into_iter().filter_map(|tag| pool.get(tag)).map(|list| list.iter()).collect();
        let mut keys = excluded.clone();
        keys.extend(db(s).history(100).unwrap_or_default().iter().map(echo::track_key));
        while discovery_tracks.len() < 24 {
            let previous = discovery_tracks.len();
            for list in &mut lists {
                if discovery_tracks.len() == 24 { break; }
                if let Some(track) = list.find(|t| {
                    let artist = silo_core::db::transliterate(&echo::artist_key(&t.artist));
                    let key = echo::track_key(t);
                    !artist.is_empty() && !known_artist(&t.artist) && !keys.contains(&key)
                        && discovered.insert(artist) && keys.insert(key)
                }) {
                    discovery_tracks.push(track.clone());
                }
            }
            if discovery_tracks.len() == previous { break; }
        }
        let familiar_slots = if focus.is_some() { 3 } else { 2 }.min(discovery_tracks.len() / 4);
        slots.clear();
        if !artist_slots.is_empty() {
            slots.extend(artist_slots.iter().cycle().take(familiar_slots).cloned());
        }
        pool.retain(|tag, _| artist_slots.iter().any(|slot| &slot.tag == tag));
    }
    if personal && !discovery {
        let mut discoveries = related_slots;
        discoveries.extend(radio_tags.into_iter().map(|tag| echo::Slot { tag, explore: true }));
        let mut new_index = 0;
        let mut known_index = 0;
        let focus_tag = focus_key.as_ref().map(|k| format!("artist:{k}")).filter(|t| pool.contains_key(t));
        let focus_gap = if !pool.keys().any(|k| k.starts_with("radio:")) && pool.len() <= 4 { 2 } else { 5 };
        // Reserve discovery positions throughout the queue, not just at its end.
        for (i, slot) in slots.iter_mut().enumerate() {
            if let Some(tag) = focus_tag.as_ref().filter(|_| i % focus_gap == 0) {
                *slot = echo::Slot { tag: tag.clone(), explore: false };
                continue;
            }
            let discover = match mode {
                echo::Mode::Familiar => i % 2 == 1,
                echo::Mode::Balanced => i % 3 != 0,
                echo::Mode::Discovery => i % 5 != 0,
            };
            if !discoveries.is_empty() && (discover || artist_slots.is_empty()) {
                *slot = discoveries[new_index % discoveries.len()].clone();
                new_index += 1;
            } else if !artist_slots.is_empty() {
                *slot = artist_slots[known_index % artist_slots.len()].clone();
                known_index += 1;
            }
        }
    }
    if pool.is_empty() && discovery_tracks.is_empty() && !discovery {
        return Err(if has_jam || has_yt || has_sc {
            last_err.unwrap_or_else(|| "не удалось получить подборку".into())
        } else {
            "Для «Эхо» нужен хотя бы один ключ (Jamendo, YouTube или SoundCloud): Настройки → Ключи сервисов".into()
        });
    }
    // Версии клипа и недавно игравшие треки считаются повторами.
    let mut played_keys = excluded;
    played_keys.extend(db(&s).history(100).unwrap_or_default().iter().map(echo::track_key));
    played_keys.extend(discovery_tracks.iter().map(echo::track_key));
    let familiar = echo::compose_focused(&slots, &pool, &played, &played_keys, &rated, focus);
    out_info.tracks = if discovery {
        let mut familiar = familiar.into_iter();
        let mut ids = HashSet::new();
        let mut tracks = Vec::new();
        for (index, track) in discovery_tracks.into_iter().enumerate() {
            if index % 8 == 3 {
                tracks.extend(familiar.next().filter(|t| ids.insert(track_identity(&t.id).to_owned())));
            }
            if ids.insert(track_identity(&track.id).to_owned()) { tracks.push(track); }
        }
        tracks.truncate(24);
        tracks
    } else { familiar };
    crate::app::diag(&format!("Эхо: {} жанров, {} кандидатов после фильтрации, {} треков", tags.len(), pool.values().map(Vec::len).sum::<usize>(), out_info.tracks.len()));
    drop_banned(&s, &mut out_info.tracks);
    if personal {
        out_info.new_artists = out_info.tracks.iter().filter(|t| !known_artist(&t.artist) && !t.artist.is_empty())
            .map(|t| silo_core::db::transliterate(&echo::artist_key(&t.artist))).collect::<HashSet<_>>().len();
    }
    if out_info.tracks.is_empty() && yt_blocked() {
        return Err("Поиски YouTube на сегодня кончились, поэтому волна не может найти твои жанры и исполнителей. Соберётся после 11:00 по Москве, а уже найденное запоминается на месяц.".into());
    }
    Ok(out_info)
}
#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct EchoOut {
    #[serde(default)]
    pub new_artists: usize,
    pub tracks: Vec<Track>,
    /// источники без ключа: jamendo | youtube | soundcloud
    pub missing: Vec<String>,
    pub errors: Vec<String>,
}
/// Подсказки исполнителей при выборе любимых: библиотека, Jamendo, SoundCloud (если есть ключи) и MusicBrainz (жанры для известных артистов).
/// Исполнитель, которого нет в свободных источниках, всё равно годится как сигнал вкуса: берутся его жанры.
pub async fn suggest_artists(s: &App, query: String) -> R<Vec<silo_core::artists::ArtistHit>> {
    use silo_core::artists as ar;
    let q = query.trim().to_string();
    if q.chars().count() < 2 { return Ok(vec![]); }
    let mut lists: Vec<Vec<ar::ArtistHit>> = vec![];
    {
        let d = db(&s);
        let mut names: Vec<String> = vec![];
        let mut add = |a: &str| {
            let a = echo::artist_name(a);
            if silo_core::db::search_text_matches(&q, a) && !names.iter().any(|x| same_artist(x, a)) { names.push(a.to_owned()); }
        };
        for (t, _, _) in d.play_events(500).map_err(e)? { add(&t.artist); }
        for t in d.rated_tracks(1).map_err(e)? { add(&t.artist); }
        for t in d.search_downloads("").map_err(e)? { add(&t.artist); }
        lists.push(names.into_iter().take(4).map(|n| ar::ArtistHit { name: n, source: "library".into(), ..Default::default() }).collect());
    }
    let (jid, scid, scsec) = (setting(&s, "jamendo_client_id").unwrap_or_default(), setting(&s, "soundcloud_client_id").unwrap_or_default(), setting(&s, "soundcloud_client_secret").unwrap_or_default());
    if !jid.trim().is_empty() {
        if let Ok(b) = silo_core::jamendo::artists(&jid, &q).await { if let Ok(v) = ar::parse_jamendo(&b) { lists.push(v); } }
    }
    if !scid.trim().is_empty() && !scsec.trim().is_empty() {
        if let Ok(b) = silo_core::soundcloud::users(&scid, &scsec, &q).await { if let Ok(v) = ar::parse_soundcloud(&b) { lists.push(v); } }
    }
    if let Ok(Ok(b)) = tokio::time::timeout(std::time::Duration::from_secs(4), ar::musicbrainz(&q)).await {
        if let Ok(v) = ar::parse_musicbrainz(&b) { lists.push(v); }
    }
    if !lists.iter().flatten().any(|hit| silo_core::db::search_text_matches(&q, &hit.name)) {
        if let Some(alternate) = silo_core::db::alternate_keyboard_layout(&q) {
            if let Ok(Ok(body)) = tokio::time::timeout(std::time::Duration::from_secs(4), ar::musicbrainz(&alternate)).await {
                if let Ok(hits) = ar::parse_musicbrainz(&body) { lists.push(hits); }
            }
        }
    }
    if let Ok(tracks) = search_youtube_online(s, ytdlp_mode(), &format!("{q} songs"), SearchSource::Videos, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))).await {
        let mut seen = std::collections::HashSet::new();
        let hits = tracks.into_iter().filter_map(|t| {
            let name = echo::artist_name(&t.artist).to_string();
            if name.is_empty() || !seen.insert(name.to_lowercase()) { return None; }
            Some(ar::ArtistHit { name, source: "youtube".into(), ..Default::default() })
        }).take(8).collect();
        lists.push(hits);
    }
    let mut hits = ar::merge(lists, usize::MAX);
    hits.sort_by_cached_key(|hit| (!same_artist(&hit.name, &q), !silo_core::db::search_text_matches(&q, &hit.name)));
    hits.truncate(8);
    Ok(hits)
}
pub fn list_playlists(s: &App) -> R<Vec<Playlist>> {
    db(&s).list_playlists().map_err(e)
}
pub fn create_playlist(s: &App, name: String) -> R<i64> {
    db(&s).create_playlist(&name).map_err(e)
}
pub fn delete_playlist(s: &App, id: i64) -> R<()> {
    db(&s).delete_playlist(id).map_err(e)
}
pub fn playlist_tracks(s: &App, id: i64) -> R<Vec<Track>> {
    db(&s).playlist_tracks(id).map_err(e)
}
pub fn add_to_playlist(s: &App, id: i64, track: Track) -> R<()> {
    db(&s).add_to_playlist(id, &track).map_err(e)
}
pub fn remove_from_playlist(s: &App, id: i64, track_id: String) -> R<()> {
    db(&s).remove_from_playlist(id, &track_id).map_err(e)
}
pub fn list_downloads(s: &App) -> R<Vec<(Track, String)>> {
    db(&s).list_downloads().map_err(e)
}
pub fn track_identity(id: &str) -> &str {
    id.strip_prefix("local:")
        .filter(|origin| ["youtube:", "jamendo:", "ccmixter:", "archive:"].iter().any(|prefix| origin.starts_with(prefix)))
        .unwrap_or(id)
}

pub fn can_download(track: &Track) -> bool {
    track.source == "youtube" || (["jamendo", "ccmixter", "archive"].contains(&track.source.as_str())
        && track.download_allowed && !track.download_url.is_empty())
}

fn download_path(s: &App, track: &Track, extension: &str) -> R<PathBuf> {
    let safe = |x: &str| x.chars().take(48).map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c }).collect::<String>();
    let dir = download_dir(s)?;
    std::fs::create_dir_all(&dir).map_err(e)?;
    Ok(dir.join(format!("{} - {} [{}].{extension}", safe(&track.artist), safe(&track.name), crate::cache::key(&track.id))))
}

fn finish_download(s: &App, track: Track, path: &std::path::Path) -> R<String> {
    let p = path.to_string_lossy().to_string();
    let local = Track { id: format!("local:{}", track.id), source: "local".into(), audio: p.clone(), ..track };
    db(s).save_download(&local, &p).map_err(e)?;
    Ok(p)
}
/// Скачать звук YouTube-трека в исходном аудиоформате и записать в «Загрузки».
pub async fn download_youtube(s: &App, exe: Option<String>, track: Track, cached: Option<PathBuf>) -> R<String> {
    let vid = track.id.trim_start_matches("youtube:").to_string();
    let path = download_path(s, &track, "m4a")?;
    let path = tokio::task::spawn_blocking(move || {
        let tmp = path.with_extension("partial.m4a");
        let copied = cached.and_then(|source| {
            let ext = match source.extension().and_then(|ext| ext.to_str()) {
                Some("webm") => "webm",
                Some("m4a") => "m4a",
                _ => return None,
            };
            std::fs::copy(source, &tmp).is_ok_and(|bytes| bytes >= 10_000).then_some(ext)
        });
        let result = if let Some(ext) = copied { Ok(ext) } else {
            exe.ok_or_else(|| "yt-dlp не найден".to_owned()).and_then(|exe| crate::ytdlp::audio_file(&exe, &vid, &tmp))
        }.and_then(|ext| {
            let destination = path.with_extension(ext);
            std::fs::rename(&tmp, &destination).map(|()| destination).map_err(e)
        });
        if result.is_err() { let _ = std::fs::remove_file(tmp); }
        result
    }).await.map_err(e)??;
    finish_download(s, track, &path)
}

/// Скачивание только если лицензия трека это разрешает (audiodownload_allowed).
pub async fn download_track(s: &App, track: Track) -> R<String> {
    if !["jamendo", "ccmixter", "archive"].contains(&track.source.as_str()) {
        return Err("Скачивать можно только треки Jamendo, ccMixter и Internet Archive с открытой лицензией".into());
    }
    if !track.download_allowed || track.download_url.is_empty() {
        return Err("Автор не разрешил скачивание этого трека".into());
    }
    // скачиваем потоком: большой FLAC не держится целиком в памяти
    let mut resp = silo_core::http().get(&track.download_url).send().await.map_err(e)?.error_for_status().map_err(e)?;
    let path = download_path(s, &track, "mp3")?;
    let tmp = path.with_extension("mp3.part");
    let result = async {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp).map_err(e)?);
        while let Some(c) = resp.chunk().await.map_err(e)? { f.write_all(&c).map_err(e)?; }
        f.flush().map_err(e)?;
        Ok::<(), String>(())
    }.await.and_then(|()| std::fs::rename(&tmp, &path).map_err(e));
    if result.is_err() { let _ = std::fs::remove_file(tmp); }
    result?;
    finish_download(s, track, &path)
}


/// Режим «Библиотека yt-dlp»: все запросы к YouTube идут через yt-dlp, ключ API и квота не тратятся.
/// Some(путь) — режим включён (пустой путь: yt-dlp не найден, тогда YouTube-запросы просто пусты).
pub static YTDLP: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
pub fn ytdlp_mode() -> Option<String> { YTDLP.lock().unwrap().clone() }

/// Обёртки над youtube::*: в режиме yt-dlp — yt-dlp, иначе YouTube Data API.
pub mod ytw {
    use silo_core::{model::*, youtube, Result};
    fn dlp() -> Option<String> { super::ytdlp_mode() }
    async fn run(mut exe: String, args: Vec<String>) -> Result<serde_json::Value> {
        if exe.is_empty() {
            // первый запуск: yt-dlp ещё скачивается, ждём (до полутора минут), и поиск после этого пойдёт сам
            for _ in 0..450 {
                if let Some(p) = crate::ytdlp::find("") { exe = p.to_string_lossy().to_string(); break; }
                if crate::ytdlp::download_attempted() && !crate::ytdlp::download_state().0 { break; }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
        if exe.is_empty() { return Err("yt-dlp не найден".into()); }
        tokio::task::spawn_blocking(move || crate::ytdlp::json(&exe, &args)).await.map_err(|e| silo_core::Error::Msg(e.to_string()))?.map_err(silo_core::Error::Msg)
    }
    pub async fn search(key: &str, q: &str, limit: u32) -> Result<Vec<Track>> {
        match dlp() { Some(exe) => Ok(crate::ytdlp::tracks_of(&run(exe, vec!["--flat-playlist".into(), "-J".into(), format!("ytsearch{limit}:{q}")]).await?)), None => youtube::search(key, q, limit).await }
    }
    pub async fn keep_music(key: &str, v: Vec<Track>) -> Result<Vec<Track>> {
        // без API: музыка — то, что по длине похоже на трек
        match dlp() { Some(_) => Ok(v.into_iter().filter(|t| t.duration == 0 || (60..=720).contains(&t.duration)).collect()), None => youtube::keep_music(key, v).await }
    }
    pub async fn playlist_items(key: &str, id: &str) -> Result<Vec<Track>> {
        match dlp() { Some(exe) => Ok(crate::ytdlp::tracks_of(&run(exe, vec!["--flat-playlist".into(), "-J".into(), "--playlist-end".into(), "200".into(), format!("https://www.youtube.com/playlist?list={id}")]).await?)), None => youtube::playlist_items(key, id).await }
    }
    pub async fn search_playlists(key: &str, q: &str) -> Result<Vec<PlaylistRef>> {
        match dlp() {
            Some(exe) => {
                let url = format!("https://www.youtube.com/results?search_query={}&sp=EgIQAw%3D%3D", crate::ytdlp::urlenc(q));
                let v = run(exe, vec!["--flat-playlist".into(), "-J".into(), "--playlist-end".into(), "15".into(), url]).await?;
                Ok(v["entries"].as_array().cloned().unwrap_or_default().iter().filter_map(|e| {
                    let id = e["id"].as_str()?;
                    if !(id.starts_with("PL") || id.starts_with("OL") || id.starts_with("RD")) { return None; }
                    Some(PlaylistRef { id: format!("youtube:{id}"), source: "youtube".into(), title: e["title"].as_str().unwrap_or("").into(), owner: e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or("").into(), image: e["thumbnails"][0]["url"].as_str().unwrap_or("").into(), count: e["playlist_count"].as_u64().unwrap_or(0) as u32 })
                }).collect())
            }
            None => youtube::search_playlists(key, q).await,
        }
    }
    pub async fn channels_of(key: &str, ids: &[String]) -> Result<Vec<String>> {
        match dlp() { Some(_) => Ok(vec![]), None => youtube::channels_of(key, ids).await }
    }
    pub async fn music_chart(key: &str, region: &str) -> Result<Vec<Track>> {
        match dlp() { Some(_) => Ok(vec![]), None => youtube::music_chart(key, region).await }
    }
}

#[cfg(test)]
mod echo_artist_tests {
    use super::*;

    #[tokio::test]
    #[ignore = "Requires public YouTube search and SILO_LIVE_DLP"]
    async fn release_live_catalogue() {
        let exe = std::env::var("SILO_LIVE_DLP").unwrap();
        let app = App { db: Mutex::new(Db::open(std::path::Path::new(":memory:")).unwrap()), music_dir: PathBuf::new() };
        *YTDLP.lock().unwrap() = Some(exe.clone());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let query = "LiNkn PRak";
        let result = search_music_online(&app, Some(exe.clone()), query, cancel).await.unwrap();
        let credited = result.iter().take(10).filter(|t| same_artist(&t.artist, "Linkin Park")).count();
        let group = group_tracks(&app, "Linkin Park").await.unwrap();
        let seed = crate::ytdlp::yt_track("kXYiU_JCYtU", "Numb", "Linkin Park", 187);
        db(&app).set_rating(&seed, 1).unwrap();
        let mix = echo_mix_focused(&app, Default::default(), None, None, None, Some("balanced".into()), None, None, Some(seed.artist.clone())).await.unwrap();
        let artists: std::collections::HashSet<_> = mix.tracks.iter().map(|t| echo::artist_key(&t.artist)).collect();
        let discovery = echo_mix_focused(&app, Default::default(), None, None, None, Some("discovery".into()), None, None, Some(seed.artist.clone())).await.unwrap();
        assert!(discovery.new_artists >= 8 && discovery.new_artists + 3 >= discovery.tracks.len());
        assert!(!same_artist(&discovery.tracks[0].artist, &seed.artist));
        eprintln!("LIVE discovery tracks={}, new artists={}", discovery.tracks.len(), discovery.new_artists);
        let related = radio_neighbours(&app, &exe, "kXYiU_JCYtU").await;
        let neighbours = mix.tracks.iter().filter(|t| related.iter().any(|r| r.id == t.id)).count();
        eprintln!("LIVE top10={credited}, group={}, mix={}, artists={}, related={neighbours}, first={:?}",group.len(),mix.tracks.len(),artists.len(),mix.tracks.iter().take(6).map(|t| &t.artist).collect::<Vec<_>>());
        assert!(credited > 0 && group.len() >= 3 && group.iter().all(|t| same_artist(&t.artist, "Linkin Park")));
        eprintln!("LIVE new artists={}", mix.new_artists);
        assert!(mix.new_artists >= 5 && artists.len() > 2 && neighbours > 0 && same_artist(&mix.tracks[0].artist, "Linkin Park"));
        assert!(silo_core::db::search_text_matches("ьуефддшсф", "Metallica"));
        assert!(silo_core::db::search_text_matches("MeTaLlKa", "Metallica"));
        assert!(silo_core::db::search_text_matches("linkinpark", "Linkin Park"));
    }

    #[tokio::test]
    async fn wave_search_personalizes_keyless_youtube_and_keeps_cold_start() {
        struct RestoreYtdlp(Option<String>);
        impl Drop for RestoreYtdlp {
            fn drop(&mut self) { *YTDLP.lock().unwrap() = self.0.take(); }
        }
        let _restore = RestoreYtdlp(YTDLP.lock().unwrap().replace("unused".into()));
        let app = App { db: Mutex::new(Db::open(std::path::Path::new(":memory:")).unwrap()), music_dir: PathBuf::new() };
        let song = |id, name, artist| crate::ytdlp::yt_track(id, name, artist, 180);
        let liked = song("old-like", "Liked", "Кино");
        let heard = song("old-play", "Listened", "ДДТ");
        let banned = song("old-ban", "Banned", "Кино");
        let downloaded = Track { id: "local:youtube:downloaded".into(), source: "local".into(), ..song("downloaded", "Downloaded", "Сплин") };
        let from_download = song("download-match", "Another song", "Сплин");
        let kino = song("a1", "New Kino", "КИНО - Topic");
        let ddt = song("b1", "New DDT", "ДДТ");
        let blocked = song("blocked", "Blocked artist", "БАН - TOPIC");
        {
            let d = db(&app);
            let fallback = [
                song("c1", "Genre song", "Different artist"),
                song("c2", "Second genre song", "Another artist"),
                song("c3", "Third genre song", "Third artist"),
                song("c4", "Fourth genre song", "Fourth artist"),
                blocked.clone(),
            ];
            let json = serde_json::to_string(&fallback).unwrap();
            let tax = silo_core::taxonomy::get();
            for name in tax.nodes().iter().filter_map(|node| tax.query_tags(&node.id).into_iter().next()).collect::<std::collections::HashSet<_>>() {
                d.cache_put(&format!("yt:dlp:songs:{} music", name.to_lowercase()), &json).unwrap();
            }
            let kino_results = [
                song("a0", "Other result", "Unrelated"),
                song("a2", "Banned [Official Video]", "Кино"),
                liked.clone(),
                kino.clone(),
            ];
            d.cache_put("yt:dlp:songs:кино songs", &serde_json::to_string(&[song("old-cached", "No metadata", "")]).unwrap()).unwrap();
            d.cache_put("yt:dlp:videos:кино songs", &serde_json::to_string(&kino_results).unwrap()).unwrap();
            d.cache_put("yt:dlp:videos:ддт songs", &serde_json::to_string(&[heard.clone(), ddt.clone()]).unwrap()).unwrap();
            d.cache_put("yt:dlp:videos:сплин songs", &serde_json::to_string(&[from_download.clone()]).unwrap()).unwrap();
            for name in ["кино", "ддт", "сплин"] {
                d.cache_put(&format!("echo:related:{name}"), r#"["Бан","Пропуск","Новая группа","Кино"]"#).unwrap();
            }
            let related = [song("new", "New song", "Новая группа"), song("new-alt", "Новая группа — New song (audio)", "Новая группаVEVO")];
            d.cache_put("yt:dlp:videos:новая группа songs", &serde_json::to_string(&related).unwrap()).unwrap();
            d.set_setting("blocked_artists", r#"["Бан"]"#).unwrap();
        }
        let wave = || echo_mix(&app, Default::default(), None, None, None, None, None, None);
        let cold = wave().await.unwrap();
        assert!(cold.tracks.iter().any(|t| t.id == "youtube:c1"));
        assert!(cold.tracks.iter().all(|t| t.tags.is_empty() && t.id != blocked.id));
        {
            let d = db(&app);
            d.set_rating(&liked, 1).unwrap();
            d.set_rating(&banned, -2).unwrap();
            d.record_play(&liked, 1.0).unwrap();
            d.record_play(&heard, 1.0).unwrap();
            d.record_play(&song("skipped", "Skip", "Пропуск"), 0.01).unwrap();
        }
        let personal = wave().await.unwrap();
        assert!(personal.tracks.iter().all(|t| !t.id.starts_with("youtube:c")));
        assert_eq!(personal.tracks[0].id, kino.id);
        assert_eq!(personal.tracks[2].id, ddt.id);
        assert!(personal.tracks.iter().all(|t| t.tags.is_empty()
            && !["youtube:a0", "youtube:a2", &liked.id, &heard.id, &blocked.id].contains(&t.id.as_str())));
        db(&app).save_download(&downloaded, "fixture.m4a").unwrap();
        let with_download = wave().await.unwrap();
        assert!(with_download.tracks.iter().any(|t| t.id == from_download.id));
        {
            let d = db(&app);
            d.set_rating(&song("downloaded", "Downloaded", "Сплин"), 1).unwrap();
            for _ in 0..100 { d.record_play(&heard, 1.0).unwrap(); }
            let catalog: Vec<_> = (0..8).map(|i| crate::ytdlp::yt_track(&format!("k{i}"), &format!("Song {i}"), "Кино", 180)).collect();
            d.cache_put("yt:dlp:videos:кино songs", &serde_json::to_string(&catalog).unwrap()).unwrap();
        }
        let mix = echo_mix_focused(&app, Default::default(), None, None, None, Some("familiar".into()), None, None, Some("Кино".into())).await.unwrap();
        let names: Vec<_> = mix.tracks.iter().map(|t| echo::artist_key(&t.artist)).collect();
        assert_eq!(names[0], "кино");
        assert!(names.iter().filter(|a| a.as_str() == "кино").count() >= 3);
        assert_eq!(names.iter().filter(|a| a.as_str() == "новая группа").count(), 1);
        assert!(!names.iter().any(|a| a == "бан" || a == "пропуск"));
        assert!(names.windows(2).all(|pair| pair[0] != pair[1]));
        assert_eq!(mix.tracks.iter().map(echo::track_key).collect::<std::collections::HashSet<_>>().len(), mix.tracks.len());
    }

    #[tokio::test]
    async fn echo_ytdlp_search_works_without_api_key_and_filters_long_videos() {
        let app = App { db: Mutex::new(Db::open(std::path::Path::new(":memory:")).unwrap()), music_dir: PathBuf::new() };
        let mut song = Track::stub("song", vec![]);
        song.duration = 180;
        let mut video = Track::stub("video", vec![]);
        video.duration = 3600;
        db(&app).cache_put("yt:dlp:songs:rock music", &serde_json::to_string(&vec![song, video]).unwrap()).unwrap();
        let tracks = echo_youtube_tracks(&app, Some("unused".into()), "", "rock music", SearchSource::Music, &[]).await.unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "song");
    }

    fn track(artist: &str) -> Track {
        let mut track = Track::stub(artist, vec![]);
        track.artist = artist.into();
        track
    }

    #[test]
    fn echo_artist_cards_take_the_next_eligible_group() {
        let repeated = [
            ("Север", 1.0, 0), ("СЕВЕР - Topic", 1.0, DAY),
            ("Юг", 1.0, DAY), ("Юг", 1.0, 18 * DAY),
            ("Запад", 1.0, 49 * DAY), ("Восток", 1.0, 2 * DAY),
            ("Бан", 1.0, 0), ("Пропуск", 0.1, 0),
        ];
        let plays = repeated.into_iter().map(|(name, fraction, age)| (track(name), fraction, age));
        let blocked = ["бан".to_owned()].into_iter().collect();
        let artists = pick_echo_artists(&[], [track("Север")], plays, &blocked);
        let names: Vec<_> = artists.iter().map(|artist| artist.seed.name.as_str()).collect();
        assert_eq!(names, ["Север", "Юг", "Запад", "Восток"]);
    }

    #[test]
    fn echo_artist_cards_do_not_fill_empty_categories_with_duplicates() {
        let artists = pick_echo_artists(&[], [track("Кино")], [(track("КИНО"), 1.0, 0)], &Default::default());
        assert_eq!(artists.len(), 1);
        assert!(pick_echo_artists(&[], [], [], &Default::default()).is_empty());
    }
}
