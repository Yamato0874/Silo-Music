use std::sync::{Arc, atomic::{AtomicU16, AtomicUsize, Ordering::Relaxed}};
use std::time::Duration;
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::{TcpListener, TcpStream}, task::{JoinHandle, JoinSet}};

pub const PROFILES: [(usize, u64); 7] = [(1, 8), (5, 8), (16, 8), (32, 8), (64, 8), (5, 20), (32, 20)];
static PORT: AtomicU16 = AtomicU16::new(0);

pub fn proxy() -> Option<String> {
    let port = PORT.load(Relaxed);
    (port != 0).then(|| format!("http://127.0.0.1:{port}"))
}

#[derive(Default)]
pub struct Network {
    task: Option<JoinHandle<()>>,
    port: u16,
    profile: Arc<AtomicUsize>,
    enabled: bool,
}

impl Network {
    pub fn running(&self) -> bool { self.enabled && self.task.as_ref().is_some_and(|task| !task.is_finished()) }
    pub fn start(&mut self, rt: &tokio::runtime::Handle, profile: usize) -> Result<(), String> {
        self.profile.store(profile, Relaxed);
        if self.task.as_ref().is_none_or(|task| task.is_finished()) {
            let _guard = rt.enter();
            let (listener, port) = bind().map_err(|error| error.to_string())?;
            self.task = Some(rt.spawn(serve(listener, self.profile.clone())));
            self.port = port;
        }
        PORT.store(self.port, Relaxed);
        self.enabled = true;
        Ok(())
    }
    pub fn stop(&mut self) {
        self.enabled = false;
        PORT.store(0, Relaxed);
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.stop();
        if let Some(task) = self.task.take() { task.abort(); }
    }
}

fn bind() -> std::io::Result<(TcpListener, u16)> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    Ok((TcpListener::from_std(listener)?, port))
}

pub async fn select_profile() -> Option<usize> {
    for profile in 0..PROFILES.len() {
        let (listener, port) = bind().ok()?;
        let task = tokio::spawn(serve(listener, Arc::new(AtomicUsize::new(profile))));
        let result = async {
            let client = reqwest::Client::builder()
                .proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).ok()?)
                .timeout(Duration::from_secs(3)).redirect(reqwest::redirect::Policy::none()).build().ok()?;
            let response = client.head("https://music.youtube.com/").send().await.ok()?;
            (response.status().is_success() || response.status().is_redirection()).then_some(profile)
        }.await;
        task.abort();
        if result.is_some() { return result; }
    }
    None
}

async fn serve(listener: TcpListener, profile: Arc<AtomicUsize>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            result = listener.accept(), if connections.len() < 32 => match result {
                Ok((stream, _)) => { connections.spawn(serve_client(stream, profile.load(Relaxed))); }
                Err(_) => break,
            },
            _ = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

fn target(header: &str) -> Option<&str> {
    let mut words = header.lines().next()?.split_ascii_whitespace();
    if words.next()? != "CONNECT" { return None; }
    let authority = words.next()?;
    let host = authority.strip_suffix(":443")?;
    if !host.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')) { return None; }
    let host = host.to_ascii_lowercase();
    ["youtube.com", "googlevideo.com", "youtube-nocookie.com", "ytimg.com"]
        .iter().any(|domain| host == *domain || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.')))
        .then_some(authority)
}

async fn setup(client: &mut TcpStream, profile: usize) -> std::io::Result<TcpStream> {
    let mut header = Vec::with_capacity(256);
    while !header.ends_with(b"\r\n\r\n") && header.len() < 4096 {
        header.push(client.read_u8().await?);
    }
    let host = header.ends_with(b"\r\n\r\n").then(|| std::str::from_utf8(&header).ok().and_then(target)).flatten()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Destination not allowed"))?;
    let mut upstream = TcpStream::connect(host).await?;
    upstream.set_nodelay(true)?;
    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
    let mut first = [0; 8192];
    let length = client.read(&mut first).await?;
    let (offset, delay) = PROFILES[profile.min(PROFILES.len() - 1)];
    let split = offset.min(length);
    upstream.write_all(&first[..split]).await?;
    if length > split {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        upstream.write_all(&first[split..length]).await?;
    }
    Ok(upstream)
}

async fn serve_client(mut client: TcpStream, profile: usize) {
    if let Ok(Ok(mut upstream)) = tokio::time::timeout(Duration::from_secs(8), setup(&mut client, profile)).await {
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn toggle_keeps_the_port_open_for_existing_ytdlp_processes() {
        let mut network = Network::default();
        let rt = tokio::runtime::Handle::current();
        network.start(&rt, 0).unwrap();
        let port = network.port;
        network.stop();
        assert!(proxy().is_none());
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_ok());
        network.start(&rt, 5).unwrap();
        assert_eq!(network.port, port);
    }
    #[test]
    fn restricts_connect_to_youtube_tls() {
        assert_eq!(target("CONNECT Video.Googlevideo.com:443 HTTP/1.1"), Some("Video.Googlevideo.com:443"));
        for request in ["CONNECT notyoutube.com:443 HTTP/1.1", "CONNECT youtube.com:80 HTTP/1.1", "CONNECT youtube.com.evil:443 HTTP/1.1", "GET youtube.com:443 HTTP/1.1"] {
            assert_eq!(target(request), None);
        }
    }

    #[tokio::test]
    #[ignore = "requires live YouTube Music connectivity"]
    async fn live_probe_selects_profile_through_proxy() {
        let profile = select_profile().await.expect("reachable YouTube Music profile");
        eprintln!("Selected network profile {}", profile + 1);
        assert!(profile < PROFILES.len());
    }
}
