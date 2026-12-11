//! Az átíró motor: hangfájl beolvasása, átalakítás 16 kHz-es monó jellé,
//! átírás a Whisper modellel (whisper.cpp), és exportálás szövegbe vagy feliratba.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// A Whisper 16 000 Hz-es mintavételezést vár.
pub const MINTAVETEL: u32 = 16_000;

/// Az átirat egy darabja (mondat vagy mondatrész) időbélyegekkel.
#[derive(Clone, Debug, PartialEq)]
pub struct Szegmens {
    pub kezdet_ms: i64,
    pub veg_ms: i64,
    pub szoveg: String,
    /// a szegmens szavai időbélyeggel (a lejátszó szókiemeléséhez); üres, ha nem ismert
    /// (pl. fordításnál vagy menet közben)
    pub szavak: Vec<Szo>,
}

/// Egy kimondott szó és az ideje.
#[derive(Clone, Debug, PartialEq)]
pub struct Szo {
    pub kezdet_ms: i64,
    pub veg_ms: i64,
    pub szoveg: String,
}

// ---------------------------------------------------------------------------
// Hang beolvasása
// ---------------------------------------------------------------------------

/// Beolvas egy hang- vagy videófájlt (mp3, m4a, aac, wav, flac, ogg, mp4, mov, mkv…),
/// és 16 kHz-es monó f32 mintákká alakítja.
pub fn hang_betoltes(utvonal: &Path) -> Result<Vec<f32>, String> {
    let fajl = File::open(utvonal).map_err(|e| format!("Nem sikerült megnyitni a fájlt: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(fajl), Default::default());

    let mut hint = Hint::new();
    if let Some(kit) = utvonal.extension().and_then(|e| e.to_str()) {
        hint.with_extension(kit);
    }

    let mut formatum = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|_| "Ezt a fájlformátumot nem ismerem fel. Próbálj mp3, m4a, wav vagy mp4 fájlt.".to_string())?;

    let sav = formatum
        .default_track(TrackType::Audio)
        .ok_or("A fájlban nincs hangsáv.")?;
    let sav_id = sav.id;
    let kodek_param = sav
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or("A hangsáv kódolása nem támogatott.")?;
    let mut dekoder = symphonia::default::get_codecs()
        .make_audio_decoder(kodek_param, &AudioDecoderOptions::default())
        .map_err(|_| "A hangsáv kódolása nem támogatott.".to_string())?;

    let mut mono: Vec<f32> = Vec::new();
    let mut eredeti_rata: u32 = 0;
    let mut atmeneti: Vec<f32> = Vec::new();

    loop {
        let csomag = match formatum.next_packet() {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(SymError::ResetRequired) => break,
            Err(SymError::IoError(_)) => break, // a fájl vége
            Err(e) => return Err(format!("Hiba a fájl olvasása közben: {e}")),
        };
        if csomag.track_id != sav_id {
            continue;
        }
        match dekoder.decode(&csomag) {
            Ok(buf) => {
                let spec = buf.spec();
                let csatornak = spec.channels().count().max(1);
                if eredeti_rata == 0 {
                    eredeti_rata = spec.rate();
                }
                atmeneti.resize(buf.samples_interleaved(), 0.0);
                buf.copy_to_slice_interleaved(&mut atmeneti);
                // csatornák átlagolása monóra
                for keret in atmeneti.chunks_exact(csatornak) {
                    mono.push(keret.iter().sum::<f32>() / csatornak as f32);
                }
            }
            Err(SymError::DecodeError(_)) => continue, // sérült csomag, átugorjuk
            Err(e) => return Err(format!("Hiba a hang dekódolása közben: {e}")),
        }
    }

    if mono.is_empty() || eredeti_rata == 0 {
        return Err("A fájlban nem találtam hangot.".into());
    }
    Ok(atmintavetelez(&mono, eredeti_rata, MINTAVETEL))
}

/// Átmintavételezés ablakozott sinc-interpolációval (a magas hangok
/// kiszűrésével, hogy ne torzuljon a hang).
pub fn atmintavetelez(be: &[f32], be_rata: u32, ki_rata: u32) -> Vec<f32> {
    if be_rata == ki_rata {
        return be.to_vec();
    }
    const FELSZELESSEG: i64 = 16; // ennyi mintát nézünk mindkét irányban
    let arany = be_rata as f64 / ki_rata as f64;
    let vagas = (1.0 / arany).min(1.0) * 0.95; // vágási frekvencia (a Nyquist arányában)
    let ki_hossz = ((be.len() as f64) / arany).floor() as usize;
    let mut ki = Vec::with_capacity(ki_hossz);

    for i in 0..ki_hossz {
        let t = i as f64 * arany;
        let kozep = t.floor() as i64;
        let mut osszeg = 0.0f64;
        let mut suly_osszeg = 0.0f64;
        for k in (kozep - FELSZELESSEG + 1)..=(kozep + FELSZELESSEG) {
            if k < 0 || k as usize >= be.len() {
                continue;
            }
            let x = t - k as f64;
            let sinc = if x.abs() < 1e-9 {
                1.0
            } else {
                let px = std::f64::consts::PI * x * vagas;
                px.sin() / px
            };
            // Hann-ablak
            let w = 0.5 + 0.5 * (std::f64::consts::PI * x / FELSZELESSEG as f64).cos();
            let s = sinc * w;
            osszeg += be[k as usize] as f64 * s;
            suly_osszeg += s;
        }
        ki.push(if suly_osszeg.abs() > 1e-9 { (osszeg / suly_osszeg) as f32 } else { 0.0 });
    }
    ki
}

// ---------------------------------------------------------------------------
// Átírás
// ---------------------------------------------------------------------------

/// Elnémítja a whisper.cpp belső naplózását (különben teleírja a konzolt).
pub fn naplo_elnemitas() {
    whisper_rs::install_logging_hooks();
}

/// A grafikus gyorsítás neve, ha ezen a gépen elérhető: Macen mindig a Metal,
/// Windowson a Vulkan, ha van videókártya (különben a processzoron fut).
pub fn grafikus_gyorsitas() -> Option<String> {
    #[cfg(target_os = "macos")]
    return Some("Metal".into());
    #[cfg(windows)]
    return crate::vulkan::videokartya().map(|(_, n)| format!("Vulkan, {n}"));
    #[cfg(not(any(target_os = "macos", windows)))]
    None
}

/// Új szegmens érkezésekor hívott függvény (élő megjelenítéshez).
pub type SzegmensFv = Arc<dyn Fn(Szegmens) + Send + Sync>;
/// Százalékos haladás (0–100) jelzése.
pub type HaladasFv = Arc<dyn Fn(i32) + Send + Sync>;

/// Átírja a hangot szöveggé.
///
/// Először a grafikus egységen (Macen Metal, Windowson Vulkan) próbálja, mert az sokkal gyorsabb. Ha ott
/// hiba történik (pl. virtuális gépen, vagy kevés a grafikus memória), magától
/// újrakezdi a processzoron. Ilyenkor előtte meghívja az `elolrol` függvényt,
/// hogy a felület törölhesse a félkész eredményt.
///
/// * `nyelv`: pl. "hu", "en", vagy "auto" (automatikus felismerés)
/// * `leallitas`: ha igazra vált, az átírás megszakad
///
/// Visszaadja a szegmenseket, és hogy a grafikus egységen futott-e.
pub fn atiras(
    modell: &Path,
    hang: &[f32],
    nyelv: &str,
    szotar: &str,
    uj_szegmens: SzegmensFv,
    haladas: HaladasFv,
    elolrol: impl Fn(),
    leallitas: Arc<AtomicBool>,
) -> Result<(Vec<Szegmens>, bool), String> {
    let gpu_elerheto = grafikus_gyorsitas().is_some();
    if gpu_elerheto {
        match egy_futas(modell, hang, nyelv, szotar, true, uj_szegmens.clone(), haladas.clone(), leallitas.clone()) {
            Ok(sz) => return Ok((sz, true)),
            Err(e) => {
                if leallitas.load(Ordering::Relaxed) {
                    return Err(e);
                }
                eprintln!("A grafikus gyorsítás nem sikerült ({e}), újrakezdés a processzoron.");
                elolrol();
            }
        }
    }
    egy_futas(modell, hang, nyelv, szotar, false, uj_szegmens, haladas, leallitas).map(|sz| (sz, false))
}

fn egy_futas(
    modell: &Path,
    hang: &[f32],
    nyelv: &str,
    szotar: &str,
    gpu: bool,
    uj_szegmens: SzegmensFv,
    haladas: HaladasFv,
    leallitas: Arc<AtomicBool>,
) -> Result<Vec<Szegmens>, String> {
    let mut cparam = WhisperContextParameters::default();
    cparam.use_gpu(gpu);
    // szavankénti időzítés (DTW): a modell figyelmi súlyaiból pontosabb, mint a becslés
    if let Some(elo) = dtw_elobeallitas(modell) {
        cparam.dtw_parameters(whisper_rs::DtwParameters {
            mode: whisper_rs::DtwMode::ModelPreset { model_preset: elo },
            ..Default::default()
        });
    }
    #[cfg(windows)]
    if gpu && let Some((sorszam, _)) = crate::vulkan::videokartya() {
        cparam.gpu_device(sorszam);
    }
    let ctx = WhisperContext::new_with_params(modell, cparam)
        .map_err(|e| format!("Nem sikerült betölteni a modellt: {e}"))?;
    let mut allapot = ctx
        .create_state()
        .map_err(|e| format!("Nem sikerült elindítani a felismerést: {e}"))?;

    let mut p = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: -1.0,
    });
    let szalak = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8) as i32;
    p.set_n_threads(szalak);
    p.set_language(Some(nyelv));
    // saját szótár: a Whisper „előzményként” kapja, így a neveket ezekkel a betűkkel írja
    if !szotar.is_empty() {
        p.set_initial_prompt(szotar);
    }
    p.set_translate(false);
    p.set_token_timestamps(true);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_special(false);
    p.set_print_timestamps(false);

    p.set_segment_callback_safe(move |d: whisper_rs::SegmentCallbackData| {
        let szoveg = d.text.trim().to_string();
        if !szoveg.is_empty() {
            uj_szegmens(Szegmens { szavak: Vec::new(),
                kezdet_ms: d.start_timestamp * 10,
                veg_ms: d.end_timestamp * 10,
                szoveg,
            });
        }
    });
    p.set_progress_callback_safe(move |x: i32| haladas(x));
    // Leállítás: saját visszahívás. (A whisper-rs `set_abort_callback_safe` függvénye
    // hibás: rossz típusra alakítja a mutatót, és emiatt rögtön megszakítja az átírást.)
    unsafe extern "C" fn leallito(adat: *mut std::ffi::c_void) -> bool {
        // SAFETY: az adat egy élő AtomicBool-ra mutat (lásd lent)
        unsafe { (*(adat as *const AtomicBool)).load(Ordering::Relaxed) }
    }
    // SAFETY: a `leallitas` Arc a függvény végéig él, tehát a mutató az
    // `allapot.full` futása alatt végig érvényes.
    unsafe {
        p.set_abort_callback(Some(leallito));
        p.set_abort_callback_user_data(Arc::as_ptr(&leallitas) as *mut std::ffi::c_void);
    }

    let eredmeny = allapot.full(p, hang);
    if leallitas.load(Ordering::Relaxed) {
        return Err("Leállítva.".into());
    }
    eredmeny.map_err(|e| format!("Hiba az átírás közben: {e}"))?;

    let eot = ctx.token_eot();
    let mut ki = Vec::new();
    for szeg in allapot.as_iter() {
        let szoveg = szeg
            .to_str_lossy()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if !szoveg.is_empty() {
            let mut tokenek = Vec::new();
            for i in 0..szeg.n_tokens() {
                let Some(t) = szeg.get_token(i) else { continue };
                if t.token_id() >= eot {
                    continue; // vezérlő- és időbélyeg-tokenek
                }
                let d = t.token_data();
                let kezdet = if d.t_dtw >= 0 { d.t_dtw } else { d.t0 };
                tokenek.push((t.to_bytes().unwrap_or_default().to_vec(), kezdet * 10, d.t1 * 10));
            }
            let (kezdet_ms, veg_ms) = (szeg.start_timestamp() * 10, szeg.end_timestamp() * 10);
            ki.push(Szegmens { szavak: szavak_tokenekbol(&tokenek, kezdet_ms, veg_ms), kezdet_ms, veg_ms, szoveg });
        }
    }
    Ok(ki)
}

