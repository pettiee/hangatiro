//! YouTube-videók hangjának letöltése a yt-dlp segítségével.
//!
//! A yt-dlp egy ingyenes, nyílt forrású letöltő. Első használatkor a program letölti
//! a hivatalos GitHub-kiadásból a saját mappájába; ha egy letöltés nem sikerül
//! (a YouTube gyakran változik), egyszer frissíti magát, és újrapróbálja.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Letoltott {
    pub id: String,
    pub cim: String,
    pub fajl: PathBuf,
}

/// Ha a szöveg YouTube-link, visszaadja teljes https-címként.
pub fn youtube_link(szoveg: &str) -> Option<String> {
    let s = szoveg.trim();
    let teljes = if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else {
        format!("https://{s}")
    };
    let gazda = teljes.split("://").nth(1)?.split(['/', '?', '#']).next()?.to_lowercase();
    let gazda = gazda.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    if (gazda == "youtube.com" || gazda == "youtu.be" || gazda == "youtube-nocookie.com")
        && !teljes.contains(char::is_whitespace)
    {
        Some(teljes)
    } else {
        None
    }
}

fn ytdlp_utvonal() -> PathBuf {
    if let Some(p) = std::env::var_os("HANGATIRO_YTDLP") {
        return PathBuf::from(p); // teszteléshez
    }
    let nev = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    crate::modellek::program_mappa().join(nev)
}

/// A yt-dlp indítása. Windowson konzolablak nélkül (a Hangátíró ablakos program,
/// különben minden letöltésnél felvillanna egy fekete ablak), és UTF-8 kimenettel,
/// hogy az ékezetes címek és mappanevek épen jöjjenek át.
fn ytdlp_parancs(ytdlp: &Path) -> Command {
    #[allow(unused_mut)] // csak Windowson módosítjuk
    let mut c = Command::new(ytdlp);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
        c.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
        c.args(["--encoding", "utf-8"]);
    }
    c
}

/// Letölti a yt-dlp-t, ha még nincs meg.
fn ytdlp_biztositas(allapot: &dyn Fn(&str)) -> Result<PathBuf, String> {
    let ut = ytdlp_utvonal();
    if ut.is_file() {
        return Ok(ut);
    }
    allapot("A YouTube-letöltő (yt-dlp) letöltése, csak első alkalommal…");
    let fajlnev = if cfg!(windows) {
        "yt-dlp.exe"
    } else if cfg!(target_os = "macos") {
        "yt-dlp_macos"
    } else {
        "yt-dlp_linux"
    };
    let url = format!("https://github.com/yt-dlp/yt-dlp/releases/latest/download/{fajlnev}");
    let valasz = ureq::get(&url)
        .call()
        .map_err(|e| format!("Nem sikerült letölteni a YouTube-letöltőt. Van internet? ({e})"))?;
    let mut adat = Vec::new();
    valasz
        .into_body()
        .into_with_config()
        .limit(200 * 1024 * 1024)
        .reader()
        .read_to_end(&mut adat)
        .map_err(|e| format!("Megszakadt a YouTube-letöltő letöltése: {e}"))?;
    if adat.len() < 1_000_000 {
        return Err("A YouTube-letöltő letöltése hiányos lett. Próbáld újra.".into());
    }
    if let Some(m) = ut.parent() {
        std::fs::create_dir_all(m).map_err(|e| format!("Nem sikerült mappát létrehozni: {e}"))?;
    }
    let resz = ut.with_extension("resz");
    std::fs::File::create(&resz)
        .and_then(|mut f| f.write_all(&adat))
        .map_err(|e| format!("Nem sikerült menteni a YouTube-letöltőt: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&resz, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Nem sikerült futtathatóvá tenni a YouTube-letöltőt: {e}"))?;
    }
    std::fs::rename(&resz, &ut).map_err(|e| format!("Nem sikerült menteni a YouTube-letöltőt: {e}"))?;
    Ok(ut)
}

/// A yt-dlp hibaüzenetéből érthető magyar szöveg.
fn hiba_magyarul(uzenet: &str) -> String {
    let u = uzenet.to_lowercase();
    if u.contains("private video") {
        "Ez a videó privát, nem tölthető le.".into()
    } else if u.contains("sign in to confirm your age") || u.contains("age-restricted") {
        "Ez a videó korhatáros, bejelentkezés nélkül nem tölthető le.".into()
    } else if u.contains("sign in to confirm") || u.contains("not a bot") {
        "A YouTube most nem engedi a letöltést (robotnak nézte). Próbáld újra pár perc múlva.".into()
    } else if u.contains("video unavailable") || u.contains("not available") {
        "Ez a videó nem érhető el (törölték, vagy ebben az országban nem nézhető).".into()
    } else if u.contains("live event") || u.contains("is live") || u.contains("premieres in") {
        "Élő adást vagy még el nem kezdődött premiert nem lehet letölteni.".into()
    } else if u.contains("unsupported url") || u.contains("not a valid url") || u.contains("incomplete youtube id") {
        "Ez nem érvényes YouTube-videó link.".into()
    } else if u.contains("unable to download") || u.contains("urlopen error") || u.contains("timed out") {
        "Nem sikerült elérni a YouTube-ot. Van internet?".into()
    } else {
        let utolso = uzenet.lines().rev().find(|l| l.contains("ERROR")).unwrap_or(uzenet).trim();
        format!("A YouTube-letöltés nem sikerült: {utolso}")
    }
}

