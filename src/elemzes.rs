//! Összefoglaló és kérdezés az átiratról, a Groq nyelvi modelljével.
//!
//! Minden pontnál időpontot is kérünk, hogy a lejátszóban oda lehessen ugrani.
//! A Groq ingyenes keretének percenkénti korlátja miatt:
//! * a hosszú átiratot részletekben foglaljuk össze, majd a részösszefoglalókat egyesítjük;
//! * kérdésnél csak a kérdéshez illő részeket küldjük el (egyszerű kulcsszavas keresés).

use std::sync::atomic::AtomicBool;

use crate::groq_chat::{Csevego, MAX_KARAKTER};
use crate::motor::{Szegmens, rovid_ido};

const KULCS_HIANYZIK: &str =
    "Ehhez Groq API-kulcs kell. Add meg a Groq mód beállításánál (a helyi átírás mellett is működik).";

#[derive(Clone, Debug, PartialEq)]
pub struct Tetel {
    pub szoveg: String,
    /// másodperc az átirat elejétől
    pub ido: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Teendo {
    pub szoveg: String,
    pub ki: String,
    pub hatarido: String,
    pub ido: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Osszefoglalo {
    pub osszefoglalo: String,
    pub kulcspontok: Vec<Tetel>,
    pub dontesek: Vec<Tetel>,
    pub teendok: Vec<Teendo>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Valasz {
    pub szoveg: String,
    pub idopontok: Vec<Tetel>,
}

/// „mm:ss” vagy „h:mm:ss” (vagy szám másodpercben) → másodperc.
pub fn ido_ertelmezes(v: &serde_json::Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n.max(0.0));
    }
    let s = v.as_str()?.trim().trim_matches(['[', ']']);
    let reszek: Vec<&str> = s.split(':').collect();
    if reszek.is_empty() || reszek.len() > 3 {
        return None;
    }
    let mut mp = 0.0;
    for r in reszek {
        mp = mp * 60.0 + r.trim().parse::<f64>().ok()?;
    }
    Some(mp)
}

/// Az átirat sorai időbélyeggel, a modellnek: „[01:23] szöveg”.
fn sorok(szeg: &[Szegmens]) -> Vec<String> {
    szeg.iter().map(|s| format!("[{}] {}", rovid_ido(s.kezdet_ms), s.szoveg.replace('\n', " / "))).collect()
}

/// Sorok csoportosítása legfeljebb `max` karakteres részekbe.
fn reszekre(sorok: &[String], max: usize) -> Vec<String> {
    let mut ki = Vec::new();
    let mut akt = String::new();
    for s in sorok {
        if !akt.is_empty() && akt.len() + s.len() + 1 > max {
            ki.push(std::mem::take(&mut akt));
        }
        akt.push_str(s);
        akt.push('\n');
    }
    if !akt.is_empty() {
        ki.push(akt);
    }
    ki
}

fn tetelek(v: &serde_json::Value, kulcs: &str) -> Vec<Tetel> {
    v.get(kulcs)
        .and_then(|l| l.as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let (szoveg, ido) = match e {
                serde_json::Value::String(s) => (s.clone(), None),
                _ => (
                    e.get("szoveg").or_else(|| e.get("text")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    e.get("ido").or_else(|| e.get("time")).and_then(ido_ertelmezes),
                ),
            };
            let szoveg = szoveg.trim().to_string();
            (!szoveg.is_empty()).then_some(Tetel { szoveg, ido })
        })
        .collect()
}

fn feldolgozas(v: &serde_json::Value) -> Osszefoglalo {
    let teendok = v
        .get("teendok")
        .and_then(|l| l.as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let s = |k: &str| e.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let szoveg = if e.is_string() { e.as_str().unwrap().trim().to_string() } else { s("szoveg") };
            (!szoveg.is_empty()).then(|| Teendo {
                szoveg,
                ki: s("ki"),
                hatarido: s("hatarido"),
                ido: e.get("ido").and_then(ido_ertelmezes),
            })
        })
        .collect();
    Osszefoglalo {
        osszefoglalo: v.get("osszefoglalo").and_then(|x| x.as_str()).unwrap_or("").trim().to_string(),
        kulcspontok: tetelek(v, "kulcspontok"),
        dontesek: tetelek(v, "dontesek"),
        teendok,
    }
}

