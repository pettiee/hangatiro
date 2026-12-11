//! Folyamatos diktálás: gyorsbillentyűvel be- és kikapcsolható. Bekapcsolva a program
//! hallgatja a mikrofont, és minden rövid szünet után átírja az elhangzott mondatot, majd
//! beírja oda, ahol a kurzor áll (bármelyik programban). Az átírás a főablak beállításai
//! szerint megy: a gépen (a modell betöltve marad) vagy a Groqnál, a beállított nyelven.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::motor;

/// Mivel és hogyan írjuk át a diktálást (a főablak beállításaiból).
#[derive(Clone, PartialEq)]
pub struct Beallitas {
    pub mod_: Mod,
    pub nyelv: String,
    pub szotar: String,
}

#[derive(Clone, PartialEq)]
pub enum Mod {
    /// a modellfájl és a neve (a hibaüzenethez)
    Helyi { modell: PathBuf, nev: String },
    Groq { kulcs: String, modell: String },
}

/// A diktálás állapota a felületnek.
#[derive(Clone, PartialEq)]
pub enum Allapot {
    Ki,
    /// a modell betöltése (első bekapcsoláskor pár másodperc)
    Betoltes,
    /// hallgat; a szöveg az utoljára beírt mondat
    Hallgat,
    /// éppen átír egy mondatot
    Atir,
    Hiba(String),
}

pub struct Diktalas {
    fut: Arc<AtomicBool>,
    pub allapot: Arc<Mutex<Allapot>>,
    /// az utoljára beírt szöveg (a felületen látszik)
    pub utolso: Arc<Mutex<String>>,
    pub beallitas: Arc<Mutex<Option<Beallitas>>>,
    frissites: Arc<dyn Fn() + Send + Sync>,
}

/// A gyorsbillentyű leírása a felületen.
pub const GYORSBILLENTYU: &str = if cfg!(target_os = "macos") { "⌃⌥D (Control + Option + D)" } else { "Ctrl + Alt + D" };

impl Diktalas {
    /// `frissites`: a felület újrarajzolását kéri (állapotváltozáskor).
    pub fn uj(frissites: Arc<dyn Fn() + Send + Sync>) -> Diktalas {
        Diktalas {
            fut: Arc::new(AtomicBool::new(false)),
            allapot: Arc::new(Mutex::new(Allapot::Ki)),
            utolso: Arc::new(Mutex::new(String::new())),
            beallitas: Arc::new(Mutex::new(None)),
            frissites,
        }
    }

    pub fn bekapcsolva(&self) -> bool {
        self.fut.load(Ordering::SeqCst)
    }

    /// Be- vagy kikapcsolás (a gyorsbillentyű és a gomb is ezt hívja).
    pub fn valtas(&self) {
        if self.fut.swap(false, Ordering::SeqCst) {
            // kikapcsolás: a szál befejezi az épp elhangzó mondatot, aztán leáll
            hangjelzes(false);
            return;
        }
        let Some(beallitas) = self.beallitas.lock().unwrap().clone() else { return };
        self.fut.store(true, Ordering::SeqCst);
        hangjelzes(true);
        let (fut, allapot, utolso, frissites) =
            (self.fut.clone(), self.allapot.clone(), self.utolso.clone(), self.frissites.clone());
        std::thread::spawn(move || {
            let all = |a: Allapot| {
                *allapot.lock().unwrap() = a;
                frissites();
            };
            let eredmeny = futtatas(&beallitas, &fut, &all, &|t: &str| {
                *utolso.lock().unwrap() = t.to_string();
            });
            fut.store(false, Ordering::SeqCst);
            match eredmeny {
                Ok(()) => all(Allapot::Ki),
                Err(e) => {
                    hangjelzes(false);
                    all(Allapot::Hiba(e));
                }
            }
        });
    }
}

