//! Átírás a Groq felhőszolgáltatással (OpenAI-kompatibilis Whisper API).
//!
//! A hangot 16 kHz-es monó WAV darabokra vágjuk (csendes pontokon), és darabonként
//! töltjük fel, így a Groq fájlméret-korlátja (ingyenes keretben 25 MB) nem gond.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::motor::{HaladasFv, MINTAVETEL, Szegmens, SzegmensFv, Szo};

pub struct GroqModell {
    pub azonosito: &'static str,
    pub nev: &'static str,
    pub leiras: &'static str,
}

pub const MODELLEK: [GroqModell; 2] = [
    GroqModell {
        azonosito: "whisper-large-v3",
        nev: "Legpontosabb (large-v3)",
        leiras: "a legjobb minőség, magyarul is",
    },
    GroqModell {
        azonosito: "whisper-large-v3-turbo",
        nev: "Gyors (large-v3-turbo)",
        leiras: "gyorsabb és olcsóbb, alig pontatlanabb",
    },
];

/// Egy feltöltött darab legnagyobb hossza. 10 perc 16 kHz-es 16 bites monó WAV-ban
/// kb. 19 MB, ami az ingyenes keret 25 MB-os korlátja alatt marad.
const DARAB_MP: usize = 600;

fn alap_url() -> String {
    std::env::var("HANGATIRO_GROQ_URL")
        .unwrap_or_else(|_| "https://api.groq.com/openai/v1/audio/transcriptions".into())
}

/// 16 bites PCM WAV fájl a mintákból.
pub fn wav(mintak: &[f32]) -> Vec<u8> {
    let adat_meret = (mintak.len() * 2) as u32;
    let mut ki = Vec::with_capacity(44 + adat_meret as usize);
    ki.extend_from_slice(b"RIFF");
    ki.extend_from_slice(&(36 + adat_meret).to_le_bytes());
    ki.extend_from_slice(b"WAVEfmt ");
    ki.extend_from_slice(&16u32.to_le_bytes()); // fmt blokk mérete
    ki.extend_from_slice(&1u16.to_le_bytes()); // PCM
    ki.extend_from_slice(&1u16.to_le_bytes()); // 1 csatorna
    ki.extend_from_slice(&MINTAVETEL.to_le_bytes());
    ki.extend_from_slice(&(MINTAVETEL * 2).to_le_bytes()); // bájt/mp
    ki.extend_from_slice(&2u16.to_le_bytes()); // blokkméret
    ki.extend_from_slice(&16u16.to_le_bytes()); // bit/minta
    ki.extend_from_slice(b"data");
    ki.extend_from_slice(&adat_meret.to_le_bytes());
    for &m in mintak {
        let v = (m.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        ki.extend_from_slice(&v.to_le_bytes());
    }
    ki
}

/// Darabhatárok (minta-indexek). Egy darab legfeljebb `max_mp` másodperc; a vágás
/// az utolsó 30 másodperc legcsendesebb 0,1 mp-es pontjára esik, hogy ne vágjunk szó közepébe.
pub fn darabolas(hossz: usize, mintak: &[f32], max_mp: usize) -> Vec<(usize, usize)> {
    let max = max_mp * MINTAVETEL as usize;
    let keres = (30 * MINTAVETEL as usize).min(max / 2);
    let ablak = MINTAVETEL as usize / 10;
    let mut ki = Vec::new();
    let mut eleje = 0;
    while hossz - eleje > max {
        let hatar = eleje + max;
        let mut legjobb = hatar;
        let mut legkisebb = f32::MAX;
        let mut i = hatar - keres;
        while i + ablak <= hatar {
            let e: f32 = mintak[i..i + ablak].iter().map(|v| v * v).sum();
            if e < legkisebb {
                legkisebb = e;
                legjobb = i + ablak / 2;
            }
            i += ablak / 2;
        }
        ki.push((eleje, legjobb));
        eleje = legjobb;
    }
    ki.push((eleje, hossz));
    ki
}

/// multipart/form-data kérés törzse.
fn multipart(hatar: &str, mezok: &[(&str, &str)], wav_adat: &[u8]) -> Vec<u8> {
    let mut ki = Vec::with_capacity(wav_adat.len() + 1024);
    for (nev, ertek) in mezok {
        ki.extend_from_slice(
            format!("--{hatar}\r\nContent-Disposition: form-data; name=\"{nev}\"\r\n\r\n{ertek}\r\n")
                .as_bytes(),
        );
    }
    ki.extend_from_slice(
        format!(
            "--{hatar}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"hang.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    ki.extend_from_slice(wav_adat);
    ki.extend_from_slice(format!("\r\n--{hatar}--\r\n").as_bytes());
    ki
}

/// A Groq „verbose_json” válaszából a szegmensek, `eltolas_ms`-mal eltolva.
pub fn valasz_feldolgozas(json: &str, eltolas_ms: i64) -> Result<Vec<Szegmens>, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "A Groq válasza érthetetlen volt.".to_string())?;
    let mut ki = Vec::new();
    if let Some(szegek) = v.get("segments").and_then(|s| s.as_array()) {
        for s in szegek {
            let szoveg = s.get("text").and_then(|t| t.as_str()).unwrap_or("").trim();
            if szoveg.is_empty() {
                continue;
            }
            let mp = |k: &str| s.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
            ki.push(Szegmens { szavak: Vec::new(),
                kezdet_ms: eltolas_ms + (mp("start") * 1000.0).round() as i64,
                veg_ms: eltolas_ms + (mp("end") * 1000.0).round() as i64,
                szoveg: szoveg.to_string(),
            });
        }
        szavak_szetosztasa(&mut ki, v.get("words").and_then(|w| w.as_array()), eltolas_ms);
    } else if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
        // szegmensek nélküli válasz: egy darabként
        if !t.trim().is_empty() {
            ki.push(Szegmens { szavak: Vec::new(), kezdet_ms: eltolas_ms, veg_ms: eltolas_ms, szoveg: t.trim().to_string() });
        }
    }
    Ok(ki)
}