/// Betöltve maradó felismerő rövid darabokhoz (diktálás): a modellt csak egyszer tölti be.
pub struct Felismero {
    ctx: WhisperContext,
    pub gpu: bool,
}

impl Felismero {
    /// Betölti a modellt, ha lehet a grafikus egységre, különben a processzorra.
    pub fn uj(modell: &Path) -> Result<Felismero, String> {
        let betolt = |gpu: bool| {
            let mut cparam = WhisperContextParameters::default();
            cparam.use_gpu(gpu);
            #[cfg(windows)]
            if gpu && let Some((sorszam, _)) = crate::vulkan::videokartya() {
                cparam.gpu_device(sorszam);
            }
            WhisperContext::new_with_params(modell, cparam).map_err(|e| format!("Nem sikerült betölteni a modellt: {e}"))
        };
        if grafikus_gyorsitas().is_some()
            && let Ok(ctx) = betolt(true)
        {
            return Ok(Felismero { ctx, gpu: true });
        }
        Ok(Felismero { ctx: betolt(false)?, gpu: false })
    }

    /// Egy rövid (legfeljebb fél perces) darab átírása egyetlen szöveggé.
    pub fn atir(&self, hang: &[f32], nyelv: &str, szotar: &str) -> Result<String, String> {
        let mut allapot = self.ctx.create_state().map_err(|e| format!("Nem sikerült elindítani a felismerést: {e}"))?;
        let mut p = FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 });
        let szalak = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8) as i32;
        p.set_n_threads(szalak);
        p.set_language(Some(nyelv));
        if !szotar.is_empty() {
            p.set_initial_prompt(szotar);
        }
        p.set_translate(false);
        p.set_no_context(true);
        p.set_single_segment(true);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        allapot.full(p, hang).map_err(|e| format!("Hiba az átírás közben: {e}"))?;
        let mut ki = String::new();
        for szeg in allapot.as_iter() {
            if let Ok(t) = szeg.to_str_lossy() {
                ki.push_str(&t);
            }
        }
        Ok(ki.trim().to_string())
    }
}