/// A diktálás fő ciklusa (külön szálon fut, amíg `fut` igaz).
fn futtatas(b: &Beallitas, fut: &AtomicBool, allapot: &dyn Fn(Allapot), beirva: &dyn Fn(&str)) -> Result<(), String> {
    // 1. a felismerő (a gépen futó átírásnál a modell betöltve marad a következő bekapcsolásig)
    let felismero = match &b.mod_ {
        Mod::Helyi { modell, nev } => {
            if !modell.is_file() {
                return Err(format!("A(z) „{nev}” modell nincs letöltve. Töltsd le a főablakban, vagy válts Groqra."));
            }
            allapot(Allapot::Betoltes);
            Some(felismero_betoltes(modell)?)
        }
        Mod::Groq { kulcs, .. } if kulcs.trim().is_empty() => {
            return Err("A Groqhoz API-kulcs kell (a főablakban adható meg).".into());
        }
        Mod::Groq { .. } => None,
    };

    // 2. mikrofon
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let (_folyam, rata) = mikrofon(tx)?;
    let mut figyelo = Szunetfigyelo::uj(rata);
    let mut beiro = Beiro::uj()?;
    allapot(Allapot::Hallgat);

    let mut atiras = |darab: Vec<f32>| -> Result<(), String> {
        allapot(Allapot::Atir);
        let hang = motor::atmintavetelez(&darab, rata, motor::MINTAVETEL);
        let szoveg = match (&b.mod_, &felismero) {
            (Mod::Helyi { .. }, Some(f)) => f.lock().unwrap().atir(&hang, &b.nyelv, &b.szotar)?,
            (Mod::Groq { kulcs, modell }, _) => {
                let leall = Arc::new(AtomicBool::new(false));
                let sz = crate::groq::atiras(kulcs, modell, &hang, &b.nyelv, &b.szotar, Arc::new(|_| {}), Arc::new(|_| {}), leall)?;
                sz.iter().map(|s| s.szoveg.as_str()).collect::<Vec<_>>().join(" ")
            }
            _ => String::new(),
        };
        let hossz_mp = hang.len() as f32 / motor::MINTAVETEL as f32;
        if let Some(t) = tisztitas(&szoveg, hossz_mp) {
            beiro.ir(&t)?;
            beirva(&t);
        }
        allapot(Allapot::Hallgat);
        Ok(())
    };

    while fut.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(mintak) => {
                for darab in figyelo.betesz(&mintak) {
                    atiras(darab)?;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("A mikrofon leállt.".into()),
        }
    }
    // kikapcsoláskor az épp elhangzó mondat is bekerül
    while let Ok(mintak) = rx.try_recv() {
        for darab in figyelo.betesz(&mintak) {
            atiras(darab)?;
        }
    }
    if let Some(darab) = figyelo.lezar() {
        atiras(darab)?;
    }
    Ok(())
}

/// A betöltött modell (a következő bekapcsoláskor nem kell újra betölteni).
static FELISMERO: Mutex<Option<(PathBuf, Arc<Mutex<motor::Felismero>>)>> = Mutex::new(None);

fn felismero_betoltes(modell: &PathBuf) -> Result<Arc<Mutex<motor::Felismero>>, String> {
    let mut f = FELISMERO.lock().unwrap();
    if let Some((ut, fel)) = f.as_ref()
        && ut == modell
    {
        return Ok(fel.clone());
    }
    *f = None; // a régi modell felszabadítása az új betöltése előtt
    let uj = Arc::new(Mutex::new(motor::Felismero::uj(modell)?));
    *f = Some((modell.clone(), uj.clone()));
    Ok(uj)
}

// ---------------------------------------------------------------------------
// Szünetek felismerése
// ---------------------------------------------------------------------------

/// A mikrofon hangját mondatokra bontja a szünetek mentén. A háttérzaj szintjét
/// folyamatosan követi, így csendes és zajosabb szobában is működik.
pub struct Szunetfigyelo {
    keret: usize,
    maradek: Vec<f32>,
    zaj: f32,
    elotte: VecDeque<f32>,
    elotte_max: usize,
    darab: Vec<f32>,
    folyik: bool,
    hangos_egymas: usize,
    beszed_keretek: usize,
    csend_keretek: usize,
    rata: u32,
}

const KERET_MS: usize = 30;
/// ekkora szünet zár le egy mondatot
const SZUNET_MS: usize = 700;
/// a beszéd eleje elé ennyi hang kerül (hogy az első szótag ne vágódjon le)
const ELOTTE_MS: usize = 300;
/// ennél rövidebb hang (pl. köhintés, kattanás) nem kerül átírásra
const MIN_BESZED_MS: usize = 250;
/// ennél hosszabb mondatot szünet nélkül is elvágunk
const MAX_DARAB_MS: usize = 25_000;

impl Szunetfigyelo {
    pub fn uj(rata: u32) -> Szunetfigyelo {
        let ms = |m: usize| rata as usize * m / 1000;
        Szunetfigyelo {
            keret: ms(KERET_MS).max(1),
            maradek: Vec::new(),
            zaj: -1.0,
            elotte: VecDeque::new(),
            elotte_max: ms(ELOTTE_MS),
            darab: Vec::new(),
            folyik: false,
            hangos_egymas: 0,
            beszed_keretek: 0,
            csend_keretek: 0,
            rata,
        }
    }