const FORMATUM: &str = r#"Válaszolj csak JSON-nal, ebben a formában:
{"osszefoglalo": "3–6 mondatos, folyó szöveges összefoglaló",
 "kulcspontok": [{"szoveg": "egy fontos gondolat vagy tény, egy mondatban", "ido": "mm:ss"}],
 "dontesek": [{"szoveg": "egy meghozott döntés vagy megállapodás", "ido": "mm:ss"}],
 "teendok": [{"szoveg": "konkrét teendő", "ki": "felelős, ha elhangzott, különben üres", "hatarido": "határidő, ha elhangzott, különben üres", "ido": "mm:ss"}]}
Az "ido" annak a sornak az időbélyege az átiratban, ahol az adott dolog elhangzik (pontosan úgy, ahogy az átiratban szerepel).
Ha nincs döntés vagy teendő, adj üres listát; ne találj ki olyat, ami nem hangzott el. Legfeljebb 10 kulcspont."#;

fn rendszer(szotar: &[String]) -> String {
    let mut u = String::from(
        "Pontos, tömör jegyzetkészítő asszisztens vagy. Egy hangfelvétel gépi átiratát kapod időbélyegekkel. \
Az átirat tartalmazhat félrehallásokat: a nyilvánvaló hibákat értelemszerűen javítsd, de semmit ne találj ki. \
Mindig magyarul válaszolj, akkor is, ha a felvétel más nyelvű.",
    );
    if !szotar.is_empty() {
        u.push_str(&format!(" A felvételen előforduló nevek és szakszavak helyes írásmódja: {}.", szotar.join(", ")));
    }
    u
}

/// Összefoglaló, kulcspontok, döntések és teendők az átiratból.
/// A `haladas` szöveges állapotot kap (pl. „2/4. rész összefoglalása…”).
pub fn osszefoglalas(
    kulcs: &str,
    szeg: &[Szegmens],
    szotar: &[String],
    haladas: &dyn Fn(String),
    leallitas: &AtomicBool,
) -> Result<Osszefoglalo, String> {
    let mut cs = Csevego::new(kulcs, KULCS_HIANYZIK)?;
    let reszek = reszekre(&sorok(szeg), MAX_KARAKTER);
    let rendszer = rendszer(szotar);

    if reszek.len() <= 1 {
        haladas("Összefoglaló készítése…".into());
        let v = cs.kerdez(&rendszer, &format!("{FORMATUM}\n\nAz átirat:\n{}", reszek.first().cloned().unwrap_or_default()), leallitas)?;
        return Ok(feldolgozas(&v));
    }

    // hosszú átirat: részenként, aztán egyesítés
    let mut reszosszefoglalok = Vec::new();
    for (i, r) in reszek.iter().enumerate() {
        haladas(format!("Összefoglaló: {}/{} rész feldolgozása…", i + 1, reszek.len()));
        let v = cs.kerdez(
            &rendszer,
            &format!("Ez egy hosszú felvétel {}. része ({} részből).\n{FORMATUM}\n\nAz átirat ezen része:\n{r}", i + 1, reszek.len()),
            leallitas,
        )?;
        reszosszefoglalok.push(v);
    }
    haladas("A részek egyesítése…".into());
    let mut osszes = serde_json::to_string(&reszosszefoglalok).unwrap_or_default();
    if osszes.len() > MAX_KARAKTER * 2 {
        // nagyon hosszú felvétel: a részek összefoglaló szövegét és a pontokat rövidítve adjuk át
        osszes = osszes.chars().take(MAX_KARAKTER * 2).collect();
    }
    let v = cs.kerdez(
        &rendszer,
        &format!(
            "Egy hosszú felvétel részenként készült összefoglalóit kapod (JSON). Készíts belőlük egyetlen, egységes összefoglalót: \
az ismétlődéseket vond össze, a fontossági sorrendet tartsd, az időpontokat a részekből vedd át változatlanul.\n{FORMATUM}\n\nA részek:\n{osszes}"
        ),
        leallitas,
    )?;
    Ok(feldolgozas(&v))
}

/// Ékezetek nélküli, kisbetűs szóalakok (egyszerű kereséshez).
fn szavak(s: &str) -> Vec<String> {
    let ekezet = |c: char| match c {
        'á' => 'a', 'é' => 'e', 'í' => 'i', 'ó' | 'ö' | 'ő' => 'o', 'ú' | 'ü' | 'ű' => 'u',
        c => c,
    };
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(|w| w.chars().map(ekezet).take(5).collect()) // első 5 betű: a ragozott alakok is egyezzenek
        .collect()
}