/// A modellfájl nevéből a DTW-szóidőzítés beállítása (ismeretlen modellnél nincs).
fn dtw_elobeallitas(modell: &Path) -> Option<whisper_rs::DtwModelPreset> {
    use whisper_rs::DtwModelPreset as D;
    let nev = modell.file_name()?.to_string_lossy().to_lowercase();
    Some(if nev.contains("large-v3-turbo") {
        D::LargeV3Turbo
    } else if nev.contains("large-v3") {
        D::LargeV3
    } else if nev.contains("small") {
        D::Small
    } else if nev.contains("base") {
        D::Base
    } else if nev.contains("tiny") {
        D::Tiny
    } else {
        return None;
    })
}

/// Tokenekből szavak: új szó ott kezdődik, ahol a token szóközzel indul. A szövegrészeket
/// bájtonként fűzzük össze, mert egy ékezetes betű két token között is kettéválhat.
/// A szó vége a következő szó kezdete (az utolsóé a szegmens vége), így a kiemelés folyamatos.
pub fn szavak_tokenekbol(tokenek: &[(Vec<u8>, i64, i64)], szeg_kezdet: i64, szeg_veg: i64) -> Vec<Szo> {
    let mut nyers: Vec<(Vec<u8>, i64)> = Vec::new();
    for (bajtok, kezdet, _) in tokenek {
        let uj_szo = bajtok.first() == Some(&b' ') || nyers.is_empty();
        if uj_szo {
            nyers.push((bajtok.clone(), *kezdet));
        } else if let Some(utolso) = nyers.last_mut() {
            utolso.0.extend_from_slice(bajtok);
        }
    }
    let mut szavak: Vec<Szo> = nyers
        .into_iter()
        .filter_map(|(b, k)| {
            let szoveg = String::from_utf8_lossy(&b).trim().to_string();
            (!szoveg.is_empty()).then(|| Szo { kezdet_ms: k.clamp(szeg_kezdet, szeg_veg), veg_ms: szeg_veg, szoveg })
        })
        .collect();
    // az idők ne menjenek visszafelé, és minden szó a következő kezdetéig tartson
    for i in 1..szavak.len() {
        if szavak[i].kezdet_ms < szavak[i - 1].kezdet_ms {
            szavak[i].kezdet_ms = szavak[i - 1].kezdet_ms;
        }
    }
    for i in 0..szavak.len().saturating_sub(1) {
        szavak[i].veg_ms = szavak[i + 1].kezdet_ms;
    }
    szavak
}

