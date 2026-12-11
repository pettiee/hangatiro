//! Folyamatos diktálás: gyorsbillentyűvel be- és kikapcsolható. Bekapcsolva a program
//! hallgatja a mikrofont, és beszéd közben, szünet nélkül is folyamatosan beírja az
//! elhangzott szöveget oda, ahol a kurzor áll (bármelyik programban). A teljes diktált
//! szöveg a főablakban is megmarad (másolható, menthető). Az átírás a főablak beállításai
//! szerint megy: a gépen (a modell betöltve marad) vagy a Groqnál, a beállított nyelven.
//!
//! Működés (helyben): a program kb. másodpercenként újra átírja az eddig elhangzott
//! részt, és azokat a szavakat, amelyeket két egymás utáni átírás ugyanúgy hozott,
//! véglegesnek veszi és beírja; a még bizonytalan végét az ablakban szürkén mutatja.
//! Szünetnél (vagy hosszú mondat közben egy rövid levegővételnél) lezárja az adagot.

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
    /// a szöveget az aktív programba is beírjuk (különben csak az ablakban jelenik meg)
    pub beiras: bool,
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
    /// hallgat és ír
    Hallgat,
    Hiba(String),
}

pub struct Diktalas {
    fut: Arc<AtomicBool>,
    pub allapot: Arc<Mutex<Allapot>>,
    /// a teljes diktált szöveg (a gombok kikapcsolása után is megmarad, amíg ki nem törlöd)
    pub szoveg: Arc<Mutex<String>>,
    /// a még nem végleges, szürkén mutatott vég
    pub elo: Arc<Mutex<String>>,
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
            szoveg: Arc::new(Mutex::new(String::new())),
            elo: Arc::new(Mutex::new(String::new())),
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
            // kikapcsolás: a szál befejezi az épp elhangzó részt, aztán leáll
            hangjelzes(false);
            return;
        }
        let Some(beallitas) = self.beallitas.lock().unwrap().clone() else { return };
        self.fut.store(true, Ordering::SeqCst);
        hangjelzes(true);
        {
            // új alkalom új sorban kezdődik
            let mut sz = self.szoveg.lock().unwrap();
            if !sz.is_empty() && !sz.ends_with('\n') {
                sz.push('\n');
            }
        }
        let (fut, allapot, szoveg, elo, frissites) =
            (self.fut.clone(), self.allapot.clone(), self.szoveg.clone(), self.elo.clone(), self.frissites.clone());
        std::thread::spawn(move || {
            let all = |a: Allapot| {
                *allapot.lock().unwrap() = a;
                frissites();
            };
            let esemeny = |e: Esemeny| {
                match e {
                    Esemeny::Vegleges(t) => {
                        let mut sz = szoveg.lock().unwrap();
                        if !sz.is_empty() && !sz.ends_with('\n') {
                            sz.push(' ');
                        }
                        sz.push_str(&t);
                    }
                    Esemeny::Elo(t) => *elo.lock().unwrap() = t,
                }
                frissites();
            };
            let eredmeny = futtatas(&beallitas, &fut, &all, &esemeny);
            fut.store(false, Ordering::SeqCst);
            elo.lock().unwrap().clear();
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
fn futtatas(b: &Beallitas, fut: &AtomicBool, allapot: &dyn Fn(Allapot), esemeny: &dyn Fn(Esemeny)) -> Result<(), String> {
    // 1. a felismerő (a gépen futó átírásnál a modell betöltve marad a következő bekapcsolásig)
    let (felismero, gyors) = match &b.mod_ {
        Mod::Helyi { modell, nev } => {
            if !modell.is_file() {
                return Err(format!("A(z) „{nev}” modell nincs letöltve. Töltsd le a főablakban, vagy válts Groqra."));
            }
            allapot(Allapot::Betoltes);
            let f = felismero_betoltes(modell)?;
            let gpu = f.lock().unwrap().gpu;
            (Some(f), gpu)
        }
        Mod::Groq { kulcs, .. } if kulcs.trim().is_empty() => {
            return Err("A Groqhoz API-kulcs kell (a főablakban adható meg).".into());
        }
        Mod::Groq { .. } => (None, true),
    };

    // 2. mikrofon és beírás
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let (_folyam, rata) = mikrofon(tx)?;
    let mut beiro = if b.beiras { Some(Beiro::uj()?) } else { None };
    let helyi = felismero.is_some();
    let mut folyamat = Folyamatos::uj(rata, if helyi { Beallitasok::helyi(gyors) } else { Beallitasok::groq() });
    allapot(Allapot::Hallgat);

    let mut atir = |mintak: &[f32], elozo: &str| -> Result<String, String> {
        let hang = motor::atmintavetelez(mintak, rata, motor::MINTAVETEL);
        // a szótár mellé az eddigi szöveg vége: így a nagybetűk, a nevek, a stílus folytatódnak
        let mut kontextus = b.szotar.clone();
        if !elozo.is_empty() {
            if !kontextus.is_empty() {
                kontextus.push(' ');
            }
            kontextus.push_str(elozo);
        }
        match (&b.mod_, &felismero) {
            (Mod::Helyi { .. }, Some(f)) => f.lock().unwrap().atir(&hang, &b.nyelv, &kontextus),
            (Mod::Groq { kulcs, modell }, _) => {
                let leall = Arc::new(AtomicBool::new(false));
                let sz = crate::groq::atiras(kulcs, modell, &hang, &b.nyelv, &kontextus, Arc::new(|_| {}), Arc::new(|_| {}), leall)?;
                Ok(sz.iter().map(|s| s.szoveg.as_str()).collect::<Vec<_>>().join(" "))
            }
            _ => Ok(String::new()),
        }
    };
    let kezel = |esemenyek: Vec<Esemeny>, beiro: &mut Option<Beiro>| -> Result<(), String> {
        for e in esemenyek {
            if let (Esemeny::Vegleges(t), Some(bi)) = (&e, beiro.as_mut()) {
                bi.ir(t)?;
            }
            esemeny(e);
        }
        Ok(())
    };

    while fut.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(mintak) => {
                // a közben összegyűlt hangot egyben dolgozzuk fel (átírás közben is gyűlik)
                let mut mind = mintak;
                while let Ok(tobb) = rx.try_recv() {
                    mind.extend(tobb);
                }
                let e = folyamat.halad(&mind, &mut atir)?;
                kezel(e, &mut beiro)?;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("A mikrofon leállt.".into()),
        }
    }
    // kikapcsoláskor a még hátralévő rész is bekerül
    let mut mind = Vec::new();
    while let Ok(tobb) = rx.try_recv() {
        mind.extend(tobb);
    }
    let mut e = folyamat.halad(&mind, &mut atir)?;
    e.extend(folyamat.lezar(&mut atir)?);
    kezel(e, &mut beiro)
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
// Folyamatos átírás: szünetek, részeredmények
// ---------------------------------------------------------------------------

/// Ami az átírásból kijön.
#[derive(Clone, Debug, PartialEq)]
pub enum Esemeny {
    /// új, végleges szöveg (ezt kell beírni)
    Vegleges(String),
    /// a még bizonytalan vég (csak megjelenítésre; üres, ha nincs)
    Elo(String),
}

/// A folyamat hangolása.
#[derive(Clone, Copy)]
pub struct Beallitasok {
    /// részeredmények: az eddigi rész ennyi időnként újra átírva (0: csak lezáráskor)
    pub atiras_ms: usize,
    /// ekkora adagot már egy rövid levegővételnél is lezárunk
    pub lagy_ms: usize,
    /// ennél hosszabb adagot szünet nélkül is elvágunk
    pub kemeny_ms: usize,
}

impl Beallitasok {
    /// A gépen futó átírás: videókártyán sűrűbben és hosszabb adagokkal, processzoron ritkábban.
    pub fn helyi(gyors: bool) -> Beallitasok {
        if gyors {
            Beallitasok { atiras_ms: 1000, lagy_ms: 12_000, kemeny_ms: 20_000 }
        } else {
            Beallitasok { atiras_ms: 1800, lagy_ms: 6_000, kemeny_ms: 10_000 }
        }
    }
    /// A Groq: hálózati hívásonként fogyasztja a keretet, ezért csak lezáráskor ír át, rövidebb adagokkal.
    pub fn groq() -> Beallitasok {
        Beallitasok { atiras_ms: 0, lagy_ms: 4_000, kemeny_ms: 8_000 }
    }
}

const KERET_MS: usize = 30;
/// ekkora szünet zár le egy adagot
const SZUNET_MS: usize = 700;
/// hosszú adagnál elég ennyi csend is a lezáráshoz (levegővétel)
const LEVEGO_MS: usize = 250;
/// a beszéd eleje elé ennyi hang kerül (hogy az első szótag ne vágódjon le)
const ELOTTE_MS: usize = 300;
/// ennél rövidebb hang (pl. köhintés, kattanás) nem kerül átírásra
const MIN_BESZED_MS: usize = 250;

/// A mikrofon hangját folyamatosan átírja: beszéd közben részeredményeket ad, a stabil
/// szavakat véglegesíti, a szüneteknél lezárja az adagot. A háttérzaj szintjét követi.
pub struct Folyamatos {
    rata: u32,
    cfg: Beallitasok,
    keret: usize,
    maradek: Vec<f32>,
    zaj: f32,
    elotte: VecDeque<f32>,
    elotte_max: usize,
    /// a most gyűjtött adag hangja
    puffer: Vec<f32>,
    folyik: bool,
    hangos_egymas: usize,
    beszed_keretek: usize,
    csend_keretek: usize,
    /// az utolsó átírás óta érkezett minták
    uj_minta: usize,
    /// az utolsó átírás szavai (normalizálva) és az adagból már véglegesített szavak száma
    elozo: Vec<String>,
    vegleges: usize,
    /// az adagból már véglegesített szavak (normalizálva)
    kesz: Vec<String>,
    /// az eddigi szöveg vége (az átírás környezetének)
    eddigi: String,
    /// az adag kezdete előtti szöveg: ez az átírás környezete (az adag saját, már beírt szavai nem lehetnek benne,
    /// különben a Whisper nem ismétli meg őket, és a két átírás nem vethető össze)
    kontextus: String,
}

impl Folyamatos {
    pub fn uj(rata: u32, cfg: Beallitasok) -> Folyamatos {
        let ms = |m: usize| rata as usize * m / 1000;
        Folyamatos {
            rata,
            cfg,
            keret: ms(KERET_MS).max(1),
            maradek: Vec::new(),
            zaj: -1.0,
            elotte: VecDeque::new(),
            elotte_max: ms(ELOTTE_MS),
            puffer: Vec::new(),
            folyik: false,
            hangos_egymas: 0,
            beszed_keretek: 0,
            csend_keretek: 0,
            uj_minta: 0,
            elozo: Vec::new(),
            vegleges: 0,
            kesz: Vec::new(),
            eddigi: String::new(),
            kontextus: String::new(),
        }
    }

    fn ms(&self, minta: usize) -> usize {
        minta * 1000 / self.rata as usize
    }

    /// Új hangminták; az átírást az `atir(hang, eddigi_szoveg)` végzi. Visszaadja, mi lett végleges.
    pub fn halad(
        &mut self,
        mintak: &[f32],
        atir: &mut dyn FnMut(&[f32], &str) -> Result<String, String>,
    ) -> Result<Vec<Esemeny>, String> {
        self.maradek.extend_from_slice(mintak);
        let mut ki = Vec::new();
        let mut i = 0;
        while i + self.keret <= self.maradek.len() {
            let keret: Vec<f32> = self.maradek[i..i + self.keret].to_vec();
            i += self.keret;
            self.uj_minta += if self.folyik { self.keret } else { 0 };
            if self.keret_feldolgozas(&keret) {
                // az adag véget ért (szünet vagy hosszú adag): lezárás
                self.lezaras(atir, &mut ki)?;
            }
        }
        self.maradek.drain(..i);
        // beszéd közben időnként részeredmény
        if self.folyik && self.cfg.atiras_ms > 0 && self.ms(self.uj_minta) >= self.cfg.atiras_ms && self.ms(self.puffer.len()) >= 800 {
            self.reszeredmeny(atir, &mut ki)?;
        }
        Ok(ki)
    }

    /// Kikapcsoláskor: a még folyamatban lévő adag lezárása.
    pub fn lezar(
        &mut self,
        atir: &mut dyn FnMut(&[f32], &str) -> Result<String, String>,
    ) -> Result<Vec<Esemeny>, String> {
        let mut ki = Vec::new();
        if self.folyik {
            self.folyik = false;
            self.lezaras(atir, &mut ki)?;
        }
        Ok(ki)
    }

    /// `true`, ha az adag véget ért.
    fn keret_feldolgozas(&mut self, keret: &[f32]) -> bool {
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
                self.puffer = self.elotte.drain(..).collect();
                self.beszed_keretek = 2;
                self.csend_keretek = 0;
                self.uj_minta = self.puffer.len();
                self.elozo.clear();
                self.vegleges = 0;
                self.kesz.clear();
                self.kontextus = self.eddigi.clone();
            }
            return false;
        }

        self.puffer.extend_from_slice(keret);
        if rms > ki {
            self.beszed_keretek += 1;
            self.csend_keretek = 0;
        } else {
            self.csend_keretek += 1;
        }
        let hossz = self.ms(self.puffer.len());
        let csend = self.csend_keretek * KERET_MS;
        let vege = csend >= SZUNET_MS || (hossz >= self.cfg.lagy_ms && csend >= LEVEGO_MS) || hossz >= self.cfg.kemeny_ms;
        if vege {
            // a végéről a csend nagy része levágható (200 ms marad)
            let marad = self.rata as usize * 200 / 1000;
            let vagas = (self.csend_keretek * self.keret).saturating_sub(marad);
            self.puffer.truncate(self.puffer.len() - vagas.min(self.puffer.len()));
            // szünet után új beszédet várunk; hosszú adagnál a beszéd folytatódhat: azt is
            // újra észleljük (az előtte puffer üres, így nincs ismétlés)
            self.folyik = false;
            self.hangos_egymas = 0;
            self.elotte.clear();
        }
        vege
    }

    /// Az adag átírása részeredményként: a két átírásban egyező szavak végleges lesz.
    fn reszeredmeny(
        &mut self,
        atir: &mut dyn FnMut(&[f32], &str) -> Result<String, String>,
        ki: &mut Vec<Esemeny>,
    ) -> Result<(), String> {
        self.uj_minta = 0;
        let szoveg = atir(&self.puffer, &self.kontextus)?;
        let szavak: Vec<&str> = szoveg.split_whitespace().collect();
        let norm: Vec<String> = szavak.iter().map(|w| normalizalt(w)).collect();
        let egyezo = norm.iter().zip(&self.elozo).take_while(|(a, b)| a == b && !a.is_empty()).count();
        if egyezo > self.vegleges {
            let uj = szavak[self.vegleges..egyezo].join(" ");
            self.kesz.extend(norm[self.vegleges..egyezo].iter().cloned());
            self.vegleges = egyezo;
            self.veglegesites(&uj, ki);
        }
        let elo = szavak[self.vegleges.min(szavak.len())..].join(" ");
        ki.push(Esemeny::Elo(tisztitas(&elo, 99.0).unwrap_or_default()));
        self.elozo = norm;
        Ok(())
    }

    /// Az adag lezárása: a maradék szöveg is végleges lesz.
    fn lezaras(
        &mut self,
        atir: &mut dyn FnMut(&[f32], &str) -> Result<String, String>,
        ki: &mut Vec<Esemeny>,
    ) -> Result<(), String> {
        let puffer = std::mem::take(&mut self.puffer);
        let beszed_ms = self.beszed_keretek * KERET_MS;
        let hossz_mp = puffer.len() as f32 / self.rata as f32;
        let kesz = std::mem::take(&mut self.kesz);
        self.beszed_keretek = 0;
        self.csend_keretek = 0;
        self.uj_minta = 0;
        self.elozo.clear();
        self.vegleges = 0;
        ki.push(Esemeny::Elo(String::new()));
        if beszed_ms < MIN_BESZED_MS || puffer.is_empty() {
            return Ok(());
        }
        let szoveg = atir(&puffer, &self.kontextus)?;
        let szavak: Vec<&str> = szoveg.split_whitespace().collect();
        let norm: Vec<String> = szavak.iter().map(|w| normalizalt(w)).collect();
        // hol folytatódik a lezáró átírás a már beírt szavak után? (a két átírás kissé eltérhet)
        let kezdet = if kesz.is_empty() {
            0
        } else if norm.len() >= kesz.len() && norm[..kesz.len()] == kesz[..] {
            kesz.len()
        } else if let Some(h) = norm.iter().rposition(|w| Some(w) == kesz.last()) {
            h + 1
        } else {
            kesz.len().min(norm.len())
        };
        if szavak.len() > kezdet {
            let uj = szavak[kezdet..].join(" ");
            // a csendben „kitalált” mondatokat csak akkor szűrjük, ha semmit sem írtunk már be az adagból
            let t = if kesz.is_empty() { tisztitas(&uj, hossz_mp) } else { tisztitas(&uj, 99.0) };
            if let Some(t) = t {
                self.veglegesites(&t, ki);
            }
        }
        Ok(())
    }

    fn veglegesites(&mut self, uj: &str, ki: &mut Vec<Esemeny>) {
        let Some(t) = tisztitas(uj, 99.0) else { return };
        self.eddigi.push(' ');
        self.eddigi.push_str(&t);
        // csak az utolsó ~120 karakter kell környezetnek (szóhatáron)
        let darab = self.eddigi.chars().count();
        if darab > 120 {
            let vag: String = self.eddigi.chars().skip(darab - 120).collect();
            self.eddigi = vag.split_once(' ').map(|(_, r)| r.to_string()).unwrap_or(vag);
        }
        self.eddigi = self.eddigi.trim().to_string();
        ki.push(Esemeny::Vegleges(t));
    }
}

