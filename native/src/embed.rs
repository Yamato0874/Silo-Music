//! Официальные встроенные плееры (YouTube IFrame API и виджет SoundCloud) в маленьком окне WebView2.
//! Создаётся только когда играет такой трек и уничтожается после: остальное время веб-движка в памяти нет.
//! Караоке в этом режиме рисуется самой страницей поверх клипа (родное окно не может рисовать поверх WebView2).
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use wry::dpi::{LogicalPosition, LogicalSize};
use wry::http::{Request, Response};
use wry::{Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};

#[derive(Default, Clone, Debug)]
pub struct EmbedState {
    pub playing: bool,
    pub pos: f64,
    pub dur: f64,
    pub ended: bool,
    pub error: Option<String>,
    pub ready: bool,
    pub starting: bool,
}

pub struct Embed {
    view: WebView,
    /// скрипты ждут, пока загрузится страница плеера (до этого WebView2 их теряет)
    queue: Vec<String>,
    booted: Arc<std::sync::atomic::AtomicBool>,
    _ctx: WebContext,
    pub st: Arc<Mutex<EmbedState>>,
    pub key: String,
    ready_deadline: Option<std::time::Instant>,
}

// Keep the controller active for audio, but clip its video outside the parent.
// Creating WebView2 invisible can leave playback stuck before its first frame.
const HIDDEN_VIDEO_RECT: [f32; 4] = [-480.0, -270.0, 480.0, 270.0];

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="referrer" content="origin"><style>
html,body{margin:0;height:100%;background:#000;overflow:hidden;font-family:"Segoe UI",sans-serif}
#p,#p iframe{position:absolute;inset:0;width:100%;height:100%;border:0}
#k{position:absolute;left:0;right:0;bottom:0;top:0;pointer-events:none;display:none;overflow:hidden;
 background:linear-gradient(transparent 0%,rgba(0,0,0,.25) 40%,rgba(0,0,0,.65) 100%)}
#kl{position:absolute;left:6%;right:6%;top:50%;transition:transform .45s ease-out;text-align:center}
#kl div{color:rgba(255,255,255,.55);font-size:3.2vh;line-height:1.5;padding:.2em 0;text-shadow:0 2px 8px #000,0 0 2px #000;font-weight:600}
#kl div.on{color:#fff;font-size:4.6vh;}
</style></head><body><div id="p"></div><div id="k"><div id="kl"></div></div><script>
const post=(o)=>window.ipc.postMessage(JSON.stringify(o));
let yt=null,sc=null,scs={pos:0,dur:0,playing:false},kind="",lines=[],cur=-1,vol=80,rate=1,wantPlay=false,serial=0,attempt=0;
function reset(type,v,auto){
  serial++; kind=type; vol=v; rate=1; wantPlay=auto;
  if(yt&&yt.destroy)yt.destroy(); yt=null; sc=null;
  document.getElementById("p").replaceChildren();
  return serial;
}
function startTimer(id){
  const pending=++attempt;
  setTimeout(()=>{if(id===serial&&pending===attempt&&wantPlay&&yt?.getPlayerState?.()!==1)post({t:"err",code:"timeout"});},12000);
}
function tick(){
  if(kind==="yt"&&yt&&yt.getPlayerState){post({t:"s",playing:yt.getPlayerState()===1,pos:yt.getCurrentTime()||0,dur:yt.getDuration()||0});}
  else if(kind==="sc"&&sc){sc.getPosition(p=>scs.pos=p/1000);sc.getDuration(d=>scs.dur=d/1000);post({t:"s",playing:scs.playing,pos:scs.pos,dur:scs.dur});}
  karaoke();
}
setInterval(tick,250);
function pos(){return kind==="yt"&&yt&&yt.getCurrentTime?yt.getCurrentTime():scs.pos;}
function karaoke(){
  if(!lines.length)return;
  const p=pos();let c=-1;for(let i=0;i<lines.length;i++){if(lines[i][0]<=p)c=i;}
  if(c===cur)return;cur=c;
  const box=document.getElementById("kl");[...box.children].forEach((d,i)=>d.className=i===c?"on":"");
  const el=box.children[Math.max(0,c)];if(el)box.style.transform="translateY(-"+(el.offsetTop+el.offsetHeight/2)+"px)";
}
window.setLyrics=(l,on)=>{lines=l||[];cur=-2;const box=document.getElementById("kl");box.innerHTML="";
  for(const [t,s] of lines){const d=document.createElement("div");d.textContent=s||"♪";box.appendChild(d);}
  document.getElementById("k").style.display=on&&lines.length?"block":"none";box.style.transform="translateY(0)";karaoke();};