/// A kérdéshez legjobban illő átiratrészek, időrendben, a méretkorláton belül.
fn relevans_reszlet(szeg: &[Szegmens], kerdes: &str, max: usize) -> String {
    let osszes = sorok(szeg);
    if osszes.iter().map(|s| s.len() + 1).sum::<usize>() <= max {
        return osszes.join("\n");
    }
    let kulcsszavak: Vec<String> = szavak(kerdes);
    // minden sor pontszáma: hány kulcsszó szerepel benne
    let pont: Vec<usize> = szeg
        .iter()
        .map(|s| {
            let w = szavak(&s.szoveg);
            kulcsszavak.iter().filter(|k| w.contains(k)).count()
        })
        .collect();
    // ablakos pontszám (a szomszédos sorok is számítanak), a legjobb sorok körüli részleteket vesszük
    let mut sorrend: Vec<usize> = (0..szeg.len()).collect();
    let ablak = |i: usize| -> usize { pont[i.saturating_sub(2)..(i + 3).min(pont.len())].iter().sum::<usize>() + 2 * pont[i] };
    sorrend.sort_by_key(|&i| std::cmp::Reverse(ablak(i)));
    let mut valasztott = vec![false; szeg.len()];
    let mut meret = 0;
    for i in sorrend {
        if ablak(i) == 0 && meret > 0 {
            break;
        }
        for j in i.saturating_sub(3)..(i + 4).min(szeg.len()) {
            if !valasztott[j] && meret + osszes[j].len() + 1 <= max {
                valasztott[j] = true;
                meret += osszes[j].len() + 1;
            }
        }
        if meret >= max * 9 / 10 {
            break;
        }
    }
    // ha semmi sem illett, az elejét küldjük
    if meret == 0 {
        return osszes.join("\n").chars().take(max).collect();
    }
    let mut ki = String::new();
    let mut elozo = true;
    for (j, v) in valasztott.iter().enumerate() {
        if *v {
            ki.push_str(&osszes[j]);
            ki.push('\n');
            elozo = true;
        } else if elozo {
            ki.push_str("[…]\n");
            elozo = false;
        }
    }
    ki
}

/// Kérdés az átiratról. Az `elozmenyek` a korábbi (kérdés, válasz) párok.
pub fn kerdezes(
    kulcs: &str,
    szeg: &[Szegmens],
    szotar: &[String],
    elozmenyek: &[(String, String)],
    kerdes: &str,
    leallitas: &AtomicBool,
) -> Result<Valasz, String> {
    let mut cs = Csevego::new(kulcs, KULCS_HIANYZIK)?;
    let reszlet = relevans_reszlet(szeg, kerdes, MAX_KARAKTER);
    let reszleges = reszlet.contains("[…]");
    let mut uzenetek = vec![
        serde_json::json!({"role": "system", "content": format!(
            "{} A felhasználó kérdéseire válaszolj az átirat alapján, röviden és pontosan. \
Ha a válasz nem derül ki az átiratból, mondd meg őszintén. {}\
Válaszolj csak JSON-nal: {{\"valasz\": \"a válasz\", \"idopontok\": [{{\"ido\": \"mm:ss\", \"szoveg\": \"mi hangzik el ott, pár szóban\"}}]}} \
Az időpontok az átirat azon sorainak időbélyegei, amelyekre a válasz épül (legfeljebb 5, pontosan úgy, ahogy az átiratban szerepelnek).",
            rendszer(szotar),
            if reszleges { "Az átiratnak csak a kérdéshez kapcsolódó részleteit látod ([…] jelöli a kihagyásokat). " } else { "" }
        )}),
        serde_json::json!({"role": "user", "content": format!("Az átirat:\n{reszlet}")}),
        serde_json::json!({"role": "assistant", "content": "{\"valasz\": \"Rendben, kérdezz.\", \"idopontok\": []}"}),
    ];
    for (k, v) in elozmenyek.iter().rev().take(4).rev() {
        uzenetek.push(serde_json::json!({"role": "user", "content": k}));
        uzenetek.push(serde_json::json!({"role": "assistant", "content": serde_json::json!({"valasz": v, "idopontok": []}).to_string()}));
    }
    uzenetek.push(serde_json::json!({"role": "user", "content": kerdes}));
    let v = cs.json(serde_json::Value::Array(uzenetek), leallitas)?;
    let szoveg = v.get("valasz").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if szoveg.is_empty() {
        return Err("Nem érkezett válasz. Fogalmazd meg másképp a kérdést.".into());
    }
    let mut idopontok = tetelek(&v, "idopontok");
    idopontok.retain(|t| t.ido.is_some());
    Ok(Valasz { szoveg, idopontok })
}