/// Szó összehasonlításhoz: kisbetű, írásjelek nélkül.
fn normalizalt(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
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

    const RATA: u32 = 16_000;
    fn zaj(ms: usize) -> Vec<f32> {
        (0..RATA as usize * ms / 1000).map(|i| ((i * 7919) % 13) as f32 / 13.0 * 0.004 - 0.002).collect()
    }
    fn beszed(ms: usize) -> Vec<f32> {
        (0..RATA as usize * ms / 1000).map(|i| (i as f32 * 0.07).sin() * 0.2 * (1.0 + (i as f32 * 0.002).sin()) / 2.0).collect()
    }
    /// ál-átíró: másodpercenként két szó, w1 w2 …
    fn al_atiro(mintak: &[f32], _: &str) -> Result<String, String> {
        let n = (mintak.len() as f32 / RATA as f32 * 2.0) as usize;
        Ok((1..=n).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" "))
    }
    /// apró darabokban adagolja a hangot, ahogy a mikrofonból jön; (hangpozíció mp-ben, esemény)
    fn betaplal(f: &mut Folyamatos, hang: &[f32]) -> Vec<(f32, Esemeny)> {
        let mut ki = Vec::new();
        let mut at = al_atiro;
        for (i, d) in hang.chunks(441).enumerate() {
            for e in f.halad(d, &mut at).unwrap() {
                ki.push(((i * 441) as f32 / RATA as f32, e));
            }
        }
        ki
    }

    #[test]
    fn szunet_nelkul_is_ir_beszed_kozben() {
        // 14 mp megszakítatlan beszéd, utána csend
        let mut hang = zaj(800);
        hang.extend(beszed(14_000));
        hang.extend(zaj(1000));
        let mut f = Folyamatos::uj(RATA, Beallitasok { atiras_ms: 1000, lagy_ms: 60_000, kemeny_ms: 60_000 });
        let esemenyek = betaplal(&mut f, &hang);
        let vegleges: Vec<&(f32, Esemeny)> = esemenyek.iter().filter(|(_, e)| matches!(e, Esemeny::Vegleges(_))).collect();
        // sok kisebb darabban érkezik, és az első jóval a beszéd vége előtt
        assert!(vegleges.len() >= 5, "{} végleges darab", vegleges.len());
        assert!(vegleges[0].0 < 5.0, "az első szöveg {} mp-nél jelent meg", vegleges[0].0);
        // a szavak sorban, ismétlés és kihagyás nélkül
        let szavak: Vec<String> = vegleges
            .iter()
            .flat_map(|(_, e)| match e {
                Esemeny::Vegleges(t) => t.split(' ').map(String::from).collect::<Vec<_>>(),
                _ => vec![],
            })
            .collect();
        let vart: Vec<String> = (1..=szavak.len()).map(|i| format!("w{i}")).collect();
        assert_eq!(szavak, vart);
        assert!(szavak.len() >= 26, "{} szó 14 mp-nyi beszédből", szavak.len());
    }

    #[test]
    fn hosszu_adagot_levegovetelnel_lezar() {
        // 3 × 5 mp beszéd 300 ms-os levegővételekkel: a lágy határ 6 mp
        let mut hang = zaj(500);
        for _ in 0..3 {
            hang.extend(beszed(5000));
            hang.extend(zaj(300));
        }
        hang.extend(zaj(1000));
        let mut f = Folyamatos::uj(RATA, Beallitasok { atiras_ms: 0, lagy_ms: 6000, kemeny_ms: 20_000 });
        let esemenyek = betaplal(&mut f, &hang);
        let db = esemenyek.iter().filter(|(_, e)| matches!(e, Esemeny::Vegleges(_))).count();
        assert!(db >= 2, "{db} adag");
        // az első adag a második levegővételnél (kb. 10,8 mp), nem csak a végén (16 mp felett) zárul
        let elso = esemenyek.iter().find(|(_, e)| matches!(e, Esemeny::Vegleges(_))).unwrap().0;
        assert!(elso < 12.0, "az első adag {elso} mp-nél zárult");
    }

    #[test]
    fn kattanas_nem_ir() {
        let mut f = Folyamatos::uj(RATA, Beallitasok::helyi(true));
        let mut h = vec![0.0f32; 16_000];
        for x in h.iter_mut().skip(8000).take(1600) {
            *x = 0.3; // 100 ms-os kattanás
        }
        h.extend(vec![0.0; 16_000]);
        let e = betaplal(&mut f, &h);
        assert!(!e.iter().any(|(_, e)| matches!(e, Esemeny::Vegleges(_))));
    }

    #[test]
    fn kikapcsolaskor_lezar() {
        let mut f = Folyamatos::uj(RATA, Beallitasok::helyi(true));
        let mut hang = zaj(500);
        hang.extend(beszed(3000));
        betaplal(&mut f, &hang);
        let mut at = al_atiro;
        let e = f.lezar(&mut at).unwrap();
        assert!(e.iter().any(|e| matches!(e, Esemeny::Vegleges(_))));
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