/// Egyszeri letöltési kísérlet.
fn letoltes_egyszer(
    ytdlp: &Path,
    url: &str,
    cel_mappa: &Path,
    haladas: &dyn Fn(f32),
    leallitas: &Arc<AtomicBool>,
) -> Result<Letoltott, String> {
    let mut gyerek = ytdlp_parancs(ytdlp)
        .args([
            "--no-playlist",
            "--newline",
            "--no-colors",
            "--no-simulate",
            "--progress",
            "--progress-template",
            "download:HANGATIRO_PROG %(progress._percent_str)s",
            "--print",
            "before_dl:HANGATIRO_INFO %(id)s|%(title)s",
            "--print",
            "after_move:HANGATIRO_FILE %(filepath)s",
            "-f",
            "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/best[ext=mp4]/bestaudio/best",
            "-o",
        ])
        .arg(cel_mappa.join("%(id)s.%(ext)s"))
        .arg("--")
        .arg(url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Nem sikerült elindítani a YouTube-letöltőt: {e}"))?;

    // a hibakimenetet külön szálon gyűjtjük, hogy ne akadjon el a folyamat
    let mut stderr = gyerek.stderr.take().unwrap();
    let hibak = std::thread::spawn(move || {
        // nem UTF-8 bájtok esetén se vesszen el az egész hibaüzenet
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });

    let mut id = String::new();
    let mut cim = String::new();
    let mut fajl: Option<PathBuf> = None;
    let stdout = gyerek.stdout.take().unwrap();
    for sor in BufReader::new(stdout).split(b'\n') {
        if leallitas.load(Ordering::Relaxed) {
            let _ = gyerek.kill();
            let _ = gyerek.wait();
            return Err("Leállítva.".into());
        }
        let Ok(sor) = sor else { break };
        let sor = String::from_utf8_lossy(&sor);
        let sor = sor.trim_end_matches('\r');
        if let Some(p) = sor.strip_prefix("HANGATIRO_PROG ") {
            if let Ok(v) = p.trim().trim_end_matches('%').trim().parse::<f32>() {
                haladas(v.clamp(0.0, 100.0));
            }
        } else if let Some(i) = sor.strip_prefix("HANGATIRO_INFO ") {
            if let Some((a, b)) = i.split_once('|') {
                id = a.trim().to_string();
                cim = b.trim().to_string();
            }
        } else if let Some(f) = sor.strip_prefix("HANGATIRO_FILE ") {
            fajl = Some(PathBuf::from(f.trim()));
        }
    }
    let statusz = gyerek.wait().map_err(|e| format!("A YouTube-letöltő hibája: {e}"))?;
    let hibakimenet = hibak.join().unwrap_or_default();
    if !statusz.success() {
        return Err(hiba_magyarul(&hibakimenet));
    }
    let fajl = fajl
        .filter(|f| f.is_file())
        .ok_or_else(|| "A YouTube-letöltő nem adott vissza fájlt.".to_string())?;
    if cim.is_empty() {
        cim = id.clone();
    }
    Ok(Letoltott { id, cim, fajl })
}

/// Letölti a YouTube-videó hangját egy ideiglenes mappába.
///
/// * `allapot`: szöveges állapot a felületnek
/// * `haladas`: letöltési százalék
pub fn hang_letoltes(
    url: &str,
    allapot: &dyn Fn(&str),
    haladas: &dyn Fn(f32),
    leallitas: &Arc<AtomicBool>,
) -> Result<Letoltott, String> {
    let ytdlp = ytdlp_biztositas(allapot)?;
    let cel = std::env::temp_dir().join("hangatiro-youtube");
    std::fs::create_dir_all(&cel).map_err(|e| format!("Nem sikerült ideiglenes mappát létrehozni: {e}"))?;

    allapot("Hang letöltése a YouTube-ról…");
    match letoltes_egyszer(&ytdlp, url, &cel, haladas, leallitas) {
        Ok(l) => Ok(l),
        Err(e) if leallitas.load(Ordering::Relaxed) => Err(e),
        // végleges hibáknál (privát, törölt, korhatáros, rossz link) a frissítés nem segít
        Err(e) if !e.starts_with("A YouTube-letöltés nem sikerült") && !e.contains("robot") => Err(e),
        Err(elso_hiba) => {
            // a YouTube gyakran változik: frissítjük a yt-dlp-t, és még egyszer megpróbáljuk
            allapot("A YouTube-letöltő frissítése…");
            let frissult = ytdlp_parancs(&ytdlp)
                .arg("-U")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !frissult {
                return Err(elso_hiba);
            }
            allapot("Hang letöltése a YouTube-ról (második próbálkozás)…");
            letoltes_egyszer(&ytdlp, url, &cel, haladas, leallitas)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linkek() {
        assert_eq!(
            youtube_link(" https://www.youtube.com/watch?v=abc123 ").as_deref(),
            Some("https://www.youtube.com/watch?v=abc123")
        );
        assert_eq!(youtube_link("youtu.be/abc").as_deref(), Some("https://youtu.be/abc"));
        assert!(youtube_link("https://m.youtube.com/shorts/xyz").is_some());
        assert!(youtube_link("https://music.youtube.com/watch?v=1").is_some());
        assert!(youtube_link("https://vimeo.com/123").is_none());
        assert!(youtube_link("https://notyoutube.com/x").is_none());
        assert!(youtube_link("hello").is_none());
    }

    #[test]
    fn hibauzenetek() {
        assert!(hiba_magyarul("ERROR: [youtube] x: Private video. Sign in").contains("privát"));
        assert!(hiba_magyarul("ERROR: Sign in to confirm you're not a bot").contains("robot"));
        assert!(hiba_magyarul("ERROR: valami\nERROR: más").contains("ERROR: más"));
    }
}
