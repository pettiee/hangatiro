//! Lejátszó felirattal: a program egy kis helyi webszervert indít (csak ezen a gépen
//! érhető el, 127.0.0.1), és megnyitja a böngészőben a lejátszó oldalt.
//!
//! * YouTube-videónál a YouTube saját beágyazott lejátszója jelenik meg,
//! * saját videó- vagy hangfájlnál a böngésző lejátszója (ugrálható, Range-kérésekkel),
//!
//! és a feliratot az oldal maga rajzolja a videó aljára, a lejátszási időhöz igazítva.
//! Alatta a teljes átirat: bármelyik mondatra kattintva oda ugrik.

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use crate::motor::{self, Szegmens};

#[derive(Clone)]
pub enum Media {
    YouTube { id: String },
    Fajl { utvonal: PathBuf },
}

/// Az átirat aktuális állapota (menet közben is bővülhet).
pub type Adatforras = Arc<dyn Fn() -> (Vec<Szegmens>, bool) + Send + Sync>;

struct Lejatszas {
    cim: String,
    media: Media,
    adat: Adatforras,
}

struct Szerver {
    port: u16,
    token: String,
    aktualis: Arc<Mutex<Option<Lejatszas>>>,
}

static SZERVER: OnceLock<Result<Szerver, String>> = OnceLock::new();

fn szerver() -> Result<&'static Szerver, String> {
    SZERVER
        .get_or_init(|| {
            let figyelo = TcpListener::bind("127.0.0.1:0")
                .map_err(|e| format!("Nem sikerült elindítani a lejátszót: {e}"))?;
            let port = figyelo.local_addr().map_err(|e| e.to_string())?.port();
            // véletlenszerű azonosító az útvonalban, hogy más helyi oldal ne találja ki
            // (az operációs rendszer véletlenforrásából: Macen getentropy, Windowson ProcessPrng)
            let mut veletlen = [0u8; 12];
            getrandom::fill(&mut veletlen)
                .map_err(|e| format!("Nem sikerült elindítani a lejátszót (véletlenszám: {e})"))?;
            let token: String = veletlen.iter().map(|b| format!("{b:02x}")).collect();
            let aktualis: Arc<Mutex<Option<Lejatszas>>> = Arc::new(Mutex::new(None));
            let (a2, t2) = (aktualis.clone(), token.clone());
            std::thread::spawn(move || {
                for kapcsolat in figyelo.incoming().flatten() {
                    let (a3, t3) = (a2.clone(), t2.clone());
                    std::thread::spawn(move || {
                        let _ = kiszolgalas(kapcsolat, &t3, &a3);
                    });
                }
            });
            Ok(Szerver { port, token, aktualis })
        })
        .as_ref()
        .map_err(|e| e.clone())
}

/// Megnyitja a lejátszót a böngészőben.
/// `kezdes`: ha meg van adva, a lejátszás ettől a másodperctől indul.
pub fn megnyitas(cim: &str, media: Media, adat: Adatforras, kezdes: Option<f64>) -> Result<(), String> {
    let sz = szerver()?;
    *sz.aktualis.lock().unwrap() = Some(Lejatszas { cim: cim.to_string(), media, adat });
    let mut url = format!("http://127.0.0.1:{}/{}/", sz.port, sz.token);
    if let Some(t) = kezdes {
        url.push_str(&format!("#t={:.1}", t.max(0.0)));
    }
    bongeszo_megnyitas(&url).map_err(|e| format!("Nem sikerült megnyitni a böngészőt: {e}"))?;
    Ok(())
}

