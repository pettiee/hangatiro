//! Az átirat lefordítása a Groq nyelvi modelljeivel, szegmensenként, így az
//! időbélyegek változatlanok maradnak.
//!
//! A szegmenseket csomagokban (kb. 40 db) küldjük, azonosítóval; a modell
//! ugyanazokkal az azonosítókkal adja vissza a fordítást. Az előző néhány mondatot
//! szövegkörnyezetként mellékeljük, hogy a fordítás folyamatos maradjon.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::motor::{HaladasFv, Szegmens, SzegmensFv};

/// Célnyelvek: (megjelenő név, a modellnek adott angol név)
pub const NYELVEK: [(&str, &str); 14] = [
    ("Angol", "English"),
    ("Magyar", "Hungarian"),
    ("Német", "German"),
    ("Spanyol", "Spanish"),
    ("Francia", "French"),
    ("Olasz", "Italian"),
    ("Lengyel", "Polish"),
    ("Román", "Romanian"),
    ("Szlovák", "Slovak"),
    ("Cseh", "Czech"),
    ("Ukrán", "Ukrainian"),
    ("Orosz", "Russian"),
    ("Kínai (egyszerűsített)", "Simplified Chinese"),
    ("Japán", "Japanese"),
];

/// Próbált modellek sorrendben. Ha a Groq egy modellt kivezet, a program
/// magától a következőre vált.
const MODELLEK: [&str; 3] = ["openai/gpt-oss-120b", "llama-3.3-70b-versatile", "openai/gpt-oss-20b"];

const CSOMAG: usize = 40;
const KORNYEZET: usize = 4;

fn url() -> String {
    std::env::var("HANGATIRO_GROQ_CHAT_URL")
        .unwrap_or_else(|_| "https://api.groq.com/openai/v1/chat/completions".into())
}

enum Hiba {
    /// ez a modell nem érhető el: próbáljuk a következőt
    ModellNemJo,
    Vegleges(String),
}

fn hibauzenet(statusz: u16, torzs: &str) -> Hiba {
    let v: Option<serde_json::Value> = serde_json::from_str(torzs).ok();
    let uzenet = v.as_ref().and_then(|v| v.pointer("/error/message")).and_then(|m| m.as_str()).unwrap_or("").to_string();
    let kod = v.as_ref().and_then(|v| v.pointer("/error/code")).and_then(|m| m.as_str()).unwrap_or("").to_string();
    if statusz == 404
        || kod.contains("model_not_found")
        || kod.contains("model_decommissioned")
        || uzenet.contains("does not exist")
        || uzenet.contains("decommissioned")
    {
        return Hiba::ModellNemJo;
    }
    Hiba::Vegleges(match statusz {
        401 | 403 => "A Groq nem fogadta el az API-kulcsot. Ellenőrizd a Groq mód beállításánál.".into(),
        429 => "Elérted a Groq használati korlátját. Várj egy kicsit, és próbáld újra.".into(),
        500..=599 => "A Groq szervere most nem elérhető. Próbáld újra később.".into(),
        _ => format!("A fordítás nem sikerült ({statusz}). {uzenet}"),
    })
}