    /// Új hangminták; visszaadja a közben lezárult mondatokat.
    pub fn betesz(&mut self, mintak: &[f32]) -> Vec<Vec<f32>> {
        self.maradek.extend_from_slice(mintak);
        let mut ki = Vec::new();
        let mut i = 0;
        while i + self.keret <= self.maradek.len() {
            let keret: Vec<f32> = self.maradek[i..i + self.keret].to_vec();
            i += self.keret;
            if let Some(d) = self.keret_feldolgozas(&keret) {
                ki.push(d);
            }
        }
        self.maradek.drain(..i);
        ki
    }

    /// A még folyamatban lévő mondat lezárása (kikapcsoláskor).
    pub fn lezar(&mut self) -> Option<Vec<f32>> {
        if self.folyik {
            self.folyik = false;
            if self.beszed_keretek * KERET_MS >= MIN_BESZED_MS {
                self.beszed_keretek = 0;
                return Some(std::mem::take(&mut self.darab));
            }
        }
        None
    }

    fn keret_feldolgozas(&mut self, keret: &[f32]) -> Option<Vec<f32>> {
        let rms = (keret.iter().map(|x| x * x).sum::<f32>() / keret.len() as f32).sqrt();
        if self.zaj < 0.0 {
            // csendes szobát feltételezünk: ha rögtön beszéddel indul, azt se hagyjuk ki
            self.zaj = rms.clamp(0.0005, 0.002);
        }
        let be = (self.zaj * 3.0).max(0.006);
        let ki = (self.zaj * 2.0).max(0.004);

        if !self.folyik {
            // a zajszint lefelé gyorsan, felfelé lassan követi a hangot
            self.zaj = if rms < self.zaj { 0.9 * self.zaj + 0.1 * rms } else { 0.995 * self.zaj + 0.005 * rms };
            self.zaj = self.zaj.max(0.0005);
            self.hangos_egymas = if rms > be { self.hangos_egymas + 1 } else { 0 };
            self.elotte.extend(keret.iter().copied());
            while self.elotte.len() > self.elotte_max + keret.len() {
                self.elotte.pop_front();
            }
            if self.hangos_egymas >= 2 {
                self.folyik = true;
                self.darab = self.elotte.drain(..).collect();
                self.beszed_keretek = 2;
                self.csend_keretek = 0;
            }
            return None;
        }

        self.darab.extend_from_slice(keret);
        if rms > ki {
            self.beszed_keretek += 1;
            self.csend_keretek = 0;
        } else {
            self.csend_keretek += 1;
        }
        let hossz_ms = self.darab.len() * 1000 / self.rata as usize;
        if self.csend_keretek * KERET_MS >= SZUNET_MS || hossz_ms >= MAX_DARAB_MS {
            let szunet = self.csend_keretek * KERET_MS >= SZUNET_MS;
            if szunet {
                // a végéről a csend nagy része levágható (200 ms marad)
                let marad = self.rata as usize * 200 / 1000;
                let vagas = (self.csend_keretek * self.keret).saturating_sub(marad);
                self.darab.truncate(self.darab.len() - vagas.min(self.darab.len()));
                self.folyik = false;
                self.hangos_egymas = 0;
            }
            let eleg = self.beszed_keretek * KERET_MS >= MIN_BESZED_MS;
            self.beszed_keretek = 0;
            self.csend_keretek = 0;
            let d = std::mem::take(&mut self.darab);
            return eleg.then_some(d);
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Szöveg
// ---------------------------------------------------------------------------

/// A Whisper csendes vagy zajos részeknél néha „kitalál” ilyen mondatokat.
const KITALALT: [&str; 12] = [
    "köszönöm a figyelmet",
    "köszönöm szépen a figyelmet",
    "köszönöm, hogy megnézted",
    "köszönöm hogy megnézték",
    "feliratok",
    "felirat",
    "thank you",
    "thanks for watching",
    "thank you for watching",
    "subtitles by",
    "untertitel",
    "vielen dank",
];

/// Az átírt mondat tisztítása; `None`, ha nincs mit beírni.
pub fn tisztitas(szoveg: &str, hossz_mp: f32) -> Option<String> {
    let t = szoveg.split_whitespace().collect::<Vec<_>>().join(" ");
    // zárójeles megjegyzések elhagyása, pl. [Zene] vagy (nevetés)
    let mut zarojel_nelkul = String::new();
    let mut melyseg = 0i32;
    for c in t.chars() {
        match c {
            '[' | '(' => melyseg += 1,
            ']' | ')' => melyseg = (melyseg - 1).max(0),
            _ if melyseg == 0 => zarojel_nelkul.push(c),
            _ => {}
        }
    }
    let tiszta = zarojel_nelkul.split_whitespace().collect::<Vec<_>>().join(" ");
    let tiszta = tiszta.trim();
    let betuk: String = tiszta.chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == ',').collect::<String>().to_lowercase();
    if betuk.trim().is_empty() {
        return None;
    }
    if hossz_mp < 4.0 && KITALALT.iter().any(|k| betuk.trim().trim_matches(',').trim() == *k || betuk.starts_with("feliratok")) {
        return None;
    }
    Some(tiszta.to_string())
}

/// A szöveg beírása az éppen aktív programba.
struct Beiro {
    enigo: enigo::Enigo,
    elso: bool,
}

impl Beiro {
    fn uj() -> Result<Beiro, String> {
        let beall = enigo::Settings { open_prompt_to_get_permissions: true, ..Default::default() };
        let enigo = enigo::Enigo::new(&beall).map_err(|e| {
            if cfg!(target_os = "macos") {
                "A diktáláshoz engedélyezd a Hangátírót: Rendszerbeállítások → Adatvédelem és biztonság → \
                 Kisegítő lehetőségek. Utána kapcsold be újra a diktálást."
                    .to_string()
            } else {
                format!("Nem sikerült a billentyűzetet elérni: {e}")
            }
        })?;
        Ok(Beiro { enigo, elso: true })
    }

    fn ir(&mut self, t: &str) -> Result<(), String> {
        use enigo::Keyboard;
        // a mondatok közé szóköz kerül (az első elé nem)
        let szoveg = if self.elso { t.to_string() } else { format!(" {t}") };
        self.elso = false;
        self.enigo.text(&szoveg).map_err(|e| format!("Nem sikerült beírni a szöveget: {e}"))
    }
}

// ---------------------------------------------------------------------------
// Mikrofon
// ---------------------------------------------------------------------------

/// Elindítja a mikrofont; a hang (egycsatornás, a mikrofon saját mintavételezésével)
/// a csatornán érkezik. A visszaadott folyamot életben kell tartani.
fn mikrofon(tx: mpsc::Sender<Vec<f32>>) -> Result<(cpal::Stream, u32), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let eszkoz = host.default_input_device().ok_or_else(|| "Nem található mikrofon.".to_string())?;
    let konf = eszkoz.default_input_config().map_err(|e| mikrofon_hiba(&e.to_string()))?;
    let csat = konf.channels() as usize;
    let rata = konf.sample_rate();
    let hiba = |e: cpal::Error| eprintln!("Mikrofonhiba: {e}");

    fn kuld<T: Copy>(adat: &[T], csat: usize, tx: &mpsc::Sender<Vec<f32>>, f: impl Fn(T) -> f32) {
        let mono: Vec<f32> = adat.chunks(csat.max(1)).map(|k| k.iter().map(|&x| f(x)).sum::<f32>() / k.len() as f32).collect();
        let _ = tx.send(mono);
    }
    let cfg = konf.config();
    let folyam = match konf.sample_format() {
        cpal::SampleFormat::F32 => eszkoz.build_input_stream(cfg, move |d: &[f32], _: &_| kuld(d, csat, &tx, |x| x), hiba, None),
        cpal::SampleFormat::I16 => eszkoz.build_input_stream(cfg, move |d: &[i16], _: &_| kuld(d, csat, &tx, |x| x as f32 / 32768.0), hiba, None),
        cpal::SampleFormat::I32 => {
            eszkoz.build_input_stream(cfg, move |d: &[i32], _: &_| kuld(d, csat, &tx, |x| x as f32 / 2_147_483_648.0), hiba, None)
        }
        cpal::SampleFormat::U16 => {
            eszkoz.build_input_stream(cfg, move |d: &[u16], _: &_| kuld(d, csat, &tx, |x| (x as f32 - 32768.0) / 32768.0), hiba, None)
        }
        f => return Err(format!("A mikrofon hangformátuma nem támogatott ({f:?}).")),
    }
    .map_err(|e| mikrofon_hiba(&e.to_string()))?;
    folyam.play().map_err(|e| mikrofon_hiba(&e.to_string()))?;
    Ok((folyam, rata))
}

fn mikrofon_hiba(e: &str) -> String {
    if cfg!(target_os = "macos") {
        format!(
            "Nem sikerült elindítani a mikrofont ({e}). Engedélyezd: Rendszerbeállítások → Adatvédelem és biztonság → Mikrofon → Hangátíró."
        )
    } else if cfg!(windows) {
        format!(
            "Nem sikerült elindítani a mikrofont ({e}). Nézd meg: Gépház → Adatvédelem és biztonság → Mikrofon → „Asztali alkalmazások hozzáférhetnek a mikrofonhoz”."
        )
    } else {
        format!("Nem sikerült elindítani a mikrofont ({e}).")
    }
}

// ---------------------------------------------------------------------------
// Hangjelzés be- és kikapcsoláskor
// ---------------------------------------------------------------------------

fn hangjelzes(be: bool) {
    std::thread::spawn(move || {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn Beep(frekvencia: u32, ido_ms: u32) -> i32;
            }
            // SAFETY: egyszerű rendszerhívás
            unsafe {
                if be {
                    Beep(660, 70);
                    Beep(990, 90);
                } else {
                    Beep(990, 70);
                    Beep(660, 90);
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            let hang = if be { "Tink" } else { "Pop" };
            let _ = std::process::Command::new("afplay").arg(format!("/System/Library/Sounds/{hang}.aiff")).status();
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = be;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// zaj + beszédszerű hang + szünet + beszéd: két mondat
    #[test]
    fn ket_mondat_szunettel() {
        let rata = 16_000;
        let zaj = |ms: usize| -> Vec<f32> { (0..rata as usize * ms / 1000).map(|i| ((i * 7919) % 13) as f32 / 13.0 * 0.004 - 0.002).collect() };
        let beszed = |ms: usize| -> Vec<f32> {
            (0..rata as usize * ms / 1000).map(|i| (i as f32 * 0.07).sin() * 0.2 * (1.0 + (i as f32 * 0.002).sin()) / 2.0).collect()
        };
        let mut f = Szunetfigyelo::uj(rata);
        let mut ki = Vec::new();
        for darab in [zaj(1000), beszed(1500), zaj(1000), beszed(800), zaj(900)] {
            // apró darabokban, ahogy a mikrofonból jön
            for d in darab.chunks(441) {
                ki.extend(f.betesz(d));
            }
        }
        assert_eq!(ki.len(), 2, "két mondatot kell találni");
        let mp = |d: &Vec<f32>| d.len() as f32 / rata as f32;
        assert!((1.6..2.3).contains(&mp(&ki[0])), "{}", mp(&ki[0]));
        assert!((0.9..1.6).contains(&mp(&ki[1])), "{}", mp(&ki[1]));
        assert!(f.lezar().is_none());
    }

    #[test]
    fn kattanas_nem_mondat() {
        let mut f = Szunetfigyelo::uj(16_000);
        let mut h = vec![0.0f32; 16_000];
        for x in h.iter_mut().skip(8000).take(1600) {
            *x = 0.3; // 100 ms-os kattanás
        }
        h.extend(vec![0.0; 16_000]);
        assert!(f.betesz(&h).is_empty());
    }

    #[test]
    fn kikapcsolaskor_lezar() {
        let mut f = Szunetfigyelo::uj(16_000);
        let h: Vec<f32> = (0..16_000).map(|i| (i as f32 * 0.07).sin() * 0.2).collect();
        assert!(f.betesz(&h).is_empty());
        assert!(f.lezar().is_some());
    }

    #[test]
    fn tisztitas_szur() {
        assert_eq!(tisztitas("  Szia,  holnap   megyek. ", 2.0).as_deref(), Some("Szia, holnap megyek."));
        assert_eq!(tisztitas("[Zene]", 2.0), None);
        assert_eq!(tisztitas("(nevetés)", 1.0), None);
        assert_eq!(tisztitas("Köszönöm a figyelmet!", 1.5), None);
        assert_eq!(tisztitas("Köszönöm a figyelmet!", 6.0).as_deref(), Some("Köszönöm a figyelmet!"));
        assert_eq!(tisztitas("Feliratok: Kovács Péter", 2.0), None);
        assert_eq!(tisztitas("...", 1.0), None);
    }
}