/// Megnyitja a címet az alapértelmezett böngészőben.
fn bongeszo_megnyitas(url: &str) -> std::io::Result<()> {
    let mut parancs = if cfg!(windows) {
        // a „start” a cmd belső parancsa, és a & jelet is értelmezné; ez közvetlenül
        // az alapértelmezett böngészőnek adja át a címet, konzolablak nélkül
        let mut p = std::process::Command::new("rundll32.exe");
        p.arg("url.dll,FileProtocolHandler");
        p
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    parancs.arg(url).spawn().map(|_| ())
}

/// A lejátszó oldal címe (teszteléshez).
#[allow(dead_code)]
pub fn cim_teszthez(cim: &str, media: Media, adat: Adatforras) -> Result<String, String> {
    let sz = szerver()?;
    *sz.aktualis.lock().unwrap() = Some(Lejatszas { cim: cim.to_string(), media, adat });
    Ok(format!("http://127.0.0.1:{}/{}/", sz.port, sz.token))
}

fn mime(ut: &std::path::Path) -> &'static str {
    match ut.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref() {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("flac") => "audio/flac",
        Some("ogg" | "opus") => "audio/ogg",
        Some("aif" | "aiff") => "audio/aiff",
        Some("caf") => "audio/x-caf",
        _ => "application/octet-stream",
    }
}

fn video_e(ut: &std::path::Path) -> bool {
    mime(ut).starts_with("video/")
}

fn valasz(folyam: &mut TcpStream, statusz: &str, tipus: &str, torzs: &[u8]) -> std::io::Result<()> {
    write!(
        folyam,
        "HTTP/1.1 {statusz}\r\nContent-Type: {tipus}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        torzs.len()
    )?;
    folyam.write_all(torzs)
}

fn kiszolgalas(
    mut folyam: TcpStream,
    token: &str,
    aktualis: &Arc<Mutex<Option<Lejatszas>>>,
) -> std::io::Result<()> {
    let mut olvaso = BufReader::new(folyam.try_clone()?);
    let mut elso = String::new();
    olvaso.read_line(&mut elso)?;
    let mut tartomany: Option<String> = None;
    loop {
        let mut sor = String::new();
        if olvaso.read_line(&mut sor)? == 0 || sor == "\r\n" || sor == "\n" {
            break;
        }
        if let Some((k, v)) = sor.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                tartomany = Some(v.trim().to_string());
            }
        }
    }
    let mut reszek = elso.split_whitespace();
    let modszer = reszek.next().unwrap_or("");
    let ut = reszek.next().unwrap_or("").split('?').next().unwrap_or("");
    if modszer != "GET" && modszer != "HEAD" {
        return valasz(&mut folyam, "405 Method Not Allowed", "text/plain", b"");
    }
    let Some(belso) = ut.strip_prefix(&format!("/{token}/")) else {
        return valasz(&mut folyam, "404 Not Found", "text/plain", b"Nincs ilyen oldal.");
    };

    let (cim, media, adat) = {
        let g = aktualis.lock().unwrap();
        match g.as_ref() {
            Some(l) => (l.cim.clone(), l.media.clone(), l.adat.clone()),
            None => return valasz(&mut folyam, "404 Not Found", "text/plain", b"Nincs mit lejatszani."),
        }
    };

    match belso {
        "" => {
            let html = oldal(&cim, &media);
            valasz(&mut folyam, "200 OK", "text/html; charset=utf-8", html.as_bytes())
        }
        "adat.json" => {
            let (szegmensek, kesz) = adat();
            let j = serde_json::json!({
                "kesz": kesz,
                "szegmensek": szegmensek.iter().map(|s| {
                    let mut o = serde_json::json!({
                        "a": s.kezdet_ms as f64 / 1000.0, "b": s.veg_ms as f64 / 1000.0, "t": s.szoveg
                    });
                    // szavak a szókiemeléshez: [kezdet, vég, szöveg]
                    if !s.szavak.is_empty() {
                        o["w"] = s.szavak.iter().map(|w| serde_json::json!([
                            w.kezdet_ms as f64 / 1000.0, w.veg_ms as f64 / 1000.0, w.szoveg
                        ])).collect();
                    }
                    o
                }).collect::<Vec<_>>()
            });
            valasz(&mut folyam, "200 OK", "application/json", j.to_string().as_bytes())
        }
        "felirat.srt" => {
            let (szegmensek, _) = adat();
            let srt = motor::srt(&szegmensek);
            let nev: String = cim.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).collect();
            write!(
                folyam,
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-subrip; charset=utf-8\r\nContent-Disposition: attachment; filename=\"felirat.srt\"; filename*=UTF-8''{}.srt\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                url_kodolas(nev.trim()),
                srt.len()
            )?;
            folyam.write_all(srt.as_bytes())
        }
        "media" => match media {
            Media::Fajl { utvonal } => media_kuldes(&mut folyam, &utvonal, tartomany.as_deref(), modszer == "HEAD"),
            Media::YouTube { .. } => valasz(&mut folyam, "404 Not Found", "text/plain", b""),
        },
        _ => valasz(&mut folyam, "404 Not Found", "text/plain", b"Nincs ilyen oldal."),
    }
}