/// Egy kérés a nyelvi modellnek; a választ JSON-ként adja vissza.
fn keres(agent: &ureq::Agent, kulcs: &str, modell: &str, rendszer: &str, felhasznalo: &str, leallitas: &AtomicBool) -> Result<serde_json::Value, Hiba> {
    let torzs = serde_json::json!({
        "model": modell,
        "temperature": 0.2,
        "max_completion_tokens": 8000,
        "response_format": {"type": "json_object"},
        "messages": [
            {"role": "system", "content": rendszer},
            {"role": "user", "content": felhasznalo}
        ]
    })
    .to_string();
    let mut proba = 0;
    loop {
        proba += 1;
        let valasz = agent
            .post(&url())
            .header("Authorization", &format!("Bearer {kulcs}"))
            .header("Content-Type", "application/json")
            .send(torzs.as_bytes())
            .map_err(|e| Hiba::Vegleges(format!("Nem sikerült elérni a Groqot. Van internet? ({e})")))?;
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
            .map_err(|e| Hiba::Vegleges(format!("Megszakadt a kapcsolat a Groqgal: {e}")))?;
        if statusz == 200 {
            let v: serde_json::Value = serde_json::from_str(&szoveg)
                .map_err(|_| Hiba::Vegleges("A Groq válasza érthetetlen volt.".into()))?;
            let tartalom = v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or("");
            return serde_json::from_str(tartalom)
                .map_err(|_| Hiba::Vegleges("A fordítás válasza hibás formátumú volt. Próbáld újra.".into()));
        }
        if (statusz == 429 || statusz >= 500) && proba <= 3 {
            let mp = varj.filter(|&m| m <= 60).unwrap_or(if statusz == 429 { 0 } else { 3 });
            if statusz == 429 && mp == 0 {
                return Err(hibauzenet(statusz, &szoveg));
            }
            for _ in 0..mp * 10 {
                if leallitas.load(Ordering::Relaxed) {
                    return Err(Hiba::Vegleges("Leállítva.".into()));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            continue;
        }
        return Err(hibauzenet(statusz, &szoveg));
    }
}

fn rendszer_uzenet(cel: &str) -> String {
    format!(
        "You are a professional subtitle translator. Translate each subtitle segment into {cel}. \
Rules: translate every segment separately and keep its id; never merge, split, skip or reorder segments; \
keep the meaning and tone, use natural, concise subtitle language; keep names, numbers and units; \
if a segment is already in {cel}, return it unchanged. The 'context' lines are earlier subtitles, \
given only for context: do not translate them. \
Answer only with JSON of the form {{\"t\":[{{\"i\":<id>,\"x\":\"<translation>\"}}]}}."
    )
}

fn felhasznalo_uzenet(szeg: &[Szegmens], eleje: usize, vege: usize) -> String {
    let kornyezet: Vec<&str> = szeg[eleje.saturating_sub(KORNYEZET)..eleje].iter().map(|s| s.szoveg.as_str()).collect();
    let tetelek: Vec<serde_json::Value> = (eleje..vege)
        .map(|i| serde_json::json!({"i": i, "x": szeg[i].szoveg}))
        .collect();
    serde_json::json!({"context": kornyezet, "segments": tetelek}).to_string()
}

/// A válaszból kiolvassa a fordításokat (azonosító → szöveg).
fn valasz_kiolvasas(v: &serde_json::Value, eleje: usize, vege: usize) -> Vec<Option<String>> {
    let mut ki = vec![None; vege - eleje];
    let lista = v.get("t").or_else(|| v.get("segments")).and_then(|t| t.as_array());
    for e in lista.into_iter().flatten() {
        let i = e.get("i").and_then(|i| i.as_u64().or_else(|| i.as_str().and_then(|s| s.parse().ok())));
        let x = e.get("x").and_then(|x| x.as_str()).map(|s| s.trim().to_string());
        if let (Some(i), Some(x)) = (i, x) {
            let i = i as usize;
            if (eleje..vege).contains(&i) && !x.is_empty() {
                ki[i - eleje] = Some(x);
            }
        }
    }
    ki
}

/// Lefordítja a szegmenseket. A lefordított szegmensek menet közben érkeznek.
pub fn forditas(
    kulcs: &str,
    szeg: &[Szegmens],
    cel: &str,
    uj_szegmens: SzegmensFv,
    haladas: HaladasFv,
    leallitas: Arc<AtomicBool>,
) -> Result<Vec<Szegmens>, String> {
    let kulcs = kulcs.trim();
    if kulcs.is_empty() {
        return Err("A fordításhoz Groq API-kulcs kell. Add meg a Groq mód beállításánál (a helyi átírás mellett is működik).".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(180)))
        .build()
        .into();
    let rendszer = rendszer_uzenet(cel);
    let mut modell_idx = 0;
    let mut ki = Vec::with_capacity(szeg.len());
    haladas(0);

    let mut eleje = 0;
    while eleje < szeg.len() {
        if leallitas.load(Ordering::Relaxed) {
            return Err("Leállítva.".into());
        }
        let vege = (eleje + CSOMAG).min(szeg.len());
        let mut kesz: Vec<Option<String>> = vec![None; vege - eleje];

        // legfeljebb kétszer kérjük: másodszor csak a hiányzókat
        for _ in 0..2 {
            let hianyzo: Vec<usize> = (eleje..vege).filter(|&i| kesz[i - eleje].is_none()).collect();
            if hianyzo.is_empty() {
                break;
            }
            let (a, b) = (hianyzo[0], hianyzo[hianyzo.len() - 1] + 1);
            let v = loop {
                match keres(&agent, kulcs, MODELLEK[modell_idx], &rendszer, &felhasznalo_uzenet(szeg, a, b), &leallitas) {
                    Ok(v) => break v,
                    Err(Hiba::ModellNemJo) if modell_idx + 1 < MODELLEK.len() => modell_idx += 1,
                    Err(Hiba::ModellNemJo) => return Err("A Groqnál most nem érhető el fordító modell.".into()),
                    Err(Hiba::Vegleges(e)) => return Err(e),
                }
            };
            for (j, x) in valasz_kiolvasas(&v, a, b).into_iter().enumerate() {
                if kesz[a + j - eleje].is_none() {
                    kesz[a + j - eleje] = x;
                }
            }
        }

        for (j, x) in kesz.into_iter().enumerate() {
            let eredeti = &szeg[eleje + j];
            // ha a modell egy szegmenst mégsem adott vissza, az eredeti marad
            let s = Szegmens { szoveg: x.unwrap_or_else(|| eredeti.szoveg.clone()), ..eredeti.clone() };
            uj_szegmens(s.clone());
            ki.push(s);
        }
        haladas((vege * 100 / szeg.len()) as i32);
        eleje = vege;
    }
    Ok(ki)
}

/// Két szegmenslista összefésülése kétnyelvű felirathoz (soronként: eredeti, fordítás).
pub fn ketnyelvu(eredeti: &[Szegmens], forditott: &[Szegmens]) -> Vec<Szegmens> {
    eredeti
        .iter()
        .enumerate()
        .map(|(i, e)| match forditott.get(i) {
            Some(f) if f.szoveg != e.szoveg => Szegmens { szoveg: format!("{}\n{}", e.szoveg, f.szoveg), ..e.clone() },
            _ => e.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sz(i: i64, t: &str) -> Szegmens {
        Szegmens { kezdet_ms: i * 1000, veg_ms: i * 1000 + 900, szoveg: t.into() }
    }

    #[test]
    fn kiolvasas_es_ketnyelvu() {
        let v = serde_json::json!({"t":[{"i":5,"x":" Hello "},{"i":"6","x":"World"},{"i":99,"x":"nem kell"}]});
        assert_eq!(valasz_kiolvasas(&v, 5, 8), vec![Some("Hello".into()), Some("World".into()), None]);
        let e = vec![sz(0, "Szia"), sz(1, "OK")];
        let f = vec![sz(0, "Hi"), sz(1, "OK")];
        let k = ketnyelvu(&e, &f);
        assert_eq!(k[0].szoveg, "Szia\nHi");
        assert_eq!(k[1].szoveg, "OK");
        assert_eq!(k[0].kezdet_ms, 0);
    }

    #[test]
    fn uzenet_tartalmazza_a_kornyezetet() {
        let s: Vec<Szegmens> = (0..10).map(|i| sz(i, &format!("m{i}"))).collect();
        let u: serde_json::Value = serde_json::from_str(&felhasznalo_uzenet(&s, 6, 8)).unwrap();
        assert_eq!(u["context"], serde_json::json!(["m2", "m3", "m4", "m5"]));
        assert_eq!(u["segments"][1]["i"], 7);
    }
}