window.loadYt=(id,start,auto,v)=>{
  const load=reset("yt",v,auto);
  const mk=()=>{
    if(load!==serial)return;
    const frame=document.createElement("iframe");
    frame.referrerPolicy="origin";
    frame.allow="autoplay; encrypted-media; picture-in-picture";
    const params=new URLSearchParams({enablejsapi:"1",origin:location.origin,playsinline:"1",rel:"0",start:String(Math.floor(start||0))});
    frame.src="https://www.youtube.com/embed/"+encodeURIComponent(id)+"?"+params;
    document.getElementById("p").appendChild(frame);
    yt=new YT.Player(frame,{events:{
      onReady:e=>{if(load!==serial)return;if(vol>0)e.target.unMute();e.target.setVolume(vol);e.target.setPlaybackRate(rate);if(wantPlay){e.target.playVideo();startTimer(load);}post({t:"ready"});},
      onStateChange:e=>{if(load!==serial)return;if(e.data===1)attempt++;if(e.data===0){wantPlay=false;post({t:"end"});}},
      onError:e=>{if(load===serial)post({t:"err",code:e.data});},
      onAutoplayBlocked:()=>{if(load===serial){wantPlay=false;post({t:"blocked"});}}
    }});
  };
  if(window.YT&&YT.Player)mk();else{
    window.onYouTubeIframeAPIReady=mk;
    if(!document.getElementById("yt-api")){
      const s=document.createElement("script");s.id="yt-api";s.src="https://www.youtube.com/iframe_api";
      s.onerror=()=>{s.remove();if(kind==="yt")post({t:"err",code:"network"});};document.head.appendChild(s);
    }
  }
};
window.loadSc=(url,v)=>{const load=reset("sc",v,true);scs={pos:0,dur:0,playing:false};
  document.getElementById("p").innerHTML='<iframe id="s" allow="autoplay" src="https://w.soundcloud.com/player/?url='+encodeURIComponent(url)+'&auto_play=true&visual=true"></iframe>';
  const go=()=>{if(load!==serial)return;sc=SC.Widget(document.getElementById("s"));const E=SC.Widget.Events;sc.bind(E.READY,()=>{if(load!==serial)return;sc.setVolume(vol);if(!wantPlay)sc.pause();post({t:"ready"});});
    sc.bind(E.FINISH,()=>{if(load===serial)post({t:"end"});});sc.bind(E.PLAY,()=>{if(load===serial)scs.playing=true;});sc.bind(E.PAUSE,()=>{if(load===serial)scs.playing=false;});sc.bind(E.ERROR,()=>{if(load===serial)post({t:"err",code:0});});};
  if(window.SC)go();else{const s=document.createElement("script");s.src="https://w.soundcloud.com/player/api.js";s.onload=go;document.head.appendChild(s);}};
window.cmd=(c,a)=>{try{
  if(c==="play")wantPlay=true;if(c==="pause"){wantPlay=false;attempt++;}if(c==="vol")vol=a;if(c==="rate")rate=a;
  if(kind==="yt"&&yt){if(c==="play"){if(vol>0)yt.unMute();yt.playVideo();startTimer(serial);}if(c==="pause")yt.pauseVideo();if(c==="seek")yt.seekTo(a,true);if(c==="vol"){vol=a;if(a>0)yt.unMute();yt.setVolume(a);}if(c==="rate")yt.setPlaybackRate(a);}
  if(kind==="sc"&&sc){if(c==="play")sc.play();if(c==="pause")sc.pause();if(c==="seek")sc.seekTo(a*1000);if(c==="vol")sc.setVolume(a);}
}catch(e){}};
post({t:"boot"});
</script></body></html>"#;

