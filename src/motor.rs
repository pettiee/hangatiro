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

/// Új szegmens érkezésekor hívott függvény (élő megjelenítéshez).
pub type SzegmensFv = Arc<dyn Fn(Szegmens) + Send + Sync>;
/// Százalékos haladás (0–100) jelzése.
pub type HaladasFv = Arc<dyn Fn(i32) + Send + Sync>;

/// Átírja a hangot szöveggé.
///
/// Először a grafikus egységen (Metal) próbálja, mert az sokkal gyorsabb. Ha ott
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
    uj_szegmens: SzegmensFv,
    haladas: HaladasFv,
    elolrol: impl Fn(),
    leallitas: Arc<AtomicBool>,
) -> Result<(Vec<Szegmens>, bool), String> {
    let gpu_elerheto = cfg!(target_os = "macos");
    if gpu_elerheto {
        match egy_futas(modell, hang, nyelv, true, uj_szegmens.clone(), haladas.clone(), leallitas.clone()) {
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
    egy_futas(modell, hang, nyelv, false, uj_szegmens, haladas, leallitas).map(|sz| (sz, false))
}

fn egy_futas(
    modell: &Path,
    hang: &[f32],
    nyelv: &str,
    gpu: bool,
    uj_szegmens: SzegmensFv,
    haladas: HaladasFv,
    leallitas: Arc<AtomicBool>,
) -> Result<Vec<Szegmens>, String> {
    let mut cparam = WhisperContextParameters::default();
    cparam.use_gpu(gpu);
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
    p.set_translate(false);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_special(false);
    p.set_print_timestamps(false);

    p.set_segment_callback_safe(move |d: whisper_rs::SegmentCallbackData| {
        let szoveg = d.text.trim().to_string();
        if !szoveg.is_empty() {
            uj_szegmens(Szegmens {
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

    let mut ki = Vec::new();
    for szeg in allapot.as_iter() {
        let szoveg = szeg
            .to_str_lossy()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if !szoveg.is_empty() {
            ki.push(Szegmens {
                kezdet_ms: szeg.start_timestamp() * 10,
                veg_ms: szeg.end_timestamp() * 10,
                szoveg,
            });
        }
    }
    Ok(ki)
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
        Szegmens { kezdet_ms: a, veg_ms: b, szoveg: t.into() }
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
}