// ---------------------------------------------------------------------------
// Saját szótár
// ---------------------------------------------------------------------------

/// A szótár mezőből (vesszővel, pontosvesszővel vagy sortöréssel elválasztva) a szavak listája.
pub fn szotar_szavak(szoveg: &str) -> Vec<String> {
    let mut ki: Vec<String> = Vec::new();
    for sz in szoveg.split([',', ';', '\n']) {
        let sz = sz.split_whitespace().collect::<Vec<_>>().join(" ");
        if !sz.is_empty() && !ki.iter().any(|k| k.to_lowercase() == sz.to_lowercase()) {
            ki.push(sz);
        }
    }
    ki
}

/// A Whispernek adott szöveg a szótárból. A Whisper ezt az előző mondatnak tekinti,
/// ezért egyszerű felsorolás, nyelvtől független. Legfeljebb kb. 600 karakter
/// (a Whisper és a Groq is kb. 220 tokent vesz figyelembe).
pub fn szotar_prompt(szoveg: &str) -> String {
    let mut ki = String::new();
    for sz in szotar_szavak(szoveg) {
        if ki.chars().count() + sz.chars().count() + 2 > 600 {
            break;
        }
        if !ki.is_empty() {
            ki.push_str(", ");
        }
        ki.push_str(&sz);
    }
    if !ki.is_empty() {
        ki.push('.');
    }
    ki
}

