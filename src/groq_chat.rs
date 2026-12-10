//! Közös kérés a Groq nyelvi modelljeihez (fordítás, összefoglaló, kérdezés).
//!
//! JSON-választ kér, korlát (429) és szerverhiba esetén vár és újrapróbál, és ha a
//! Groq egy modellt kivezetett, magától a következőre vált.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Próbált modellek sorrendben. Ha a Groq egy modellt kivezet, a program
/// magától a következőre vált.
pub const MODELLEK: [&str; 3] = ["openai/gpt-oss-120b", "llama-3.3-70b-versatile", "openai/gpt-oss-20b"];

/// Ennyi karakter átiratot küldünk egy kérésben. A Groq ingyenes kerete percenként
/// kb. 8000 tokent enged egy modellnek; ez magyar szövegnél kb. 20 000 karakter,
/// a válasznak és az utasításoknak is hagyunk helyet.
pub const MAX_KARAKTER: usize = 12_000;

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
    let u = uzenet.to_lowercase();
    Hiba::Vegleges(match statusz {
        401 | 403 => "A Groq nem fogadta el az API-kulcsot. Ellenőrizd a Groq mód beállításánál.".into(),
        413 if u.contains("tokens per minute") || u.contains("tpm") => {
            "A szöveg túl hosszú a Groq ingyenes keretének percenkénti korlátjához. Próbáld rövidebb részlettel, vagy fizetős Groq-kerettel.".into()
        }
        413 => "A szöveg túl hosszú a Groq számára.".into(),
        429 => "Elérted a Groq használati korlátját. Várj egy kicsit, és próbáld újra.".into(),
        500..=599 => "A Groq szervere most nem elérhető. Próbáld újra később.".into(),
        _ => format!("A Groq hibát jelzett ({statusz}). {uzenet}"),
    })
}

fn keres(agent: &ureq::Agent, kulcs: &str, modell: &str, uzenetek: &serde_json::Value, leallitas: &AtomicBool) -> Result<serde_json::Value, Hiba> {
    let torzs = serde_json::json!({
        "model": modell,
        "temperature": 0.2,
        "max_completion_tokens": 8000,
        "response_format": {"type": "json_object"},
        "messages": uzenetek,
    })
    .to_string();
    let mut proba = 0;
    loop {
        proba += 1;
        if leallitas.load(Ordering::Relaxed) {
            return Err(Hiba::Vegleges("Leállítva.".into()));
        }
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
                .map_err(|_| Hiba::Vegleges("A Groq válasza hibás formátumú volt. Próbáld újra.".into()));
        }
        // korlát vagy szerverhiba: rövid várakozás után újra (a percenkénti korlát hamar feloldódik)
        if (statusz == 429 || statusz >= 500) && proba <= 3 {
            let mp = match varj {
                Some(m) if m <= 65 => m,
                Some(_) => return Err(hibauzenet(statusz, &szoveg)),
                None => if statusz == 429 { 20 } else { 3 },
            };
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

/// Beszélgetés a nyelvi modellel. Az `uzenetek` OpenAI-formátumú üzenetlista;
/// a válasz a modell JSON-objektuma. Minden híváskor az első működő modellt használja.
pub struct Csevego {
    agent: ureq::Agent,
    kulcs: String,
    modell_idx: usize,
}

impl Csevego {
    pub fn new(kulcs: &str, hiany_uzenet: &str) -> Result<Self, String> {
        let kulcs = kulcs.trim();
        if kulcs.is_empty() {
            return Err(hiany_uzenet.into());
        }
        Ok(Csevego {
            agent: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(180)))
                .build()
                .into(),
            kulcs: kulcs.to_string(),
            modell_idx: 0,
        })
    }

    pub fn json(&mut self, uzenetek: serde_json::Value, leallitas: &AtomicBool) -> Result<serde_json::Value, String> {
        loop {
            match keres(&self.agent, &self.kulcs, MODELLEK[self.modell_idx], &uzenetek, leallitas) {
                Ok(v) => return Ok(v),
                Err(Hiba::ModellNemJo) if self.modell_idx + 1 < MODELLEK.len() => self.modell_idx += 1,
                Err(Hiba::ModellNemJo) => return Err("A Groqnál most nem érhető el megfelelő nyelvi modell.".into()),
                Err(Hiba::Vegleges(e)) => return Err(e),
            }
        }
    }

    /// Egyszerű, kétüzenetes kérés: utasítás + tartalom.
    pub fn kerdez(&mut self, rendszer: &str, felhasznalo: &str, leallitas: &AtomicBool) -> Result<serde_json::Value, String> {
        self.json(
            serde_json::json!([
                {"role": "system", "content": rendszer},
                {"role": "user", "content": felhasznalo}
            ]),
            leallitas,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hibak() {
        assert!(matches!(hibauzenet(404, ""), Hiba::ModellNemJo));
        assert!(matches!(hibauzenet(400, r#"{"error":{"message":"x","code":"model_decommissioned"}}"#), Hiba::ModellNemJo));
        let Hiba::Vegleges(e) = hibauzenet(413, r#"{"error":{"message":"Request too large for model on tokens per minute (TPM): Limit 8000"}}"#) else { panic!() };
        assert!(e.contains("percenkénti"));
        let Hiba::Vegleges(e) = hibauzenet(401, "") else { panic!() };
        assert!(e.contains("API-kulcs"));
    }
}
