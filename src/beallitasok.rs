//! A beállítások (és a Groq API-kulcs) mentése a gépen:
//! ~/Library/Application Support/Hangatiro/beallitasok.json (Macen),
//! %APPDATA%\\Hangatiro\\beallitasok.json (Windowson).
//! Macen a fájlt csak a felhasználó olvashatja (0600); Windowson az %APPDATA%
//! mappa eleve csak a felhasználóé.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Beallitasok {
    /// true: Groq felhő, false: helyi feldolgozás
    pub groq: bool,
    pub groq_kulcs: String,
    pub groq_modell: usize,
    pub helyi_modell: usize,
    pub nyelv: usize,
    pub idobelyegek: bool,
    /// a fordítás célnyelve (forditas::NYELVEK indexe)
    pub forditas_nyelv: usize,
    /// saját szótár: nevek, szakszavak vesszővel elválasztva
    pub szotar: String,
    /// feliratszabványos tördelés (2 × 42 karakter) az SRT-ben és a lejátszóban
    pub tordeles: bool,
    /// több fájl átírásakor automatikus mentés a fájlok mellé
    pub koteg_txt: bool,
    pub koteg_srt: bool,
    /// diktáláskor a szöveget az aktív programba is beírjuk (különben csak az ablakban jelenik meg)
    pub dikt_beiras: bool,
}

impl Default for Beallitasok {
    fn default() -> Self {
        Beallitasok {
            groq: false,
            groq_kulcs: String::new(),
            groq_modell: 0,
            helyi_modell: crate::modellek::ALAP_MODELL,
            nyelv: 0,
            idobelyegek: true,
            forditas_nyelv: 0,
            szotar: String::new(),
            tordeles: true,
            koteg_txt: true,
            koteg_srt: true,
            dikt_beiras: true,
        }
    }
}

fn utvonal() -> PathBuf {
    crate::modellek::program_mappa().join("beallitasok.json")
}

pub fn betoltes() -> Beallitasok {
    std::fs::read_to_string(utvonal())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn mentes(b: &Beallitasok) {
    let ut = utvonal();
    if let Some(m) = ut.parent() {
        let _ = std::fs::create_dir_all(m);
    }
    if let Ok(s) = serde_json::to_string_pretty(b) {
        let _ = std::fs::write(&ut, s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&ut, std::fs::Permissions::from_mode(0o600));
        }
    }
}