/// A Groq külön listában adja a szavakat: mindegyik ahhoz a szegmenshez kerül, amelynek
/// idejébe a közepe esik (ha egyikbe sem, a legközelebbihez).
fn szavak_szetosztasa(szegek: &mut [Szegmens], szavak: Option<&Vec<serde_json::Value>>, eltolas_ms: i64) {
    let Some(szavak) = szavak else { return };
    if szegek.is_empty() {
        return;
    }
    let mut j = 0;
    for w in szavak {
        let szoveg = w.get("word").and_then(|x| x.as_str()).unwrap_or("").trim();
        if szoveg.is_empty() {
            continue;
        }
        let mp = |k: &str| eltolas_ms + (w.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0) * 1000.0).round() as i64;
        let (kezdet_ms, veg_ms) = (mp("start"), mp("end"));
        let kozep = (kezdet_ms + veg_ms) / 2;
        // a szegmensek időrendben vannak: csak előre lépünk
        while j + 1 < szegek.len() && kozep >= szegek[j + 1].kezdet_ms {
            j += 1;
        }
        szegek[j].szavak.push(Szo { kezdet_ms, veg_ms, szoveg: szoveg.to_string() });
    }
    // a kiemelés folyamatos legyen: minden szó a következő kezdetéig tart
    for s in szegek.iter_mut() {
        for i in 0..s.szavak.len().saturating_sub(1) {
            s.szavak[i].veg_ms = s.szavak[i + 1].kezdet_ms.max(s.szavak[i].kezdet_ms);
        }
        if let Some(u) = s.szavak.last_mut() {
            u.veg_ms = u.veg_ms.max(s.veg_ms);
        }
    }
}

/// Hibaüzenet a Groq válaszából, magyarul.
fn hibauzenet(statusz: u16, torzs: &str) -> String {
    let reszlet = serde_json::from_str::<serde_json::Value>(torzs)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
        .unwrap_or_default();
    match statusz {
        401 | 403 => "A Groq nem fogadta el az API-kulcsot. Ellenőrizd, hogy jól másoltad-e be.".into(),
        413 => "A hangdarab túl nagy a Groq számára.".into(),
        429 => "Elérted a Groq használati korlátját. Várj egy kicsit (vagy órát), és próbáld újra.".into(),
        500..=599 => "A Groq szervere most nem elérhető. Próbáld újra később, vagy válts helyi feldolgozásra.".into(),
        _ => format!("A Groq hibát jelzett ({statusz}). {reszlet}"),
    }
}