/// Az összefoglaló Markdown-szövegként (mentéshez, másoláshoz).
pub fn markdown(o: &Osszefoglalo, cim: &str) -> String {
    let ido = |t: Option<f64>| t.map(|t| format!(" ({})", rovid_ido((t * 1000.0) as i64))).unwrap_or_default();
    let mut ki = format!("# {cim}\n\n## Összefoglaló\n\n{}\n", o.osszefoglalo);
    if !o.kulcspontok.is_empty() {
        ki.push_str("\n## Kulcspontok\n\n");
        for t in &o.kulcspontok {
            ki.push_str(&format!("- {}{}\n", t.szoveg, ido(t.ido)));
        }
    }
    if !o.dontesek.is_empty() {
        ki.push_str("\n## Döntések\n\n");
        for t in &o.dontesek {
            ki.push_str(&format!("- {}{}\n", t.szoveg, ido(t.ido)));
        }
    }
    if !o.teendok.is_empty() {
        ki.push_str("\n## Teendők\n\n");
        for t in &o.teendok {
            let mut extra = Vec::new();
            if !t.ki.is_empty() {
                extra.push(format!("felelős: {}", t.ki));
            }
            if !t.hatarido.is_empty() {
                extra.push(format!("határidő: {}", t.hatarido));
            }
            let extra = if extra.is_empty() { String::new() } else { format!(" — {}", extra.join(", ")) };
            ki.push_str(&format!("- [ ] {}{}{}\n", t.szoveg, extra, ido(t.ido)));
        }
    }
    ki
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sz(i: i64, t: &str) -> Szegmens {
        Szegmens { szavak: Vec::new(), kezdet_ms: i * 10_000, veg_ms: i * 10_000 + 9000, szoveg: t.into() }
    }

    #[test]
    fn idok() {
        assert_eq!(ido_ertelmezes(&serde_json::json!("01:23")), Some(83.0));
        assert_eq!(ido_ertelmezes(&serde_json::json!("[1:02:03]")), Some(3723.0));
        assert_eq!(ido_ertelmezes(&serde_json::json!(42)), Some(42.0));
        assert_eq!(ido_ertelmezes(&serde_json::json!("valami")), None);
    }

    #[test]
    fn osszefoglalo_feldolgozasa_es_markdown() {
        let v = serde_json::json!({
            "osszefoglalo": "Rövid megbeszélés.",
            "kulcspontok": [{"szoveg": "A jelentés péntekre kell", "ido": "00:57"}, "Sima szöveg"],
            "dontesek": [],
            "teendok": [{"szoveg": "Péter felhívása", "ki": "én", "hatarido": "", "ido": "00:38"}, {"szoveg": ""}]
        });
        let o = feldolgozas(&v);
        assert_eq!(o.kulcspontok.len(), 2);
        assert_eq!(o.kulcspontok[0].ido, Some(57.0));
        assert_eq!(o.teendok.len(), 1);
        let md = markdown(&o, "Próba");
        assert!(md.contains("- [ ] Péter felhívása — felelős: én (00:38)"));
        assert!(!md.contains("Döntések"));
    }

    #[test]
    fn reszletek_es_kereses() {
        let mut s: Vec<Szegmens> = (0..400).map(|i| sz(i, &format!("Általános beszélgetés a {i}. percben, semmi különös."))).collect();
        s[250].szoveg = "A határidő péntek délután négy óra.".into();
        // rövid átirat: minden belefér
        assert!(!relevans_reszlet(&s[..10], "határidő", 12_000).contains("[…]"));
        // hosszú átirat: a kérdéshez illő rész benne van, a méret korlátos
        let r = relevans_reszlet(&s, "Mi a határidő?", 3000);
        assert!(r.contains("péntek délután"), "{r}");
        assert!(r.len() <= 3200);
        assert!(r.contains("[…]"));
        let reszek = reszekre(&sorok(&s), 5000);
        assert!(reszek.len() > 3 && reszek.iter().all(|r| r.len() <= 5000));
    }
}
