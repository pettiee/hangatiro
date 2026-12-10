//! A Whisper modellek listája, helye a gépen és letöltése.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Modell {
    pub nev: &'static str,
    pub leiras: &'static str,
    pub fajl: &'static str,
    pub meret_mb: u32,
}

/// A választható modellek. A nagyobb pontosabb (főleg magyarul), de lassabb.
pub const MODELLEK: [Modell; 6] = [
    Modell {
        nev: "Gyors",
        leiras: "kicsi, gyors, magyarul pontatlanabb",
        fajl: "ggml-base.bin",
        meret_mb: 148,
    },
    Modell {
        nev: "Közepes",
        leiras: "jó egyensúly",
        fajl: "ggml-small.bin",
        meret_mb: 488,
    },
    Modell {
        nev: "Pontos (ajánlott)",
        leiras: "large-v3-turbo, tömörített: pontos és gyors",
        fajl: "ggml-large-v3-turbo-q5_0.bin",
        meret_mb: 574,
    },
    Modell {
        nev: "Pontos, teljes",
        leiras: "large-v3-turbo, tömörítés nélkül",
        fajl: "ggml-large-v3-turbo.bin",
        meret_mb: 1624,
    },
    Modell {
        nev: "Legpontosabb, tömörített",
        leiras: "large-v3 (mint a Groq legjobbja), lassabb; 8 GB memóriához",
        fajl: "ggml-large-v3-q5_0.bin",
        meret_mb: 1081,
    },
    Modell {
        nev: "Legpontosabb",
        leiras: "large-v3, teljes méret (mint a Groq legjobbja), a leglassabb; 16 GB memória ajánlott",
        fajl: "ggml-large-v3.bin",
        meret_mb: 3095,
    },
];

pub const ALAP_MODELL: usize = 2;

const FORRAS: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";

/// A program saját mappája (beállítások, yt-dlp, modellek):
/// * Macen: ~/Library/Application Support/Hangatiro
/// * Windowson: %APPDATA%\\Hangatiro
/// * máshol: ~/.local/share/Hangatiro
pub fn program_mappa() -> PathBuf {
    let alap = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| {
            sajat_mappa().join("AppData").join("Roaming")
        })
    } else if cfg!(target_os = "macos") {
        sajat_mappa().join("Library").join("Application Support")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| sajat_mappa().join(".local").join("share"))
    };
    alap.join("Hangatiro")
}

/// A felhasználó saját mappája (Macen HOME, Windowson USERPROFILE).
pub fn sajat_mappa() -> PathBuf {
    let valtozo = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(valtozo)
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| ".".into())
}

/// A modellek mappája a program mappáján belül.
pub fn mappa() -> PathBuf {
    program_mappa().join("modellek")
}

pub fn utvonal(m: &Modell) -> PathBuf {
    mappa().join(m.fajl)
}

pub fn letoltve(m: &Modell) -> bool {
    utvonal(m).is_file()
}

/// Letölti a modellt. A `haladas` (letöltött bájt, teljes méret) párt kap.
/// Előbb .resz fájlba ment, és csak a végén nevezi át, így félbeszakadt
/// letöltés nem marad használható modellnek látszó fájlként.
pub fn letoltes(
    m: &Modell,
    mut haladas: impl FnMut(u64, u64),
    leallitas: Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(mappa())
        .map_err(|e| format!("Nem sikerült létrehozni a modellek mappáját: {e}"))?;
    let cel = utvonal(m);
    let resz = cel.with_extension("resz");

    let valasz = ureq::get(&format!("{FORRAS}{}", m.fajl))
        .call()
        .map_err(|e| format!("Nem sikerült elérni a letöltési szervert. Van internet? ({e})"))?;
    let teljes: u64 = valasz
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(m.meret_mb as u64 * 1_000_000);

    let mut olvaso = valasz.into_body().into_reader();
    let mut fajl =
        std::fs::File::create(&resz).map_err(|e| format!("Nem sikerült írni a lemezre: {e}"))?;
    let mut puffer = vec![0u8; 1 << 16];
    let mut kesz: u64 = 0;
    loop {
        if leallitas.load(Ordering::Relaxed) {
            drop(fajl);
            let _ = std::fs::remove_file(&resz);
            return Err("A letöltés leállítva.".into());
        }
        let n = olvaso
            .read(&mut puffer)
            .map_err(|e| format!("Megszakadt a letöltés: {e}"))?;
        if n == 0 {
            break;
        }
        fajl.write_all(&puffer[..n])
            .map_err(|e| format!("Nem sikerült írni a lemezre (van elég hely?): {e}"))?;
        kesz += n as u64;
        haladas(kesz, teljes);
    }
    fajl.flush().ok();
    drop(fajl);
    if kesz < 1_000_000 {
        let _ = std::fs::remove_file(&resz);
        return Err("A letöltött fájl hiányos. Próbáld újra.".into());
    }
    std::fs::rename(&resz, &cel).map_err(|e| format!("Nem sikerült menteni a modellt: {e}"))?;
    Ok(cel)
}