/// Átírás a Groqgal. A szegmensek darabonként, menet közben érkeznek.
pub fn atiras(
    kulcs: &str,
    modell: &str,
    hang: &[f32],
    nyelv: &str,
    szotar: &str,
    uj_szegmens: SzegmensFv,
    haladas: HaladasFv,
    leallitas: Arc<AtomicBool>,
) -> Result<Vec<Szegmens>, String> {
    let kulcs = kulcs.trim();
    if kulcs.is_empty() {
        return Err("Add meg a Groq API-kulcsot.".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(300)))
        .build()
        .into();
    let url = alap_url();
    let darabok = darabolas(hang.len(), hang, DARAB_MP);
    let mut osszes = Vec::new();
    haladas(0);

    for (i, &(eleje, vege)) in darabok.iter().enumerate() {
        if leallitas.load(Ordering::Relaxed) {
            return Err("Leállítva.".into());
        }
        let eltolas_ms = eleje as i64 * 1000 / MINTAVETEL as i64;
        let wav_adat = wav(&hang[eleje..vege]);
        let hatar = format!("hangatiro{:016x}", eleje as u64 ^ 0x9e37_79b9_7f4a_7c15);
        let mut mezok = vec![
            ("model", modell),
            ("response_format", "verbose_json"),
            ("timestamp_granularities[]", "segment"),
            // szavankénti idők is (a lejátszó szókiemeléséhez)
            ("timestamp_granularities[]", "word"),
            ("temperature", "0"),
        ];
        if nyelv != "auto" {
            mezok.push(("language", nyelv));
        }
        if !szotar.is_empty() {
            mezok.push(("prompt", szotar));
        }
        let torzs = multipart(&hatar, &mezok, &wav_adat);

        // korlát (429) esetén legfeljebb 3-szor újrapróbálja, ha a Groq rövid várakozást kér
        let mut proba = 0;
        let json = loop {
            proba += 1;
            let valasz = agent
                .post(&url)
                .header("Authorization", &format!("Bearer {kulcs}"))
                .header("Content-Type", &format!("multipart/form-data; boundary={hatar}"))
                .send(&torzs[..])
                .map_err(|e| format!("Nem sikerült elérni a Groqot. Van internet? ({e})"))?;
            let statusz = valasz.status().as_u16();
            let varj: Option<u64> = valasz
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<f64>().ok())
                .map(|v| v.ceil() as u64);
            let szoveg = valasz
                .into_body()
                .read_to_string()
                .map_err(|e| format!("Megszakadt a kapcsolat a Groqgal: {e}"))?;
            if statusz == 200 {
                break szoveg;
            }
            if statusz == 429 && proba <= 3 {
                if let Some(mp) = varj.filter(|&m| m <= 60) {
                    for _ in 0..mp * 10 {
                        if leallitas.load(Ordering::Relaxed) {
                            return Err("Leállítva.".into());
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    continue;
                }
            }
            return Err(hibauzenet(statusz, &szoveg));
        };

        for s in valasz_feldolgozas(&json, eltolas_ms)? {
            uj_szegmens(s.clone());
            osszes.push(s);
        }
        haladas(((i + 1) * 100 / darabok.len()) as i32);
    }
    Ok(osszes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_fejlec() {
        let w = wav(&[0.0, 1.0, -1.0]);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(i16::from_le_bytes([w[46], w[47]]), 32767);
        assert_eq!(i16::from_le_bytes([w[48], w[49]]), -32767);
    }

    #[test]
    fn darabolas_csendnel_vag() {
        let sr = MINTAVETEL as usize;
        // 25 mp hang, a 17. másodperc körül csend; max 20 mp-es darabok
        let mut m: Vec<f32> = (0..25 * sr).map(|i| ((i as f32) * 0.05).sin() * 0.5).collect();
        for v in &mut m[17 * sr..17 * sr + sr / 2] {
            *v = 0.0;
        }
        let d = darabolas(m.len(), &m, 20);
        assert_eq!(d.len(), 2);
        assert!(d[0].1 > 17 * sr && d[0].1 < 17 * sr + sr / 2, "vágás: {}", d[0].1);
        assert_eq!(d[1], (d[0].1, m.len()));
        // rövid hang: egy darab
        assert_eq!(darabolas(5 * sr, &m[..5 * sr], 20), vec![(0, 5 * sr)]);
    }

    #[test]
    fn valasz_es_hibak() {
        let j = r#"{"text":"x","segments":[{"start":0.5,"end":2.25,"text":" Szia! "},{"start":2.3,"end":3,"text":"  "}]}"#;
        let s = valasz_feldolgozas(j, 600_000).unwrap();
        assert_eq!(s, vec![Szegmens { szavak: Vec::new(), kezdet_ms: 600_500, veg_ms: 602_250, szoveg: "Szia!".into() }]);
        assert!(hibauzenet(401, "").contains("API-kulcs"));
        assert!(hibauzenet(400, r#"{"error":{"message":"bad file"}}"#).contains("bad file"));
    }

    #[test]
    fn groq_szavak() {
        let j = r#"{"text":"x","segments":[{"start":0.0,"end":1.0,"text":" Szia!"},{"start":1.2,"end":2.5,"text":" Hogy vagy?"}],
            "words":[{"word":"Szia!","start":0.1,"end":0.6},{"word":"Hogy","start":1.2,"end":1.5},{"word":"vagy?","start":1.6,"end":2.0}]}"#;
        let s = valasz_feldolgozas(j, 10_000).unwrap();
        assert_eq!(s[0].szavak.len(), 1);
        assert_eq!(s[1].szavak.iter().map(|w| w.szoveg.as_str()).collect::<Vec<_>>(), ["Hogy", "vagy?"]);
        assert_eq!((s[1].szavak[0].kezdet_ms, s[1].szavak[0].veg_ms), (11_200, 11_600));
        assert_eq!(s[1].szavak[1].veg_ms, 12_500);
    }
}