fn url_kodolas(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Fájl küldése „Range” támogatással (a böngészők így tudnak a videóban ugrálni).
fn media_kuldes(folyam: &mut TcpStream, ut: &std::path::Path, tartomany: Option<&str>, csak_fejlec: bool) -> std::io::Result<()> {
    let Ok(mut fajl) = std::fs::File::open(ut) else {
        return valasz(folyam, "404 Not Found", "text/plain", b"A fajl nem talalhato.");
    };
    let meret = fajl.metadata()?.len();
    let tipus = mime(ut);
    let (eleje, vege, reszleges) = match tartomany.and_then(|t| t.strip_prefix("bytes=")) {
        Some(t) => {
            let (a, b) = t.split_once('-').unwrap_or((t, ""));
            let (eleje, vege) = if a.is_empty() {
                // utolsó N bájt
                let n: u64 = b.parse().unwrap_or(0).min(meret);
                (meret - n, meret.saturating_sub(1))
            } else {
                let eleje: u64 = a.parse().unwrap_or(0);
                let vege: u64 = b.parse().unwrap_or(meret.saturating_sub(1)).min(meret.saturating_sub(1));
                (eleje, vege)
            };
            if eleje >= meret || eleje > vege {
                write!(folyam, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{meret}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                return Ok(());
            }
            (eleje, vege, true)
        }
        None => (0, meret.saturating_sub(1), false),
    };
    let hossz = if meret == 0 { 0 } else { vege - eleje + 1 };
    if reszleges {
        write!(folyam, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {eleje}-{vege}/{meret}\r\n")?;
    } else {
        write!(folyam, "HTTP/1.1 200 OK\r\n")?;
    }
    write!(folyam, "Content-Type: {tipus}\r\nContent-Length: {hossz}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n")?;
    if csak_fejlec || hossz == 0 {
        return Ok(());
    }
    fajl.seek(SeekFrom::Start(eleje))?;
    std::io::copy(&mut fajl.take(hossz), folyam)?;
    Ok(())
}

fn html_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A lejátszó oldal HTML-je.
fn oldal(cim: &str, media: &Media) -> String {
    let (fajta, yt_id, video) = match media {
        Media::YouTube { id } => ("youtube", id.clone(), true),
        Media::Fajl { utvonal } => ("fajl", String::new(), video_e(utvonal)),
    };
    let beallit = serde_json::json!({ "fajta": fajta, "ytId": yt_id, "video": video })
        .to_string()
        .replace("</", "<\\/");
    OLDAL
        .replace("{{BEALLIT}}", &beallit)
        .replace("{{CIM}}", &html_esc(cim))
}

const OLDAL: &str = r##"<!doctype html>
<html lang="hu"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="referrer" content="strict-origin-when-cross-origin">
<title>{{CIM}} – Hangátíró</title>
<style>
:root{--bg:#121316;--panel:#1b1d22;--line:#2b2e36;--ink:#eceef2;--muted:#9aa0ad;--acc:#4f8cff;--cap:28px}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--ink);font:15px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
.wrap{max-width:1100px;margin:0 auto;padding:20px}
h1{font-size:20px;font-weight:650;margin:0 0 14px;letter-spacing:-.01em}
.stage{position:relative;background:#000;border-radius:14px;overflow:hidden;aspect-ratio:16/9;width:100%}
.stage.hang{aspect-ratio:auto;min-height:240px;display:flex;align-items:center;justify-content:center;background:linear-gradient(160deg,#20304f,#2a1f4d)}
.stage iframe,.stage video{position:absolute;inset:0;width:100%;height:100%;border:0;background:#000}
.stage.hang audio{position:absolute;left:16px;right:16px;bottom:14px;width:calc(100% - 32px)}
.cap{position:absolute;left:50%;transform:translateX(-50%);bottom:12%;max-width:86%;text-align:center;pointer-events:none;z-index:5;transition:opacity .15s}
.stage.hang .cap{position:static;transform:none;max-width:90%;margin-bottom:60px}
.cap span{white-space:pre-line;display:inline;background:rgba(0,0,0,.72);color:#fff;font-size:var(--cap);line-height:1.35;padding:.12em .45em;border-radius:6px;-webkit-box-decoration-break:clone;box-decoration-break:clone;font-weight:500;text-shadow:0 1px 2px rgba(0,0,0,.5)}
.stage.hang .cap span{background:none;font-size:calc(var(--cap) * 1.15)}
.cap.ures{opacity:0}
.cap span.szo{display:inline;background:none;padding:0 .1em;margin:0 -.1em;border-radius:.3em;font-size:inherit;line-height:inherit;font-weight:inherit;transition:background-color .08s,color .08s}
.cap span.szo.most{background:#ffd43b;color:#111;text-shadow:none}
.stage:fullscreen{border-radius:0;aspect-ratio:auto;width:100vw;height:100vh}
.stage:-webkit-full-screen{border-radius:0;width:100vw;height:100vh}
.stage:fullscreen .cap{--cap:40px}
.bar{display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin:12px 0 18px}
.bar button,.bar a{background:var(--panel);color:var(--ink);border:1px solid var(--line);border-radius:9px;padding:7px 12px;font:inherit;font-size:14px;cursor:pointer;text-decoration:none}
.bar button:hover,.bar a:hover{border-color:var(--acc)}
.bar .sep{flex:1}
.bar label{color:var(--muted);font-size:14px;display:flex;gap:6px;align-items:center;cursor:pointer}
.allapot{color:var(--muted);font-size:13.5px}
.lista{background:var(--panel);border:1px solid var(--line);border-radius:14px;padding:6px;max-height:46vh;overflow-y:auto}
.sor{display:flex;gap:14px;padding:8px 10px;border-radius:9px;cursor:pointer;align-items:baseline}
.sor:hover{background:#23262d}
.sor span{white-space:pre-line}
.sor.aktiv{background:rgba(79,140,255,.16)}
.sor time{font:13px ui-monospace,SFMono-Regular,Menlo,monospace;color:var(--acc);flex:none;min-width:52px}
.sor.aktiv time{font-weight:700}
.megj{color:var(--muted);font-size:13px;margin-top:10px}
</style></head>
<body><div class="wrap">
<h1>{{CIM}}</h1>
<div class="stage" id="stage"><div class="cap ures" id="cap"><span id="capt"></span></div></div>
<div class="bar">
  <button id="kisebb" title="Kisebb felirat">A−</button><button id="nagyobb" title="Nagyobb felirat">A+</button>
  <label><input type="checkbox" id="felirat" checked> Felirat</label>
  <label><input type="checkbox" id="kovet" checked> Átirat követése</label>
  <label title="Az éppen elhangzó szó kiemelése a feliratban"><input type="checkbox" id="szokiem" checked> Szókiemelés</label>
  <span class="sep"></span>
  <span class="allapot" id="allapot"></span>
  <a href="felirat.srt" download>Felirat letöltése (.srt)</a>
  <button id="teljes">Teljes képernyő felirattal</button>
</div>
<div class="lista" id="lista"></div>
<p class="megj" id="megj"></p>
</div>
<script>
const B = {{BEALLIT}};
const stage = document.getElementById("stage"), cap = document.getElementById("cap"), capt = document.getElementById("capt");
const lista = document.getElementById("lista"), allapot = document.getElementById("allapot");
let szeg = [], kesz = false, aktiv = -1, sorok = [];
let szavak = [], szoAktiv = -1, feliratUjra = false;
let ido = () => 0, ugras = () => {};
// az alkalmazásból kapott kezdőidő (pl. egy összefoglaló-pontra kattintva): #t=123.4
const KEZD = parseFloat((location.hash.match(/t=([\d.]+)/) || [])[1] || "0");

function fmt(t){ t = Math.max(0, Math.floor(t)); const h = Math.floor(t/3600), m = Math.floor(t/60)%60, s = t%60;
  return (h ? h + ":" + String(m).padStart(2,"0") : String(m).padStart(2,"0")) + ":" + String(s).padStart(2,"0"); }

function rajzLista(){
  lista.textContent = ""; sorok = [];
  szeg.forEach((s, i) => {
    const d = document.createElement("div"); d.className = "sor";
    const t = document.createElement("time"); t.textContent = fmt(s.a);
    const x = document.createElement("span"); x.textContent = s.t;
    d.append(t, x); d.onclick = () => ugras(s.a + 0.01);
    lista.appendChild(d); sorok.push(d);
  });
  aktiv = -1;
}

async function frissit(){
  try{
    const r = await fetch("adat.json", {cache:"no-store"}); const j = await r.json();
    const valtozott = j.szegmensek.length !== szeg.length;
    szeg = j.szegmensek; kesz = j.kesz; feliratUjra = true;
    if (valtozott) rajzLista();
    allapot.textContent = kesz ? "" : "Az átírás még tart, a felirat menet közben bővül…";
  }catch(e){ allapot.textContent = "A Hangátíró be van zárva? Az átirat nem frissül."; }
  if (!kesz) setTimeout(frissit, 2000);
}

// az aktuális szegmens megkeresése (bináris kereséssel)
function keres(t){
  let lo = 0, hi = szeg.length - 1, ki = -1;
  while (lo <= hi){ const m = (lo + hi) >> 1; if (szeg[m].a <= t + 0.05){ ki = m; lo = m + 1; } else hi = m - 1; }
  if (ki >= 0 && t > szeg[ki].b + 0.6) return -1;   // szünet: nincs felirat
  return ki;
}

// a felirat kirajzolása; ha ismertek a szavak, mindegyik külön elem, hogy kiemelhető legyen
function feliratRajz(i){
  capt.textContent = ""; szavak = []; szoAktiv = -1;
  if (i < 0) return;
  const s = szeg[i];
  if (!s.w || !document.getElementById("szokiem").checked){ capt.textContent = s.t; return; }
  let pos = 0;
  for (const w of s.w){
    const k = s.t.indexOf(w[2], pos);
    if (k < 0){ capt.textContent = s.t; szavak = []; return; }   // nem egyezik: sima felirat
    if (k > pos) capt.append(s.t.slice(pos, k));
    const e = document.createElement("span"); e.className = "szo"; e.textContent = w[2];
    capt.append(e); szavak.push([w[0], w[1], e]); pos = k + w[2].length;
  }
  if (pos < s.t.length) capt.append(s.t.slice(pos));
}

function ciklus(){
  const t = ido() || 0, i = keres(t);
  if (i !== aktiv){
    if (sorok[aktiv]) sorok[aktiv].classList.remove("aktiv");
    aktiv = i;
    if (sorok[i]){
      sorok[i].classList.add("aktiv");
      if (document.getElementById("kovet").checked){
        const r = sorok[i].offsetTop - lista.offsetTop - lista.clientHeight/3;
        lista.scrollTo({top: r, behavior: "smooth"});
      }
    }
    feliratUjra = true;
  }
  if (feliratUjra){ feliratUjra = false; feliratRajz(i); }
  // a most elhangzó szó kiemelése (a szavak a következő szó kezdetéig tartanak)
  let j = -1;
  for (let k = 0; k < szavak.length; k++){ if (szavak[k][0] <= t + 0.03) j = k; else break; }
  if (j >= 0 && t > szavak[j][1] + 0.3) j = -1;
  if (j !== szoAktiv){
    if (szavak[szoAktiv]) szavak[szoAktiv][2].classList.remove("most");
    if (szavak[j]) szavak[j][2].classList.add("most");
    szoAktiv = j;
  }
  cap.classList.toggle("ures", !(i >= 0 && document.getElementById("felirat").checked));
  requestAnimationFrame(ciklus);
}

// lejátszó
if (B.fajta === "youtube"){
  const d = document.createElement("div"); d.id = "yt"; stage.prepend(d);
  window.onYouTubeIframeAPIReady = () => {
    const p = new YT.Player("yt", { videoId: B.ytId,
      playerVars: { playsinline: 1, rel: 0, fs: 0, cc_load_policy: 0, iv_load_policy: 3, origin: location.origin, start: Math.floor(KEZD) },
      events: { onReady: () => { ytFeliratKi(); if (KEZD > 0) { p.seekTo(KEZD, true); p.playVideo(); } },
        // a YouTube saját feliratát kikapcsoljuk (a lejátszás indulásakor töltődik be), különben
        // két felirat látszana egymáson; a cc_load_policy: 0 ezt nem tiltja, ha a néző fiókjában be van kapcsolva
        onStateChange: e => { if (e.data === 1) ytFeliratKi(); },
        onApiChange: () => ytFeliratKi(), onError: e => { document.getElementById("megj").textContent =
        "A YouTube nem engedi ezt a videót beágyazva lejátszani (hibakód: " + e.data + "). Az átirat és a felirat letöltése ettől még működik."; } } });
    function ytFeliratKi(){ try { p.setOption("captions", "track", {}); p.unloadModule("captions"); p.unloadModule("cc"); } catch (_) {} }
    ido = () => (p.getCurrentTime ? p.getCurrentTime() : 0);
    ugras = t => { p.seekTo(t, true); p.playVideo(); };
  };
  const s = document.createElement("script"); s.src = "https://www.youtube.com/iframe_api"; document.head.appendChild(s);
  document.getElementById("megj").textContent = "Tipp: a „Teljes képernyő felirattal” gombbal a felirat teljes képernyőn is látszik.";
} else {
  const v = document.createElement(B.video ? "video" : "audio");
  v.src = "media"; v.controls = true; v.playsInline = true; v.preload = "metadata";
  // a beépített teljes képernyő eltakarná a feliratot: helyette a saját gombunk van
  v.setAttribute("controlslist", "nofullscreen"); v.disablePictureInPicture = true;
  v.addEventListener("dblclick", e => { e.preventDefault(); document.getElementById("teljes").click(); });
  if (!B.video) stage.classList.add("hang");
  stage.prepend(v);
  ido = () => v.currentTime;
  ugras = t => { v.currentTime = t; v.play(); };
  if (KEZD > 0) v.addEventListener("loadedmetadata", () => { v.currentTime = KEZD; v.play().catch(() => {}); }, { once: true });
  v.addEventListener("error", () => { document.getElementById("megj").textContent =
    "A böngésző nem tudja lejátszani ezt a fájlformátumot. Az mp4, mov, m4a, mp3 és wav fájlok biztosan működnek."; });
  if (B.video) document.getElementById("megj").textContent = "Tipp: a „Teljes képernyő felirattal” gombbal a felirat teljes képernyőn is látszik.";
}

// feliratméret (megjegyzi)
let meret = parseFloat(localStorage.getItem("hangatiro.cap") || "28");
const meretAll = () => { document.documentElement.style.setProperty("--cap", meret + "px"); try{ localStorage.setItem("hangatiro.cap", meret); }catch(e){} };
document.getElementById("kisebb").onclick = () => { meret = Math.max(14, meret - 3); meretAll(); };
document.getElementById("nagyobb").onclick = () => { meret = Math.min(64, meret + 3); meretAll(); };
meretAll();
// szókiemelés be/ki (megjegyzi)
const szk = document.getElementById("szokiem");
try{ szk.checked = localStorage.getItem("hangatiro.szokiem") !== "0"; }catch(e){}
szk.onchange = () => { feliratUjra = true; try{ localStorage.setItem("hangatiro.szokiem", szk.checked ? "1" : "0"); }catch(e){} };
document.getElementById("teljes").onclick = () => {
  if (document.fullscreenElement || document.webkitFullscreenElement){
    (document.exitFullscreen || document.webkitExitFullscreen).call(document);
  } else (stage.requestFullscreen || stage.webkitRequestFullscreen).call(stage);
};

frissit(); requestAnimationFrame(ciklus);
</script>
</body></html>
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn kerdes(url_ut: &str, fejlec: &str) -> (String, Vec<u8>) {
        let sz = szerver().unwrap();
        let mut f = TcpStream::connect(("127.0.0.1", sz.port)).unwrap();
        write!(f, "GET {url_ut} HTTP/1.1\r\nHost: x\r\n{fejlec}\r\n").unwrap();
        let mut v = Vec::new();
        f.read_to_end(&mut v).unwrap();
        let hatar = v.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8_lossy(&v[..hatar]).to_string(), v[hatar + 4..].to_vec())
    }

    #[test]
    fn szerver_oldal_adat_es_range() {
        let ut = std::env::temp_dir().join("hangatiro_teszt.mp4");
        std::fs::write(&ut, (0..1000u32).map(|i| (i % 251) as u8).collect::<Vec<_>>()).unwrap();
        let szeg = vec![Szegmens { szavak: Vec::new(), kezdet_ms: 1500, veg_ms: 3000, szoveg: "Szia </script>".into() }];
        let url = cim_teszthez("Próba <b>", Media::Fajl { utvonal: ut.clone() }, Arc::new(move || (szeg.clone(), true))).unwrap();
        let tok = url.split('/').nth(3).unwrap().to_string();

        let (f, t) = kerdes(&format!("/{tok}/"), "");
        assert!(f.starts_with("HTTP/1.1 200"));
        let html = String::from_utf8(t).unwrap();
        assert!(html.contains("Próba &lt;b&gt;"));
        assert!(html.contains(r#""fajta":"fajl""#) && html.contains(r#""video":true"#));

        let (_, t) = kerdes(&format!("/{tok}/adat.json"), "");
        let j: serde_json::Value = serde_json::from_slice(&t).unwrap();
        assert_eq!(j["szegmensek"][0]["a"], 1.5);
        assert_eq!(j["szegmensek"][0]["t"], "Szia </script>");
        assert_eq!(j["kesz"], true);

        let (f, t) = kerdes(&format!("/{tok}/media"), "Range: bytes=100-199\r\n");
        assert!(f.starts_with("HTTP/1.1 206"), "{f}");
        assert!(f.contains("Content-Range: bytes 100-199/1000"));
        assert_eq!(t.len(), 100);
        assert_eq!(t[0], 100);

        let (f, t) = kerdes(&format!("/{tok}/media"), "Range: bytes=-10\r\n");
        assert!(f.contains("bytes 990-999/1000"));
        assert_eq!(t.len(), 10);

        let (f, _) = kerdes(&format!("/{tok}/media"), "Range: bytes=5000-\r\n");
        assert!(f.starts_with("HTTP/1.1 416"));

        let (f, t) = kerdes(&format!("/{tok}/felirat.srt"), "");
        assert!(f.starts_with("HTTP/1.1 200"));
        assert!(String::from_utf8(t).unwrap().contains("00:00:01,500 --> 00:00:03,000"));

        // rossz azonosító: nincs hozzáférés
        let (f, _) = kerdes("/rossz/media", "");
        assert!(f.starts_with("HTTP/1.1 404"));
    }
}