// ---------------------------------------------------------------------------
// Feliratszabványos tördelés
// ---------------------------------------------------------------------------

/// Feliratsorok legnagyobb hossza (a Netflix- és BBC-ajánlások szerint kb. 42 karakter).
pub const SOR_MAX: usize = 42;

/// Szöveg két sorra bontása (ha kell), a lehető legegyenletesebben, szóhatáron.
fn ket_sorra(szoveg: &str, max: usize) -> String {
    let karakterek: Vec<char> = szoveg.chars().collect();
    let n = karakterek.len();
    if n <= max {
        return szoveg.to_string();
    }
    // a középhez legközelebbi szóköz, ahol mindkét sor elfér
    let mut legjobb: Option<usize> = None;
    for (i, c) in karakterek.iter().enumerate() {
        if *c == ' ' && i <= max && n - i - 1 <= max {
            let tav = (i as i64 - n as i64 / 2).abs();
            if legjobb.map_or(true, |b| tav < (b as i64 - n as i64 / 2).abs()) {
                legjobb = Some(i);
            }
        }
    }
    // ha nincs ilyen (nagyon hosszú szavak), az utolsó szóköz a sorhatár előtt
    let vagas = legjobb.or_else(|| karakterek[..max.min(n)].iter().rposition(|c| *c == ' '));
    match vagas {
        Some(i) => {
            let a: String = karakterek[..i].iter().collect();
            let b: String = karakterek[i + 1..].iter().collect();
            format!("{}\n{}", a.trim_end(), b.trim_start())
        }
        None => szoveg.to_string(),
    }
}

/// Egy túl hosszú szöveg darabolása legfeljebb `hatar` karakteres részekre;
/// a vágás lehetőleg mondatvégre, aztán vesszőre, végül szóközre esik.
fn darabol(szoveg: &str, hatar: usize) -> Vec<String> {
    let mut ki = Vec::new();
    let mut maradek: Vec<char> = szoveg.chars().collect();
    while maradek.len() > hatar {
        let also = hatar / 2;
        let pontszam = |i: usize| -> Option<i32> {
            // i: a vágás helye (az i. karakter után)
            let c = maradek[i];
            let kov = maradek.get(i + 1).copied().unwrap_or(' ');
            if kov != ' ' {
                return None;
            }
            Some(match c {
                '.' | '!' | '?' | '…' => 3,
                ',' | ';' | ':' | '–' | '-' => 2,
                _ => 1,
            })
        };
        let mut legjobb: Option<(i32, usize)> = None;
        for i in also..hatar.min(maradek.len() - 1) {
            if let Some(p) = pontszam(i) {
                // azonos pontszámnál a hosszabb darab a jobb (kevesebb felirat)
                if legjobb.map_or(true, |(bp, _)| p >= bp) {
                    legjobb = Some((p, i));
                }
            }
        }
        let vagas = match legjobb {
            Some((_, i)) => i + 1,
            None => hatar, // szóköz sincs: kemény vágás
        };
        let darab: String = maradek[..vagas].iter().collect();
        ki.push(darab.trim().to_string());
        maradek = maradek[vagas..].iter().copied().skip_while(|c| *c == ' ').collect();
    }
    let utolso: String = maradek.iter().collect();
    if !utolso.trim().is_empty() {
        ki.push(utolso.trim().to_string());
    }
    ki
}