impl Embed {
    pub fn new<W: raw_window_handle::HasWindowHandle>(parent: &W, data_dir: std::path::PathBuf) -> Result<Embed, String> {
        let st = Arc::new(Mutex::new(EmbedState::default()));
        let st2 = st.clone();
        let booted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let b2 = booted.clone();
        let mut ctx = WebContext::new(Some(data_dir));
        let view = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_custom_protocol("silo".into(), |_id, _req: Request<Vec<u8>>| {
                Response::builder().header("Content-Type", "text/html; charset=utf-8").body(Cow::Borrowed(PAGE.as_bytes())).unwrap()
            })
            .with_https_scheme(true)
            .with_url("https://silo.app.silo.player.native/player.html")
            .with_autoplay(true)
            .with_background_color((0, 0, 0, 255))
            .with_bounds(rect_of(HIDDEN_VIDEO_RECT))
            .with_focused(false)
            .with_ipc_handler(move |req: Request<String>| {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(req.body()) else { return };
                let mut s = st2.lock().unwrap();
                match v["t"].as_str().unwrap_or("") {
                    "s" => { s.playing = v["playing"].as_bool().unwrap_or(false); if s.playing { s.starting = false; } s.pos = v["pos"].as_f64().unwrap_or(0.0); s.dur = v["dur"].as_f64().unwrap_or(0.0); }
                    "ready" => s.ready = true,
                    "end" => s.ended = true,
                    "blocked" => s.starting = false,
                    "err" => s.error = Some(format!("код {}", v["code"])),
                    "boot" => { s.ready = false; b2.store(true, std::sync::atomic::Ordering::SeqCst); }
                    _ => {}
                }
            })
            .build_as_child(parent)
            .map_err(|e| e.to_string())?;
        Ok(Embed { view, queue: vec![], booted, _ctx: ctx, st, key: String::new(), ready_deadline: None })
    }
    fn js(&mut self, s: &str) {
        if self.booted.load(std::sync::atomic::Ordering::SeqCst) { self.pump(); let _ = self.view.evaluate_script(s); } else { self.queue.push(s.to_string()); }
    }
    /// Отправить отложенные скрипты, когда страница готова (вызывается каждый кадр).
    pub fn pump(&mut self) {
        if self.ready_deadline.is_some() {
            let mut s = self.st.lock().unwrap();
            if s.ready || s.error.is_some() {
                self.ready_deadline = None;
            } else if self.ready_deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                self.ready_deadline = None;
                s.error = Some("тайм-аут запуска".into());
            }
        }
        if self.queue.is_empty() || !self.booted.load(std::sync::atomic::Ordering::SeqCst) { return; }
        for s in std::mem::take(&mut self.queue) { let _ = self.view.evaluate_script(&s); }
    }
    pub fn load_youtube(&mut self, vid: &str, start: f64, autoplay: bool, vol: f32) {
        *self.st.lock().unwrap() = EmbedState { starting: autoplay, ..EmbedState::default() };
        self.ready_deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(15));
        self.key = format!("youtube:{vid}");
        let js = format!("(function w(){{if(window.loadYt)loadYt({},{},{},{});else setTimeout(w,50);}})()", serde_json::to_string(vid).unwrap(), start, autoplay, (vol * 100.0) as i32);
        self.js(&js);
    }
    pub fn load_soundcloud(&mut self, url: &str, vol: f32) {
        *self.st.lock().unwrap() = EmbedState { starting: true, ..EmbedState::default() };
        self.ready_deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(15));
        self.key = format!("sc:{url}");
        let js = format!("(function w(){{if(window.loadSc)loadSc({},{});else setTimeout(w,50);}})()", serde_json::to_string(url).unwrap(), (vol * 100.0) as i32);
        self.js(&js);
    }
    pub fn play(&mut self) { self.st.lock().unwrap().starting = true; self.js("cmd('play')"); }
    pub fn pause(&mut self) { self.st.lock().unwrap().starting = false; self.js("cmd('pause')"); }
    pub fn seek(&mut self, sec: f64) { self.js(&format!("cmd('seek',{sec})")); }
    pub fn volume(&mut self, v: f32) { self.js(&format!("cmd('vol',{})", (v * 100.0) as i32)); }
    pub fn rate(&mut self, r: f32) { self.js(&format!("cmd('rate',{r})")); }
    /// Строки караоке: [(секунда, текст)]; on — показывать ли их поверх клипа.
    pub fn lyrics(&mut self, lines: &[(f64, String)], on: bool) {
        let arr: Vec<(f64, &str)> = lines.iter().map(|(a, b)| (*a, b.as_str())).collect();
        self.js(&format!("(function w(){{if(window.setLyrics)setLyrics({},{});else setTimeout(w,50);}})()", serde_json::to_string(&arr).unwrap(), on));
    }
    pub fn set_rect(&self, r: [f32; 4]) { let _ = self.view.set_bounds(rect_of(r)); }
    pub fn hide_video(&self) { self.set_rect(HIDDEN_VIDEO_RECT); }
}

fn rect_of(r: [f32; 4]) -> Rect {
    Rect { position: LogicalPosition::new(r[0] as f64, r[1] as f64).into(), size: LogicalSize::new(r[2].max(1.0) as f64, r[3].max(1.0) as f64).into() }
}