/// Feliratszabványos tördelés: minden felirat legfeljebb két, `SOR_MAX` karakteres sor.
/// A túl hosszú szegmenseket több feliratra bontja, az időt a szöveg hossza szerint osztva el.
/// A kétnyelvű (már kétsoros) szegmensek változatlanok maradnak.
pub fn tordeles(szegmensek: &[Szegmens]) -> Vec<Szegmens> {
    let mut ki = Vec::with_capacity(szegmensek.len());
    for s in szegmensek {
        if s.szoveg.contains('\n') || s.szoveg.chars().count() <= SOR_MAX {
            ki.push(s.clone());
            continue;
        }
        // egy felirat legfeljebb két teljes sor; kis ráhagyással, hogy a két sor tényleg kijöjjön
        let darabok = darab_hatarral(&s.szoveg);
        // ha ismerjük a szavakat, a darabok ideje a szavakéból jön
        if let Some(d) = darabok_szavakkal(s, &darabok) {
            ki.extend(d);
            continue;
        }
        let osszes: usize = darabok.iter().map(|d| d.chars().count()).sum::<usize>().max(1);
        let hossz = (s.veg_ms - s.kezdet_ms).max(0);
        let mut eddig = 0usize;
        for d in darabok {
            let n = d.chars().count();
            let kezdet = s.kezdet_ms + hossz * eddig as i64 / osszes as i64;
            eddig += n;
            let veg = s.kezdet_ms + hossz * eddig as i64 / osszes as i64;
            ki.push(Szegmens { szavak: Vec::new(), kezdet_ms: kezdet, veg_ms: veg, szoveg: ket_sorra(&d, SOR_MAX) });
        }
    }
    ki
}

/// A darabokhoz a szavaikat rendeli (a nem szóköz karakterek száma alapján).
/// `None`, ha nincsenek szavak, vagy nem egyeznek a szöveggel.
fn darabok_szavakkal(s: &Szegmens, darabok: &[String]) -> Option<Vec<Szegmens>> {
    let betuk = |t: &str| t.chars().filter(|c| !c.is_whitespace()).count();
    if s.szavak.is_empty() || s.szavak.iter().map(|w| betuk(&w.szoveg)).sum::<usize>() != betuk(&s.szoveg) {
        return None;
    }
    let mut szavak = s.szavak.iter();
    let mut ki = Vec::new();
    for d in darabok {
        let kell = betuk(d);
        let mut van = 0;
        let mut sajat = Vec::new();
        while van < kell {
            let w = szavak.next()?;
            van += betuk(&w.szoveg);
            sajat.push(w.clone());
        }
        let (Some(elso), Some(utolso)) = (sajat.first(), sajat.last()) else { return None };
        ki.push(Szegmens { kezdet_ms: elso.kezdet_ms, veg_ms: utolso.veg_ms, szoveg: ket_sorra(d, SOR_MAX), szavak: sajat });
    }
    Some(ki)
}

/// Darabolás úgy, hogy minden darab kiférjen két sorba.
fn darab_hatarral(szoveg: &str) -> Vec<String> {
    let mut hatar = 2 * SOR_MAX - 4;
    loop {
        let d = darabol(szoveg, hatar);
        if d.iter().all(|x| {
            let s = ket_sorra(x, SOR_MAX);
            s.lines().count() <= 2 && s.lines().all(|l| l.chars().count() <= SOR_MAX)
        }) || hatar < SOR_MAX
        {
            return d;
        }
        hatar -= 6;
    }
}

// ---------------------------------------------------------------------------
// Exportálás
// ---------------------------------------------------------------------------

/// Sima szöveg: a szegmensek folyó szövegként, hosszabb szünetnél új bekezdés.
pub fn szovegkent(szegmensek: &[Szegmens]) -> String {
    let mut ki = String::new();
    let mut elozo_veg: Option<i64> = None;
    for s in szegmensek {
        if let Some(v) = elozo_veg {
            if s.kezdet_ms - v >= 2000 {
                ki.push_str("\n\n");
            } else {
                ki.push(' ');
            }
        }
        ki.push_str(&s.szoveg);
        elozo_veg = Some(s.veg_ms);
    }
    ki.push('\n');
    ki
}

/// Szöveg időbélyegekkel, soronként: [00:01:23] szöveg
pub fn idobelyeges_szoveg(szegmensek: &[Szegmens]) -> String {
    szegmensek
        .iter()
        .map(|s| format!("[{}] {}\n", rovid_ido(s.kezdet_ms), s.szoveg))
        .collect()
}

/// SRT felirat (videólejátszók és vágóprogramok olvassák).
pub fn srt(szegmensek: &[Szegmens]) -> String {
    let mut ki = String::new();
    for (i, s) in szegmensek.iter().enumerate() {
        ki.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            srt_ido(s.kezdet_ms),
            srt_ido(s.veg_ms.max(s.kezdet_ms + 1)),
            s.szoveg
        ));
    }
    ki
}

/// 00:01:23,450 formátum (SRT)
pub fn srt_ido(ms: i64) -> String {
    let ms = ms.max(0);
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        (ms / 60_000) % 60,
        (ms / 1000) % 60,
        ms % 1000
    )
}

/// 01:23 vagy 1:01:23 formátum (kijelzéshez)
pub fn rovid_ido(ms: i64) -> String {
    let mp = ms.max(0) / 1000;
    if mp >= 3600 {
        format!("{}:{:02}:{:02}", mp / 3600, (mp / 60) % 60, mp % 60)
    } else {
        format!("{:02}:{:02}", mp / 60, mp % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sz(a: i64, b: i64, t: &str) -> Szegmens {
        Szegmens { szavak: Vec::new(), kezdet_ms: a, veg_ms: b, szoveg: t.into() }
    }

    #[test]
    fn szotar() {
        assert_eq!(szotar_szavak("Pettiee, Smart Day;  Kovács   Péter\nsmart day,,"), vec!["Pettiee", "Smart Day", "Kovács Péter"]);
        assert_eq!(szotar_prompt("Pettiee, Smart Day"), "Pettiee, Smart Day.");
        assert_eq!(szotar_prompt("  "), "");
        assert!(szotar_prompt(&"hosszúszó, ".repeat(200)).chars().count() <= 601);
    }

    #[test]
    fn tordeles_rovid_es_ket_sor() {
        let s = vec![sz(0, 1000, "Rövid mondat.")];
        assert_eq!(tordeles(&s), s);
        let t = tordeles(&[sz(0, 4000, "Holnap délelőtt tízkor megyek a fogorvoshoz, utána bevásárlás.")]);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].szoveg, "Holnap délelőtt tízkor megyek a\nfogorvoshoz, utána bevásárlás.");
    }

    #[test]
    fn tordeles_hosszu_szegmens() {
        let szoveg = "Ez egy nagyon hosszú mondat, amit a beszélő egy levegővel mondott el. Utána jött még egy mondat, amely szintén elég hosszú ahhoz, hogy ne férjen el egy feliratban, és még tovább is tart.";
        let t = tordeles(&[sz(10_000, 20_000, szoveg)]);
        assert!(t.len() >= 3, "{t:?}");
        for f in &t {
            let sorok: Vec<&str> = f.szoveg.lines().collect();
            assert!(sorok.len() <= 2, "{f:?}");
            assert!(sorok.iter().all(|l| l.chars().count() <= SOR_MAX), "{f:?}");
        }
        // az idők folytonosak és lefedik az eredetit
        assert_eq!(t[0].kezdet_ms, 10_000);
        assert_eq!(t.last().unwrap().veg_ms, 20_000);
        for w in t.windows(2) {
            assert_eq!(w[0].veg_ms, w[1].kezdet_ms);
        }
        // az első felirat mondatvégnél ér véget
        assert!(t[0].szoveg.ends_with("el."), "{:?}", t[0].szoveg);
        // egyetlen szó sem veszett el
        let vissza: String = t.iter().map(|f| f.szoveg.replace('\n', " ")).collect::<Vec<_>>().join(" ");
        assert_eq!(vissza, szoveg);
        // kétnyelvű szegmens változatlan
        let k = sz(0, 1, "Hosszú eredeti mondat, ami bőven több mint negyvenkét karakter\nLong translation");
        assert_eq!(tordeles(&[k.clone()]), vec![k]);
    }

    #[test]
    fn idoformatumok() {
        assert_eq!(srt_ido(0), "00:00:00,000");
        assert_eq!(srt_ido(3_723_456), "01:02:03,456");
        assert_eq!(rovid_ido(83_000), "01:23");
        assert_eq!(rovid_ido(3_723_000), "1:02:03");
    }

    #[test]
    fn exportok() {
        let s = vec![sz(0, 1500, "Szia!"), sz(1600, 3000, "Hogy vagy?"), sz(6000, 7000, "Új bekezdés.")];
        assert_eq!(szovegkent(&s), "Szia! Hogy vagy?\n\nÚj bekezdés.\n");
        assert_eq!(
            srt(&s[..1]),
            "1\n00:00:00,000 --> 00:00:01,500\nSzia!\n\n"
        );
        assert_eq!(idobelyeges_szoveg(&s[2..]), "[00:06] Új bekezdés.\n");
    }

    #[test]
    fn atmintavetelezes_megorzi_a_hosszt_es_a_hangot() {
        // 1 másodperc 440 Hz-es szinusz 44,1 kHz-en
        let be: Vec<f32> = (0..44_100)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin())
            .collect();
        let ki = atmintavetelez(&be, 44_100, 16_000);
        assert!((ki.len() as i64 - 16_000).abs() <= 1);
        // a 440 Hz-es hang megmarad: összevetjük az ideális 16 kHz-es szinusszal
        let hiba: f32 = ki[100..15_900]
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let t = (i + 100) as f32 / 16_000.0;
                (v - (2.0 * std::f32::consts::PI * 440.0 * t).sin()).abs()
            })
            .fold(0.0, f32::max);
        assert!(hiba < 0.02, "túl nagy eltérés: {hiba}");
    }

    #[test]
    fn szavak_tokenekbol_ekezettel() {
        // az „ő” két bájtja két tokenre esik szét
        let o = "ő".as_bytes();
        let t = vec![
            (b" Sz".to_vec(), 100, 150),
            (b"ia".to_vec(), 150, 200),
            (vec![b' ', b'k', o[0]], 300, 350),
            (vec![o[1], b'r'], 350, 400),
            (b"!".to_vec(), 400, 410),
        ];
        let w = szavak_tokenekbol(&t, 0, 1000);
        assert_eq!(w.iter().map(|x| x.szoveg.as_str()).collect::<Vec<_>>(), ["Szia", "kőr!"]);
        assert_eq!((w[0].kezdet_ms, w[0].veg_ms), (100, 300));
        assert_eq!((w[1].kezdet_ms, w[1].veg_ms), (300, 1000));
    }

    #[test]
    fn tordeles_szavakkal() {
        let szoveg = "Holnap délelőtt tízkor megyek a fogorvoshoz, utána pedig bevásárolni megyek a nagy piacra, ahol almát veszek.";
        let szavak: Vec<Szo> = szoveg
            .split(' ')
            .enumerate()
            .map(|(i, w)| Szo { kezdet_ms: i as i64 * 500, veg_ms: i as i64 * 500 + 500, szoveg: w.into() })
            .collect();
        let n = szavak.len() as i64;
        let s = Szegmens { kezdet_ms: 0, veg_ms: n * 500, szoveg: szoveg.into(), szavak };
        let t = tordeles(&[s]);
        assert!(t.len() >= 2);
        // minden szó megvan, sorrendben, és a darabok ideje a szavakéból jön
        let osszes: Vec<String> = t.iter().flat_map(|d| d.szavak.iter().map(|w| w.szoveg.clone())).collect();
        assert_eq!(osszes.join(" "), szoveg);
        for d in &t {
            assert_eq!(d.kezdet_ms, d.szavak[0].kezdet_ms);
            assert_eq!(d.veg_ms, d.szavak.last().unwrap().veg_ms);
        }
    }
}
