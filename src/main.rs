//! Hangátíró – hangfájlok átírása szöveggé a Whisper modellel.
//!
//! Két feldolgozási mód van:
//! * helyben, a gépen (whisper.cpp; a grafikus egységen: Macen Metal, Windowson Vulkan),
//! * a Groq felhőszolgáltatással (saját API-kulccsal), ami sokkal gyorsabb.
//!
//! Ráhúzol egy hang- vagy videófájlt (vagy többet, egy egész mappát), vagy beillesztesz
//! egy YouTube-linket; a program átírja, elmentheted szövegként (.txt) vagy feliratként
//! (.srt), lefordíthatod, összefoglalót kérhetsz, kérdezhetsz róla, és visszajátszhatod
//! a videót a felirattal a böngészőben.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod beallitasok;
mod diktalas;
mod elemzes;
mod forditas;
mod groq;
mod groq_chat;
mod lejatszo;
mod modellek;
mod motor;
#[cfg(windows)]
mod vulkan;
mod youtube;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use beallitasok::Beallitasok;
use eframe::egui::{self, Color32, RichText};
use motor::Szegmens;

const NYELVEK: [(&str, &str); 4] = [
    ("Magyar", "hu"),
    ("Angol", "en"),
    ("Német", "de"),
    ("Automatikus felismerés", "auto"),
];

/// A felismert hang- és videófájl-kiterjesztések.
const MEDIA_KIT: [&str; 15] = ["mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "caf", "aiff", "aif", "mp4", "m4v", "mov", "mkv", "webm"];

const KIEMELT: Color32 = Color32::from_rgb(64, 132, 255);
const PIROS: Color32 = Color32::from_rgb(230, 80, 70);
const ZOLD: Color32 = Color32::from_rgb(70, 170, 100);

/// Mit csinál éppen a háttérszál.
#[derive(Clone, PartialEq)]
enum Munka {
    Semmi,
    Letoltes { kesz: u64, teljes: u64 },
    YouTube { szoveg: String, szazalek: f32 },
    Betoltes,
    Atiras { szazalek: i32 },
    Forditas { szazalek: i32 },
    Elemzes { szoveg: String },
}

/// Mit mutasson az átirat, a mentés és a lejátszó.
#[derive(Clone, Copy, PartialEq)]
enum Nezet {
    Eredeti,
    Forditas,
    Mindketto,
}

/// Az eredmény fülei.
#[derive(Clone, Copy, PartialEq)]
enum Ful {
    Atirat,
    Osszefoglalo,
    Kerdezes,
}

/// Honnan származik az átírt hang.
#[derive(Clone, PartialEq)]
enum Forras {
    Fajl(PathBuf),
    YouTube { id: String, cim: String },
}

impl Forras {
    fn nev(&self) -> String {
        match self {
            Forras::Fajl(p) => p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string(),
            Forras::YouTube { cim, .. } => format!("YouTube: {cim}"),
        }
    }
    /// alapértelmezett mentési mappa és fájlnév (kiterjesztés nélkül)
    fn mentes_hely(&self) -> (Option<PathBuf>, String) {
        match self {
            Forras::Fajl(p) => (
                p.parent().map(Path::to_path_buf),
                p.file_stem().and_then(|s| s.to_str()).unwrap_or("atirat").to_string(),
            ),
            Forras::YouTube { cim, .. } => {
                let nev: String = cim
                    .chars()
                    .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c })
                    .collect();
                let nev = nev.trim().chars().take(100).collect::<String>();
                let letoltesek = Some(modellek::sajat_mappa().join("Downloads"));
                (letoltesek, if nev.is_empty() { "atirat".into() } else { nev })
            }
        }
    }
}

/// Mit kell átírni.
#[derive(Clone)]
enum Bemenet {
    Fajl(PathBuf),
    YouTube(String),
}

/// Egy kérdés és a rá adott válasz (None: még készül).
#[derive(Clone)]
struct KerdesValasz {
    kerdes: String,
    valasz: Option<Result<elemzes::Valasz, String>>,
}

/// Több fájl átírása: egy fájl állapota.
#[derive(Clone)]
enum KotegAllapot {
    Var,
    Fut,
    Kesz { szegmensek: Vec<Szegmens>, mentve: Vec<String>, hossz_ms: i64, hogyan: Option<&'static str> },
    Hiba(String),
    Kihagyva,
}

#[derive(Clone)]
struct KotegElem {
    fajl: PathBuf,
    allapot: KotegAllapot,
}

/// A felület és a háttérszál közös adatai.
struct Kozos {
    munka: Munka,
    forras: Option<Forras>,
    hossz_ms: i64,
    szegmensek: Vec<Szegmens>,
    hiba: Option<String>,
    kezdes: Option<Instant>,
    idotartam_mp: Option<f32>,
    /// hogyan készült az utolsó átírás (pl. „grafikus gyorsítással”, „a Groqnál”)
    hogyan: Option<&'static str>,
    /// a fordítás: célnyelv indexe és a lefordított szegmensek (ugyanazokkal az időbélyegekkel)
    forditas: Option<(usize, Vec<Szegmens>)>,
    nezet: Nezet,
    osszefoglalo: Option<elemzes::Osszefoglalo>,
    kerdesek: Vec<KerdesValasz>,
    /// több fájl átírása (ha van)
    koteg: Option<Vec<KotegElem>>,
    /// feliratszabványos tördelés a lejátszóban (a beállításból másolva)
    tordeles: bool,
}

impl Kozos {
    /// A kiválasztott nézet szerinti szegmensek (megjelenítéshez, mentéshez, lejátszáshoz).
    fn megjelenitett(&self) -> Vec<Szegmens> {
        match (&self.forditas, self.nezet) {
            (Some((_, f)), Nezet::Forditas) if !f.is_empty() => {
                // fordítás közben a még le nem fordított rész eredetiben látszik
                let mut v = f.clone();
                v.extend(self.szegmensek.iter().skip(f.len()).cloned());
                v
            }
            (Some((_, f)), Nezet::Mindketto) => forditas::ketnyelvu(&self.szegmensek, f),
            _ => self.szegmensek.clone(),
        }
    }

    /// Új átírás előtt minden korábbi eredmény törlése.
    fn eredmeny_torles(&mut self) {
        self.forras = None;
        self.szegmensek.clear();
        self.hossz_ms = 0;
        self.idotartam_mp = None;
        self.hogyan = None;
        self.forditas = None;
        self.nezet = Nezet::Eredeti;
        self.osszefoglalo = None;
        self.kerdesek.clear();
    }
}

/// Mivel írjuk át a hangot.
#[derive(Clone)]
enum Feldolgozo {
    Helyi { modell: usize },
    Groq { kulcs: String, modell: &'static str },
}

struct Alkalmazas {
    b: Beallitasok,
    mentett: Beallitasok,
    kulcs_latszik: bool,
    link: String,
    kerdes: String,
    ful: Ful,
    kozos: Arc<Mutex<Kozos>>,
    leallitas: Arc<AtomicBool>,
    uzenet: Option<String>,
    /// folyamatos diktálás (gyorsbillentyűvel)
    diktalas: Arc<diktalas::Diktalas>,
    /// a gyorsbillentyű (életben kell tartani), vagy a hiba, ha nem sikerült beállítani
    _gyorsbillentyu: Option<global_hotkey::GlobalHotKeyManager>,
    gyorsbillentyu_hiba: Option<String>,
}

impl Alkalmazas {
    fn new(ctx: &egui::Context) -> Self {
        let mut b = beallitasok::betoltes();
        b.helyi_modell = b.helyi_modell.min(modellek::MODELLEK.len() - 1);
        b.groq_modell = b.groq_modell.min(groq::MODELLEK.len() - 1);
        b.nyelv = b.nyelv.min(NYELVEK.len() - 1);
        b.forditas_nyelv = b.forditas_nyelv.min(forditas::NYELVEK.len() - 1);
        let app = Alkalmazas {
            mentett: b.clone(),
            b,
            kulcs_latszik: false,
            link: String::new(),
            kerdes: String::new(),
            ful: Ful::Atirat,
            kozos: Arc::new(Mutex::new(Kozos {
                munka: Munka::Semmi,
                forras: None,
                hossz_ms: 0,
                szegmensek: Vec::new(),
                hiba: None,
                kezdes: None,
                idotartam_mp: None,
                hogyan: None,
                forditas: None,
                nezet: Nezet::Eredeti,
                osszefoglalo: None,
                kerdesek: Vec::new(),
                koteg: None,
                tordeles: true,
            })),
            leallitas: Arc::new(AtomicBool::new(false)),
            uzenet: None,
            diktalas: {
                let c = ctx.clone();
                Arc::new(diktalas::Diktalas::uj(Arc::new(move || c.request_repaint())))
            },
            _gyorsbillentyu: None,
            gyorsbillentyu_hiba: None,
        };
        let mut app = app;
        match gyorsbillentyu_beallitas(app.diktalas.clone(), ctx.clone()) {
            Ok(m) => app._gyorsbillentyu = Some(m),
            Err(e) => app.gyorsbillentyu_hiba = Some(e),
        }
        #[cfg(debug_assertions)]
        demo_adatok(&app);
        app
    }

    fn dolgozik(&self) -> bool {
        self.kozos.lock().unwrap().munka != Munka::Semmi
    }

    fn feldolgozo(&self) -> Feldolgozo {
        if self.b.groq {
            Feldolgozo::Groq {
                kulcs: self.b.groq_kulcs.trim().to_string(),
                modell: groq::MODELLEK[self.b.groq_modell].azonosito,
            }
        } else {
            Feldolgozo::Helyi { modell: self.b.helyi_modell }
        }
    }

    /// Közös előkészítés minden átíráshoz. Hamis, ha nem indítható.
    fn elokeszites(&mut self, feldolgozo: &Feldolgozo) -> bool {
        if self.dolgozik() {
            return false;
        }
        self.uzenet = None;
        self.leallitas.store(false, Ordering::Relaxed);
        let mut k = self.kozos.lock().unwrap();
        k.hiba = None;
        if let Feldolgozo::Groq { kulcs, .. } = feldolgozo {
            if kulcs.is_empty() {
                k.hiba = Some("Groq módhoz add meg az API-kulcsodat fent, vagy válts helyi feldolgozásra.".into());
                return false;
            }
        }
        k.munka = match feldolgozo {
            Feldolgozo::Helyi { modell } if !modellek::letoltve(&modellek::MODELLEK[*modell]) => {
                Munka::Letoltes { kesz: 0, teljes: 0 }
            }
            _ => Munka::Betoltes,
        };
        true
    }

    /// Egy fájl vagy YouTube-videó átírása a háttérben (bemenet nélkül: csak a modell letöltése).
    fn inditas(&mut self, ctx: &egui::Context, bemenet: Option<Bemenet>) {
        let feldolgozo = self.feldolgozo();
        if !self.elokeszites(&feldolgozo) {
            return;
        }
        if bemenet.is_some() {
            let mut k = self.kozos.lock().unwrap();
            k.eredmeny_torles();
            k.koteg = None;
            self.ful = Ful::Atirat;
        }
        let kozos = self.kozos.clone();
        let leallitas = self.leallitas.clone();
        let ctx = ctx.clone();
        let nyelv = NYELVEK[self.b.nyelv].1;
        let szotar = motor::szotar_prompt(&self.b.szotar);

        std::thread::spawn(move || {
            let mut eredmeny = modell_biztositas(&kozos, &leallitas, &ctx, &feldolgozo);
            if let (Ok(()), Some(b)) = (&eredmeny, bemenet) {
                eredmeny = egy_atiras(&kozos, &leallitas, &ctx, &feldolgozo, nyelv, &szotar, b);
            }
            let mut k = kozos.lock().unwrap();
            if let Err(h) = eredmeny {
                k.hiba = Some(h);
            }
            k.munka = Munka::Semmi;
            ctx.request_repaint();
        });
    }

    /// Több fájl átírása egymás után, automatikus mentéssel a fájlok mellé.
    fn koteg_inditas(&mut self, ctx: &egui::Context, utak: Vec<PathBuf>) {
        let fajlok = media_fajlok(&utak);
        if fajlok.is_empty() {
            self.kozos.lock().unwrap().hiba = Some("Nem találtam hang- vagy videófájlt a kiválasztottak között.".into());
            return;
        }
        if fajlok.len() == 1 {
            return self.inditas(ctx, Some(Bemenet::Fajl(fajlok[0].clone())));
        }
        if !self.b.koteg_txt && !self.b.koteg_srt {
            self.kozos.lock().unwrap().hiba =
                Some("Több fájlnál a program a fájlok mellé ment: pipáld be legalább az egyiket (.txt vagy .srt).".into());
            return;
        }
        let feldolgozo = self.feldolgozo();
        if !self.elokeszites(&feldolgozo) {
            return;
        }
        {
            let mut k = self.kozos.lock().unwrap();
            k.eredmeny_torles();
            k.koteg = Some(fajlok.iter().map(|f| KotegElem { fajl: f.clone(), allapot: KotegAllapot::Var }).collect());
        }
        self.ful = Ful::Atirat;
        let beallit = KotegBeallitas {
            txt: self.b.koteg_txt,
            srt: self.b.koteg_srt,
            idobelyegek: self.b.idobelyegek,
            tordeles: self.b.tordeles,
        };
        let (kozos, leallitas, ctx) = (self.kozos.clone(), self.leallitas.clone(), ctx.clone());
        let nyelv = NYELVEK[self.b.nyelv].1;
        let szotar = motor::szotar_prompt(&self.b.szotar);
        std::thread::spawn(move || {
            let eredmeny = koteg_munka(&kozos, &leallitas, &ctx, &feldolgozo, nyelv, &szotar, beallit);
            let mut k = kozos.lock().unwrap();
            if let Err(h) = eredmeny {
                k.hiba = Some(h);
            }
            k.munka = Munka::Semmi;
            ctx.request_repaint();
        });
    }

    fn fajl_valasztas(&mut self, ctx: &egui::Context) {
        if let Some(utak) = rfd::FileDialog::new()
            .set_title("Hang- vagy videófájl(ok) kiválasztása")
            .add_filter("Hang és videó", &MEDIA_KIT)
            .add_filter("Minden fájl", &["*"])
            .pick_files()
        {
            match utak.len() {
                0 => {}
                1 => self.inditas(ctx, Some(Bemenet::Fajl(utak[0].clone()))),
                _ => self.koteg_inditas(ctx, utak),
            }
        }
    }

    fn mappa_valasztas(&mut self, ctx: &egui::Context) {
        if let Some(mappa) = rfd::FileDialog::new().set_title("Mappa kiválasztása (az összes hang- és videófájl átírása)").pick_folder() {
            self.koteg_inditas(ctx, vec![mappa]);
        }
    }

    fn youtube_inditas(&mut self, ctx: &egui::Context) {
        match youtube::youtube_link(&self.link) {
            Some(url) => self.inditas(ctx, Some(Bemenet::YouTube(url))),
            None => {
                self.kozos.lock().unwrap().hiba = Some(
                    "Ez nem YouTube-link. Másold be a videó címét, pl. https://www.youtube.com/watch?v=… vagy https://youtu.be/…".into(),
                )
            }
        }
    }

    /// A lejátszó megnyitása a böngészőben, felirattal (`kezdes`: ettől a másodperctől).
    fn lejatszas(&mut self, kezdes: Option<f64>) {
        let (forras, pillanatkep) = {
            let k = self.kozos.lock().unwrap();
            let sz = k.megjelenitett();
            (k.forras.clone(), if k.tordeles { motor::tordeles(&sz) } else { sz })
        };
        let Some(forras) = forras else { return };
        let media = match &forras {
            Forras::YouTube { id, .. } => lejatszo::Media::YouTube { id: id.clone() },
            Forras::Fajl(p) => {
                if !p.is_file() {
                    self.uzenet = Some("Az eredeti fájl már nincs meg, ezért nem tudom lejátszani.".into());
                    return;
                }
                lejatszo::Media::Fajl { utvonal: p.clone() }
            }
        };
        // az oldal mindig az aktuális átiratot kéri le, így átírás közben is bővül
        let kozos = self.kozos.clone();
        let f2 = forras.clone();
        let adat: lejatszo::Adatforras = Arc::new(move || {
            let k = kozos.lock().unwrap();
            if k.forras.as_ref() == Some(&f2) {
                let sz = k.megjelenitett();
                (if k.tordeles { motor::tordeles(&sz) } else { sz }, k.munka == Munka::Semmi)
            } else {
                (pillanatkep.clone(), true)
            }
        });
        let cim = match &forras {
            Forras::YouTube { cim, .. } => cim.clone(),
            f => f.nev(),
        };
        if let Err(e) = lejatszo::megnyitas(&cim, media, adat, kezdes) {
            self.uzenet = Some(e);
        }
    }

    /// Az átirat lefordítása a háttérben.
    fn forditas_inditas(&mut self, ctx: &egui::Context) {
        if self.dolgozik() {
            return;
        }
        let cel = self.b.forditas_nyelv;
        let eredeti = {
            let mut k = self.kozos.lock().unwrap();
            if k.szegmensek.is_empty() {
                return;
            }
            k.hiba = None;
            k.forditas = Some((cel, Vec::new()));
            k.nezet = Nezet::Forditas;
            k.munka = Munka::Forditas { szazalek: 0 };
            k.szegmensek.clone()
        };
        self.uzenet = None;
        self.leallitas.store(false, Ordering::Relaxed);
        let kulcs = self.b.groq_kulcs.clone();
        let szotar = motor::szotar_szavak(&self.b.szotar);
        let (kozos, leallitas, ctx) = (self.kozos.clone(), self.leallitas.clone(), ctx.clone());
        std::thread::spawn(move || {
            let (k1, c1) = (kozos.clone(), ctx.clone());
            let (k2, c2) = (kozos.clone(), ctx.clone());
            let eredmeny = forditas::forditas(
                &kulcs,
                &eredeti,
                forditas::NYELVEK[cel].1,
                &szotar,
                Arc::new(move |s| {
                    if let Some((_, f)) = &mut k1.lock().unwrap().forditas {
                        f.push(s);
                    }
                    c1.request_repaint();
                }),
                Arc::new(move |p| {
                    k2.lock().unwrap().munka = Munka::Forditas { szazalek: p };
                    c2.request_repaint();
                }),
                leallitas,
            );
            let mut k = kozos.lock().unwrap();
            match eredmeny {
                Ok(f) => k.forditas = Some((cel, f)),
                Err(e) => {
                    k.hiba = Some(e);
                    // félkész fordítás nem marad meg
                    k.forditas = None;
                    k.nezet = Nezet::Eredeti;
                }
            }
            k.munka = Munka::Semmi;
            ctx.request_repaint();
        });
    }

    /// Összefoglaló készítése a háttérben.
    fn osszefoglalo_inditas(&mut self, ctx: &egui::Context) {
        if self.dolgozik() {
            return;
        }
        let szeg = {
            let mut k = self.kozos.lock().unwrap();
            if k.szegmensek.is_empty() {
                return;
            }
            k.hiba = None;
            k.munka = Munka::Elemzes { szoveg: "Összefoglaló készítése…".into() };
            k.szegmensek.clone()
        };
        self.leallitas.store(false, Ordering::Relaxed);
        let kulcs = self.b.groq_kulcs.clone();
        let szotar = motor::szotar_szavak(&self.b.szotar);
        let (kozos, leallitas, ctx) = (self.kozos.clone(), self.leallitas.clone(), ctx.clone());
        std::thread::spawn(move || {
            let (k1, c1) = (kozos.clone(), ctx.clone());
            let haladas = move |s: String| {
                k1.lock().unwrap().munka = Munka::Elemzes { szoveg: s };
                c1.request_repaint();
            };
            let eredmeny = elemzes::osszefoglalas(&kulcs, &szeg, &szotar, &haladas, &leallitas);
            let mut k = kozos.lock().unwrap();
            match eredmeny {
                Ok(o) => k.osszefoglalo = Some(o),
                Err(e) => k.hiba = Some(e),
            }
            k.munka = Munka::Semmi;
            ctx.request_repaint();
        });
    }

    /// Kérdés az átiratról a háttérben.
    fn kerdes_inditas(&mut self, ctx: &egui::Context) {
        let kerdes = self.kerdes.trim().to_string();
        if kerdes.is_empty() || self.dolgozik() {
            return;
        }
        let (szeg, elozmenyek) = {
            let mut k = self.kozos.lock().unwrap();
            if k.szegmensek.is_empty() {
                return;
            }
            let elozmenyek: Vec<(String, String)> = k
                .kerdesek
                .iter()
                .filter_map(|kv| match &kv.valasz {
                    Some(Ok(v)) => Some((kv.kerdes.clone(), v.szoveg.clone())),
                    _ => None,
                })
                .collect();
            k.hiba = None;
            k.kerdesek.push(KerdesValasz { kerdes: kerdes.clone(), valasz: None });
            k.munka = Munka::Elemzes { szoveg: "Válasz keresése az átiratban…".into() };
            (k.szegmensek.clone(), elozmenyek)
        };
        self.kerdes.clear();
        self.leallitas.store(false, Ordering::Relaxed);
        let kulcs = self.b.groq_kulcs.clone();
        let szotar = motor::szotar_szavak(&self.b.szotar);
        let (kozos, leallitas, ctx) = (self.kozos.clone(), self.leallitas.clone(), ctx.clone());
        std::thread::spawn(move || {
            let eredmeny = elemzes::kerdezes(&kulcs, &szeg, &szotar, &elozmenyek, &kerdes, &leallitas);
            let mut k = kozos.lock().unwrap();
            if let Some(utolso) = k.kerdesek.last_mut() {
                utolso.valasz = Some(eredmeny);
            }
            k.munka = Munka::Semmi;
            ctx.request_repaint();
        });
    }

    /// Mentés párbeszédablakkal. Az `utotag` a javasolt fájlnév végére kerül (pl. „összefoglaló”);
    /// ha nincs megadva, a fordítás nézete szerint („angol”, „kétnyelvű”).
    fn mentes(&mut self, kiterjesztes: &str, tartalom: String, utotag: Option<&str>) {
        let (mappa, alapnev) = {
            let k = self.kozos.lock().unwrap();
            let (m, mut n) = k.forras.as_ref().map(Forras::mentes_hely).unwrap_or((None, "atirat".into()));
            if let Some(u) = utotag {
                n = format!("{n} ({u})");
            } else if let Some((ny, _)) = &k.forditas {
                let nev = forditas::NYELVEK[*ny].0.split(' ').next().unwrap_or("").to_lowercase();
                match k.nezet {
                    Nezet::Forditas => n = format!("{n} ({nev})"),
                    Nezet::Mindketto => n = format!("{n} (kétnyelvű)"),
                    Nezet::Eredeti => {}
                }
            }
            (m, n)
        };
        let mut dialog = rfd::FileDialog::new()
            .set_title("Mentés")
            .set_file_name(format!("{alapnev}.{kiterjesztes}"))
            .add_filter(kiterjesztes.to_uppercase(), &[kiterjesztes]);
        if let Some(m) = mappa {
            dialog = dialog.set_directory(m);
        }
        if let Some(cel) = dialog.save_file() {
            self.uzenet = Some(match std::fs::write(&cel, tartalom) {
                Ok(()) => format!("Elmentve: {}", cel.file_name().and_then(|s| s.to_str()).unwrap_or("")),
                Err(e) => format!("Nem sikerült menteni: {e}"),
            });
        }
    }

    /// Egy már átírt fájl betöltése a több fájlos listából a nézetbe.
    fn koteg_megnyitas(&mut self, i: usize) {
        let mut k = self.kozos.lock().unwrap();
        let Some(elem) = k.koteg.as_ref().and_then(|v| v.get(i)).cloned() else { return };
        if let KotegAllapot::Kesz { szegmensek, hossz_ms, hogyan, .. } = elem.allapot {
            k.eredmeny_torles();
            k.forras = Some(Forras::Fajl(elem.fajl));
            k.szegmensek = szegmensek;
            k.hossz_ms = hossz_ms;
            k.hogyan = hogyan;
            k.hiba = None;
            self.ful = Ful::Atirat;
        }
    }
}

// ---------------------------------------------------------------------------
// Háttérmunka
// ---------------------------------------------------------------------------

/// Helyi módban a modell letöltése, ha még nincs meg.
fn modell_biztositas(
    kozos: &Arc<Mutex<Kozos>>,
    leallitas: &Arc<AtomicBool>,
    ctx: &egui::Context,
    feldolgozo: &Feldolgozo,
) -> Result<(), String> {
    if let Feldolgozo::Helyi { modell } = feldolgozo {
        let m = &modellek::MODELLEK[*modell];
        if !modellek::letoltve(m) {
            let k2 = kozos.clone();
            let c2 = ctx.clone();
            let mut utolso = 0u64;
            modellek::letoltes(
                m,
                move |kesz, teljes| {
                    // ne frissítsük a képernyőt minden 64 KB után
                    if kesz - utolso >= 2_000_000 || kesz == teljes {
                        utolso = kesz;
                        k2.lock().unwrap().munka = Munka::Letoltes { kesz, teljes };
                        c2.request_repaint();
                    }
                },
                leallitas.clone(),
            )?;
        }
    }
    Ok(())
}

/// Egy bemenet átírása; az eredmény a `kozos` mezőibe kerül.
fn egy_atiras(
    kozos: &Arc<Mutex<Kozos>>,
    leallitas: &Arc<AtomicBool>,
    ctx: &egui::Context,
    feldolgozo: &Feldolgozo,
    nyelv: &'static str,
    szotar: &str,
    bemenet: Bemenet,
) -> Result<(), String> {
    // 1. hang betöltése (YouTube-nál előbb letöltés)
    let hang = match bemenet {
        Bemenet::Fajl(fajl) => {
            {
                let mut k = kozos.lock().unwrap();
                k.munka = Munka::Betoltes;
                k.forras = Some(Forras::Fajl(fajl.clone()));
            }
            ctx.request_repaint();
            motor::hang_betoltes(&fajl)?
        }
        Bemenet::YouTube(url) => {
            let (k1, c1) = (kozos.clone(), ctx.clone());
            let allapot = move |sz: &str| {
                k1.lock().unwrap().munka = Munka::YouTube { szoveg: sz.to_string(), szazalek: 0.0 };
                c1.request_repaint();
            };
            let (k2, c2) = (kozos.clone(), ctx.clone());
            let haladas = move |p: f32| {
                if let Munka::YouTube { szazalek, .. } = &mut k2.lock().unwrap().munka {
                    *szazalek = p;
                }
                c2.request_repaint();
            };
            let l = youtube::hang_letoltes(&url, &allapot, &haladas, leallitas)?;
            {
                let mut k = kozos.lock().unwrap();
                k.munka = Munka::Betoltes;
                k.forras = Some(Forras::YouTube { id: l.id.clone(), cim: l.cim.clone() });
            }
            ctx.request_repaint();
            let hang = motor::hang_betoltes(&l.fajl);
            let _ = std::fs::remove_file(&l.fajl); // az ideiglenes hangfájlra már nincs szükség
            hang?
        }
    };
    if leallitas.load(Ordering::Relaxed) {
        return Err("Leállítva.".into());
    }
    {
        let mut k = kozos.lock().unwrap();
        k.hossz_ms = hang.len() as i64 * 1000 / motor::MINTAVETEL as i64;
        k.munka = Munka::Atiras { szazalek: 0 };
        k.kezdes = Some(Instant::now());
    }
    ctx.request_repaint();

    // 2. átírás, a szegmensek menet közben jelennek meg
    let (k_szeg, c_szeg) = (kozos.clone(), ctx.clone());
    let (k_hal, c_hal) = (kozos.clone(), ctx.clone());
    let uj_szegmens: motor::SzegmensFv = Arc::new(move |s| {
        k_szeg.lock().unwrap().szegmensek.push(s);
        c_szeg.request_repaint();
    });
    let haladas: motor::HaladasFv = Arc::new(move |p| {
        k_hal.lock().unwrap().munka = Munka::Atiras { szazalek: p };
        c_hal.request_repaint();
    });

    let (vegleges, hogyan) = match feldolgozo {
        Feldolgozo::Helyi { modell } => {
            let k_ujra = kozos.clone();
            let (sz, gpu) = motor::atiras(
                &modellek::utvonal(&modellek::MODELLEK[*modell]),
                &hang,
                nyelv,
                szotar,
                uj_szegmens,
                haladas,
                move || {
                    // a grafikus gyorsítás nem sikerült: újrakezdés a processzoron
                    let mut k = k_ujra.lock().unwrap();
                    k.szegmensek.clear();
                    k.munka = Munka::Atiras { szazalek: 0 };
                },
                leallitas.clone(),
            )?;
            (sz, if gpu { "a gépen, grafikus gyorsítással" } else { "a gépen, processzoron" })
        }
        Feldolgozo::Groq { kulcs, modell } => {
            let sz = groq::atiras(kulcs, modell, &hang, nyelv, szotar, uj_szegmens, haladas, leallitas.clone())?;
            (sz, "a Groqnál")
        }
    };

    let mut k = kozos.lock().unwrap();
    k.szegmensek = vegleges;
    k.idotartam_mp = k.kezdes.map(|t| t.elapsed().as_secs_f32());
    k.hogyan = Some(hogyan);
    Ok(())
}

#[derive(Clone, Copy)]
struct KotegBeallitas {
    txt: bool,
    srt: bool,
    idobelyegek: bool,
    tordeles: bool,
}

/// Szabad fájlnév: „név.kit”, ha foglalt, „név (átirat).kit”, „név (átirat 2).kit”…
fn szabad_nev(mappa: &Path, alap: &str, kit: &str) -> PathBuf {
    let elso = mappa.join(format!("{alap}.{kit}"));
    if !elso.exists() {
        return elso;
    }
    for i in 1.. {
        let n = if i == 1 { format!("{alap} (átirat).{kit}") } else { format!("{alap} (átirat {i}).{kit}") };
        let p = mappa.join(n);
        if !p.exists() {
            return p;
        }
    }
    unreachable!()
}

/// Egy átírt fájl mentése a forrás mellé; a mentett fájlnevek listája.
fn koteg_mentes(fajl: &Path, szeg: &[Szegmens], b: KotegBeallitas) -> Result<Vec<String>, String> {
    let mappa = fajl.parent().ok_or("Ismeretlen mappa.")?;
    let alap = fajl.file_stem().and_then(|s| s.to_str()).unwrap_or("atirat");
    let mut mentve = Vec::new();
    let mut ir = |kit: &str, tartalom: String| -> Result<(), String> {
        let cel = szabad_nev(mappa, alap, kit);
        std::fs::write(&cel, tartalom).map_err(|e| format!("Nem sikerült menteni a mappába: {e}"))?;
        mentve.push(cel.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string());
        Ok(())
    };
    if b.txt {
        ir("txt", if b.idobelyegek { motor::idobelyeges_szoveg(szeg) } else { motor::szovegkent(szeg) })?;
    }
    if b.srt {
        ir("srt", motor::srt(&if b.tordeles { motor::tordeles(szeg) } else { szeg.to_vec() }))?;
    }
    Ok(mentve)
}

/// Több fájl átírása sorban.
fn koteg_munka(
    kozos: &Arc<Mutex<Kozos>>,
    leallitas: &Arc<AtomicBool>,
    ctx: &egui::Context,
    feldolgozo: &Feldolgozo,
    nyelv: &'static str,
    szotar: &str,
    b: KotegBeallitas,
) -> Result<(), String> {
    modell_biztositas(kozos, leallitas, ctx, feldolgozo)?;
    let n = kozos.lock().unwrap().koteg.as_ref().map_or(0, |v| v.len());
    let allit = |i: usize, a: KotegAllapot| {
        if let Some(v) = &mut kozos.lock().unwrap().koteg {
            v[i].allapot = a;
        }
        ctx.request_repaint();
    };
    for i in 0..n {
        if leallitas.load(Ordering::Relaxed) {
            for j in i..n {
                allit(j, KotegAllapot::Kihagyva);
            }
            return Err("Leállítva. A már kész fájlok átiratai el vannak mentve.".into());
        }
        let fajl = {
            let mut k = kozos.lock().unwrap();
            k.eredmeny_torles();
            k.koteg.as_ref().unwrap()[i].fajl.clone()
        };
        allit(i, KotegAllapot::Fut);
        match egy_atiras(kozos, leallitas, ctx, feldolgozo, nyelv, szotar, Bemenet::Fajl(fajl.clone())) {
            Ok(()) => {
                let (szeg, hossz_ms, hogyan) = {
                    let k = kozos.lock().unwrap();
                    (k.szegmensek.clone(), k.hossz_ms, k.hogyan)
                };
                if szeg.is_empty() {
                    allit(i, KotegAllapot::Hiba("Nem volt benne felismerhető beszéd.".into()));
                    continue;
                }
                match koteg_mentes(&fajl, &szeg, b) {
                    Ok(mentve) => allit(i, KotegAllapot::Kesz { szegmensek: szeg, mentve, hossz_ms, hogyan }),
                    Err(e) => allit(i, KotegAllapot::Hiba(e)),
                }
            }
            Err(_) if leallitas.load(Ordering::Relaxed) => {
                for j in i..n {
                    allit(j, KotegAllapot::Kihagyva);
                }
                return Err("Leállítva. A már kész fájlok átiratai el vannak mentve.".into());
            }
            Err(e) => allit(i, KotegAllapot::Hiba(e)),
        }
    }
    Ok(())
}

/// A megadott fájlokból és mappákból (almappákkal együtt) a hang- és videófájlok, név szerint rendezve.
fn media_fajlok(utak: &[PathBuf]) -> Vec<PathBuf> {
    fn media(p: &Path) -> bool {
        p.extension().and_then(|e| e.to_str()).is_some_and(|e| MEDIA_KIT.contains(&e.to_lowercase().as_str()))
    }
    fn bejar(p: &Path, melyseg: usize, ki: &mut Vec<PathBuf>) {
        let rejtett = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'));
        if rejtett {
            return;
        }
        if p.is_dir() {
            if melyseg > 4 {
                return;
            }
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    bejar(&e.path(), melyseg + 1, ki);
                }
            }
        } else if p.is_file() && media(p) {
            ki.push(p.to_path_buf());
        }
    }
    let mut ki = Vec::new();
    for u in utak {
        bejar(u, 0, &mut ki);
    }
    ki.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    ki.dedup();
    ki
}

fn mb(b: u64) -> String {
    format!("{:.0}", b as f64 / 1_000_000.0)
}

/// Kattintható időpont (a lejátszót ettől a ponttól nyitja meg).
fn ido_gomb(ui: &mut egui::Ui, mp: Option<f64>) -> Option<f64> {
    let t = mp?;
    let r = ui
        .add(egui::Button::new(RichText::new(format!("▶ {}", motor::rovid_ido((t * 1000.0) as i64))).monospace().color(KIEMELT)).frame(false))
        .on_hover_text("Lejátszás ettől a ponttól, felirattal");
    r.clicked().then_some(t)
}

// ---------------------------------------------------------------------------
// Felület
// ---------------------------------------------------------------------------

impl Alkalmazas {
    /// A feldolgozás, a modell és a nyelv választói, a szótár, és a módtól függő sor alattuk.
    /// A diktálás beállításai a főablakéból (minden képkockán frissül, így mindig a
    /// legutóbbi beállítással indul).
    fn diktalas_beallitas(&self) -> diktalas::Beallitas {
        let mod_ = if self.b.groq {
            diktalas::Mod::Groq {
                kulcs: self.b.groq_kulcs.trim().to_string(),
                modell: groq::MODELLEK[self.b.groq_modell].azonosito.to_string(),
            }
        } else {
            let m = &modellek::MODELLEK[self.b.helyi_modell];
            diktalas::Mod::Helyi { modell: modellek::utvonal(m), nev: m.nev.to_string() }
        };
        diktalas::Beallitas {
            mod_,
            nyelv: NYELVEK[self.b.nyelv].1.to_string(),
            szotar: motor::szotar_prompt(&self.b.szotar),
            beiras: self.b.dikt_beiras,
        }
    }

    /// Diktálás: be/ki gomb, állapot, a diktált szöveg (másolható, menthető).
    fn diktalas_sor(&mut self, ui: &mut egui::Ui) {
        {
            let uj = self.diktalas_beallitas();
            let mut b = self.diktalas.beallitas.lock().unwrap();
            if b.as_ref() != Some(&uj) {
                *b = Some(uj);
            }
        }
        let allapot = self.diktalas.allapot.lock().unwrap().clone();
        let be = self.diktalas.bekapcsolva();
        ui.horizontal_wrapped(|ui| {
            let gomb = if be { RichText::new("⏹ Diktálás leállítása").color(PIROS) } else { RichText::new("🎙 Diktálás") };
            if ui
                .button(gomb)
                .on_hover_text(format!(
                    "Folyamatos diktálás: beszéd közben, szünet nélkül is írja a szöveget. Ha a „Beírás a programba” be van \
kapcsolva, oda is beírja, ahol a kurzor áll. Gyorsbillentyű: {} (be és ki). A fenti beállításokkal (gépen vagy Groqgal, a megadott nyelven) ír át.",
                    diktalas::GYORSBILLENTYU
                ))
                .clicked()
            {
                self.diktalas.valtas();
            }
            let (szoveg, szin) = match (&allapot, be) {
                (diktalas::Allapot::Hiba(h), false) => (h.clone(), Some(PIROS)),
                (diktalas::Allapot::Betoltes, _) => ("A modell betöltése…".into(), None),
                (_, true) => ("Hallgatlak… beszélj nyugodtan".into(), Some(ZOLD)),
                _ => (format!("Gyorsbillentyű: {}", diktalas::GYORSBILLENTYU), None),
            };
            match szin {
                Some(c) => ui.colored_label(c, szoveg),
                None => ui.label(RichText::new(szoveg).weak()),
            };
            ui.add_enabled_ui(!be, |ui| {
                ui.checkbox(&mut self.b.dikt_beiras, "Beírás a programba")
                    .on_hover_text("Ha ki van kapcsolva, a szöveg csak itt, az ablakban jelenik meg (nem ír be sehova).");
            });
        });
        if let Some(h) = &self.gyorsbillentyu_hiba {
            ui.label(RichText::new(h).weak().size(12.5));
        }
        let szoveg = self.diktalas.szoveg.lock().unwrap().clone();
        let elo = self.diktalas.elo.lock().unwrap().clone();
        if !szoveg.is_empty() || !elo.is_empty() || be {
            // a teljes diktált szöveg + a még bizonytalan vég szürkén
            let mut mutat = szoveg.clone();
            if !elo.is_empty() {
                if !mutat.is_empty() && !mutat.ends_with('\n') {
                    mutat.push(' ');
                }
                mutat.push_str(&elo);
            }
            egui::ScrollArea::vertical().id_salt("diktalt").max_height(130.0).stick_to_bottom(true).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut mutat.as_str())
                        .desired_width(f32::INFINITY)
                        .desired_rows(4)
                        .hint_text("Itt jelenik meg, amit mondasz…"),
                );
            });
            ui.horizontal(|ui| {
                let van = !szoveg.is_empty() || !elo.is_empty();
                if ui.add_enabled(van, egui::Button::new("📋 Másolás")).clicked() {
                    ui.ctx().copy_text(format!("{szoveg}{}{elo}", if szoveg.is_empty() || elo.is_empty() { "" } else { " " }));
                }
                if ui.add_enabled(van, egui::Button::new("💾 Mentés…")).clicked()
                    && let Some(cel) = rfd::FileDialog::new().set_file_name("diktalas.txt").add_filter("Szöveg", &["txt"]).save_file()
                {
                    if let Err(e) = std::fs::write(&cel, format!("{szoveg}\n")) {
                        self.gyorsbillentyu_hiba = Some(format!("A mentés nem sikerült: {e}"));
                    }
                }
                if ui.add_enabled(!szoveg.is_empty() && !be, egui::Button::new("🗑 Törlés")).clicked() {
                    self.diktalas.szoveg.lock().unwrap().clear();
                }
            });
        }
    }

    fn beallitas_sor(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, dolgozik: bool) {
        ui.add_enabled_ui(!dolgozik, |ui| {
            ui.horizontal(|ui| {
                ui.label("Feldolgozás:");
                egui::ComboBox::from_id_salt("feldolgozas")
                    .selected_text(if self.b.groq { "Groq (felhő)" } else { "Helyben (a gépen)" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.b.groq, false, "Helyben (a gépen) – privát, internet nélkül");
                        ui.selectable_value(&mut self.b.groq, true, "Groq (felhő) – nagyon gyors, API-kulccsal");
                    });
                ui.add_space(10.0);
                ui.label("Modell:");
                if self.b.groq {
                    egui::ComboBox::from_id_salt("groq_modell")
                        .selected_text(groq::MODELLEK[self.b.groq_modell].nev)
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for (i, m) in groq::MODELLEK.iter().enumerate() {
                                ui.selectable_value(&mut self.b.groq_modell, i, format!("{} – {}", m.nev, m.leiras));
                            }
                        });
                } else {
                    egui::ComboBox::from_id_salt("modell")
                        .selected_text(modellek::MODELLEK[self.b.helyi_modell].nev)
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            for (i, m) in modellek::MODELLEK.iter().enumerate() {
                                let jel = if modellek::letoltve(m) { "✔ " } else { "" };
                                ui.selectable_value(
                                    &mut self.b.helyi_modell,
                                    i,
                                    format!("{jel}{} – {} ({} MB)", m.nev, m.leiras, m.meret_mb),
                                );
                            }
                        });
                }
                ui.add_space(10.0);
                ui.label("Nyelv:");
                egui::ComboBox::from_id_salt("nyelv")
                    .selected_text(NYELVEK[self.b.nyelv].0)
                    .show_ui(ui, |ui| {
                        for (i, (nev, _)) in NYELVEK.iter().enumerate() {
                            ui.selectable_value(&mut self.b.nyelv, i, *nev);
                        }
                    });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Szótár:").on_hover_text(
                    "Nevek és szakszavak, amelyeket így kell leírni. A beszédfelismerő ezeket részesíti előnyben, \
és a fordítás, az összefoglaló is így írja őket.",
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.b.szotar)
                        .hint_text("nevek, szakszavak vesszővel: pl. Pettiee, Smart Day, Kovács Péter")
                        .desired_width(ui.available_width()),
                );
            });

            ui.add_space(4.0);
            if self.b.groq {
                ui.horizontal(|ui| {
                    ui.label("Groq API-kulcs:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.b.groq_kulcs)
                            .password(!self.kulcs_latszik)
                            .hint_text("gsk_…")
                            .desired_width(300.0),
                    );
                    ui.checkbox(&mut self.kulcs_latszik, "Mutat");
                    ui.hyperlink_to("Kulcs igénylése ↗", "https://console.groq.com/keys");
                });
                ui.label(
                    RichText::new("Groq módban a hang feltöltődik a Groq szervereire. A kulcsot csak ezen a gépen tárolom.")
                        .weak()
                        .size(12.5),
                );
            } else {
                let m = &modellek::MODELLEK[self.b.helyi_modell];
                if !modellek::letoltve(m) && !dolgozik {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "A(z) „{}” modell még nincs letöltve (kb. {} MB). Az első átíráskor magától letölti, vagy töltsd le most:",
                                m.nev, m.meret_mb
                            ))
                            .weak(),
                        );
                        if ui.button("Letöltés").clicked() {
                            self.inditas(ctx, None);
                        }
                    });
                }
            }
        });
    }

    /// A ráhúzási terület (üres állapotban) vagy a haladásjelző (munka közben).
    fn rahuzas_vagy_haladas(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, munka: &Munka, folotte: bool, van_eredmeny: bool, forras: &Option<Forras>, hossz_ms: i64, kezdes: Option<Instant>, koteg_pozicio: Option<(usize, usize)>, forditas_nyelve: Option<usize>) {
        let keret_szin = if folotte { KIEMELT } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
        egui::Frame::new()
            .stroke(egui::Stroke::new(if folotte { 2.5 } else { 1.5 }, keret_szin))
            .corner_radius(12.0)
            .inner_margin(if van_eredmeny && *munka == Munka::Semmi { 8.0 } else { 16.0 })
            .fill(if folotte { KIEMELT.gamma_multiply(0.08) } else { Color32::TRANSPARENT })
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    if let Some((i, n)) = koteg_pozicio {
                        if *munka != Munka::Semmi {
                            ui.label(RichText::new(format!("Több fájl átírása: {i}/{n}")).strong());
                            ui.add_space(4.0);
                        }
                    }
                    let leallito = |ui: &mut egui::Ui, l: &Arc<AtomicBool>| {
                        if ui.button("Leállítás").clicked() {
                            l.store(true, Ordering::Relaxed);
                        }
                    };
                    match munka {
                        // ha már van eredmény, egyetlen sorba húzódik össze (a ráhúzás így is működik)
                        Munka::Semmi if van_eredmeny => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Új átírás:").weak());
                                if ui.button("Fájl(ok)…").on_hover_text("Ide is húzhatsz fájlokat vagy mappát").clicked() {
                                    self.fajl_valasztas(ctx);
                                }
                                if ui.button("Mappa…").clicked() {
                                    self.mappa_valasztas(ctx);
                                }
                                ui.add_space(8.0);
                                let mezo = ui.add(
                                    egui::TextEdit::singleline(&mut self.link)
                                        .hint_text("YouTube-link…")
                                        .desired_width((ui.available_width() - 70.0).max(120.0)),
                                );
                                let enter = mezo.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                if (ui.button("Átírás").clicked() || enter) && !self.link.trim().is_empty() {
                                    self.youtube_inditas(ctx);
                                }
                            });
                        }
                        Munka::Semmi => {
                            if !van_eredmeny {
                                ui.add_space(36.0);
                            }
                            ui.label(RichText::new("Húzz ide hang- vagy videófájlt – akár többet, vagy egy egész mappát").size(17.0));
                            ui.label(RichText::new("mp3, m4a, wav, flac, ogg, mp4, mov…").weak());
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                // középre igazítás: a két gomb együttes szélessége kb. 270 pont
                                ui.add_space(((ui.available_width() - 270.0) / 2.0).max(0.0));
                                if ui.button(RichText::new("Fájl(ok) kiválasztása…").size(15.0)).clicked() {
                                    self.fajl_valasztas(ctx);
                                }
                                if ui.button(RichText::new("Mappa…").size(15.0)).clicked() {
                                    self.mappa_valasztas(ctx);
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.add_space(((ui.available_width() - 330.0) / 2.0).max(0.0));
                                ui.label(RichText::new("Több fájlnál mentés a fájlok mellé:").weak().size(12.5));
                                ui.checkbox(&mut self.b.koteg_txt, RichText::new(".txt").size(12.5));
                                ui.checkbox(&mut self.b.koteg_srt, RichText::new(".srt").size(12.5));
                            });
                            ui.add_space(10.0);
                            ui.label(RichText::new("vagy illessz be egy YouTube-linket:").weak());
                            ui.add_space(2.0);
                            let szelesseg = (ui.available_width() - 90.0).clamp(200.0, 460.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(szelesseg + 90.0, 28.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let mezo = ui.add(
                                        egui::TextEdit::singleline(&mut self.link)
                                            .hint_text("https://www.youtube.com/watch?v=…")
                                            .desired_width(szelesseg),
                                    );
                                    let enter = mezo.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if (ui.button("Átírás").clicked() || enter) && !self.link.trim().is_empty() {
                                        self.youtube_inditas(ctx);
                                    }
                                },
                            );
                            if !van_eredmeny {
                                ui.add_space(36.0);
                            }
                        }
                        Munka::Letoltes { kesz, teljes } => {
                            ui.label(format!("Modell letöltése (csak első alkalommal): {} / {} MB", mb(*kesz), mb(*teljes)));
                            let arany = if *teljes > 0 { *kesz as f32 / *teljes as f32 } else { 0.0 };
                            ui.add(egui::ProgressBar::new(arany).show_percentage());
                            leallito(ui, &self.leallitas);
                        }
                        Munka::YouTube { szoveg, szazalek } => {
                            ui.label(szoveg.as_str());
                            ui.add(egui::ProgressBar::new(*szazalek / 100.0).show_percentage().animate(true));
                            leallito(ui, &self.leallitas);
                        }
                        Munka::Forditas { szazalek } => {
                            let ny = forditas_nyelve.map(|n| forditas::NYELVEK[n].0).unwrap_or("");
                            ui.label(format!("Fordítás ({ny})…"));
                            ui.add(egui::ProgressBar::new(*szazalek as f32 / 100.0).show_percentage().animate(true));
                            leallito(ui, &self.leallitas);
                        }
                        Munka::Elemzes { szoveg } => {
                            ui.horizontal(|ui| {
                                ui.add_space(((ui.available_width() - 260.0) / 2.0).max(0.0));
                                ui.spinner();
                                ui.label(szoveg.as_str());
                            });
                            leallito(ui, &self.leallitas);
                        }
                        Munka::Betoltes => {
                            ui.horizontal(|ui| {
                                ui.add_space(((ui.available_width() - 140.0) / 2.0).max(0.0));
                                ui.spinner();
                                ui.label("Hang betöltése…");
                            });
                            leallito(ui, &self.leallitas);
                        }
                        Munka::Atiras { szazalek } => {
                            let nev = forras.as_ref().map(Forras::nev).unwrap_or_default();
                            let mit = if self.b.groq { "Feltöltés és átírás a Groqnál" } else { "Átírás" };
                            ui.label(format!("{mit}: {nev} ({})", motor::rovid_ido(hossz_ms)));
                            let sav = egui::ProgressBar::new(*szazalek as f32 / 100.0).animate(true);
                            // az elején a whisper az első fél percet dolgozza fel, addig 0%-on állna
                            ui.add(if *szazalek == 0 { sav.text("Az első rész feldolgozása…") } else { sav.show_percentage() });
                            if let Some(t) = kezdes {
                                let eltelt = t.elapsed().as_millis() as i64;
                                let mut sor = format!("Eltelt idő: {}", motor::rovid_ido(eltelt));
                                // hátralévő idő becslése, ha már van mihez mérni
                                if (5..100).contains(szazalek) && eltelt > 3000 {
                                    let hatra = eltelt * (100 - *szazalek as i64) / *szazalek as i64;
                                    sor += &format!(" · kb. {} van hátra", motor::rovid_ido(hatra));
                                }
                                ui.label(RichText::new(sor).weak());
                                ctx.request_repaint_after(std::time::Duration::from_millis(500));
                            }
                            leallito(ui, &self.leallitas);
                        }
                    }
                });
            });
    }

    /// A több fájlos átírás eredménylistája.
    fn koteg_lista(&mut self, ui: &mut egui::Ui, koteg: &[KotegElem], dolgozik: bool) {
        let kesz = koteg.iter().filter(|e| matches!(e.allapot, KotegAllapot::Kesz { .. })).count();
        let hiba = koteg.iter().filter(|e| matches!(e.allapot, KotegAllapot::Hiba(_))).count();
        let var = koteg.iter().filter(|e| matches!(e.allapot, KotegAllapot::Var | KotegAllapot::Fut)).count();
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Több fájl").strong());
            let mut reszek = vec![format!("{kesz} kész")];
            if hiba > 0 {
                reszek.push(format!("{hiba} hibás"));
            }
            if var > 0 {
                reszek.push(format!("{var} hátravan"));
            }
            ui.label(RichText::new(format!("· {}", reszek.join(", "))).weak());
            if !dolgozik {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Lista bezárása").clicked() {
                        self.kozos.lock().unwrap().koteg = None;
                    }
                });
            }
        });
        let mut megnyit = None;
        egui::ScrollArea::vertical().id_salt("koteg").max_height(150.0).show(ui, |ui| {
            egui::Grid::new("koteg_racs").num_columns(3).spacing([10.0, 4.0]).striped(true).show(ui, |ui| {
                for (i, e) in koteg.iter().enumerate() {
                    let nev = e.fajl.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    let (jel, szin) = match &e.allapot {
                        KotegAllapot::Var => ("·", ui.visuals().weak_text_color()),
                        KotegAllapot::Fut => ("…", KIEMELT),
                        KotegAllapot::Kesz { .. } => ("✔", ZOLD),
                        KotegAllapot::Hiba(_) => ("✖", PIROS),
                        KotegAllapot::Kihagyva => ("–", ui.visuals().weak_text_color()),
                    };
                    ui.label(RichText::new(jel).color(szin).strong());
                    ui.label(nev);
                    ui.horizontal(|ui| match &e.allapot {
                        KotegAllapot::Var => {
                            ui.label(RichText::new("várakozik").weak());
                        }
                        KotegAllapot::Fut => {
                            ui.label(RichText::new("folyamatban").color(KIEMELT));
                        }
                        KotegAllapot::Kihagyva => {
                            ui.label(RichText::new("kihagyva").weak());
                        }
                        KotegAllapot::Hiba(h) => {
                            ui.label(RichText::new(h).color(PIROS).size(12.5));
                        }
                        KotegAllapot::Kesz { mentve, .. } => {
                            ui.label(RichText::new(format!("mentve: {}", mentve.join(", "))).weak().size(12.5));
                            if !dolgozik && ui.small_button("Megnyitás").clicked() {
                                megnyit = Some(i);
                            }
                            if cfg!(any(target_os = "macos", windows))
                                && ui.small_button(if cfg!(windows) { "Fájlkezelőben" } else { "Finderben" }).clicked()
                            {
                                mutatas_mappaban(&e.fajl);
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        });
        if let Some(i) = megnyit {
            self.koteg_megnyitas(i);
        }
    }

    /// Az „Átirat” fül: gombok, fordítás és a szöveg.
    fn atirat_ful(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, szegmensek: &[Szegmens], dolgozik: bool, forditas_nyelve: Option<usize>) {
        ui.horizontal_wrapped(|ui| {
            // lejátszás átírás közben is mehet: a felirat menet közben bővül
            if ui
                .add(egui::Button::new(RichText::new("▶ Lejátszás felirattal").strong()).fill(KIEMELT.gamma_multiply(0.35)))
                .on_hover_text("Megnyitja a videót a böngészőben, a feliratot a videóra írva")
                .clicked()
            {
                self.lejatszas(None);
            }
            ui.add_enabled_ui(!dolgozik, |ui| {
                if ui.button("Másolás").clicked() {
                    let t = if self.b.idobelyegek { motor::idobelyeges_szoveg(szegmensek) } else { motor::szovegkent(szegmensek) };
                    ctx.copy_text(t);
                    self.uzenet = Some("A szöveg a vágólapra került.".into());
                }
                if ui.button("Mentés (.txt)").clicked() {
                    let t = if self.b.idobelyegek { motor::idobelyeges_szoveg(szegmensek) } else { motor::szovegkent(szegmensek) };
                    self.mentes("txt", t, None);
                }
                if ui.button("Mentés feliratként (.srt)").clicked() {
                    let sz = if self.b.tordeles { motor::tordeles(szegmensek) } else { szegmensek.to_vec() };
                    self.mentes("srt", motor::srt(&sz), None);
                }
            });
            ui.checkbox(&mut self.b.idobelyegek, "Időbélyegek");
            ui.checkbox(&mut self.b.tordeles, "Feliratszabványos tördelés").on_hover_text(
                "A feliratban legfeljebb 2 sor × 42 karakter; a hosszú mondatokat több feliratra bontja. \
Az .srt mentésre és a lejátszóra vonatkozik.",
            );
        });

        // ---- Fordítás ----
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!dolgozik, |ui| {
                ui.label("Fordítás:");
                egui::ComboBox::from_id_salt("forditas_nyelv")
                    .selected_text(forditas::NYELVEK[self.b.forditas_nyelv].0)
                    .show_ui(ui, |ui| {
                        for (i, (nev, _)) in forditas::NYELVEK.iter().enumerate() {
                            ui.selectable_value(&mut self.b.forditas_nyelv, i, *nev);
                        }
                    });
                let felirat = if forditas_nyelve == Some(self.b.forditas_nyelv) { "Újrafordítás" } else { "Fordítás" };
                if ui
                    .button(felirat)
                    .on_hover_text("Mondatonként fordít, az időbélyegek megmaradnak. Groq API-kulcs kell hozzá.")
                    .clicked()
                {
                    self.forditas_inditas(ctx);
                }
                if self.b.groq_kulcs.trim().is_empty() {
                    ui.label(RichText::new("(Groq API-kulcs kell hozzá: Feldolgozás → Groq)").weak().size(12.5));
                }
            });
            if let Some(n) = forditas_nyelve {
                ui.add_space(12.0);
                let mut k = self.kozos.lock().unwrap();
                ui.label("Mutat:");
                ui.selectable_value(&mut k.nezet, Nezet::Eredeti, "Eredeti");
                ui.selectable_value(&mut k.nezet, Nezet::Forditas, forditas::NYELVEK[n].0.split(' ').next().unwrap_or(""));
                ui.selectable_value(&mut k.nezet, Nezet::Mindketto, "Mindkettő");
            }
        });
        ui.add_space(6.0);

        let mut ugras = None;
        egui::ScrollArea::vertical()
            .id_salt("atirat")
            .auto_shrink([false, false])
            .stick_to_bottom(dolgozik)
            .show(ui, |ui| {
                if self.b.idobelyegek {
                    egui::Grid::new("szegmensek").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        for s in szegmensek {
                            if ui
                                .add(egui::Button::new(RichText::new(motor::rovid_ido(s.kezdet_ms)).monospace().color(KIEMELT)).frame(false))
                                .on_hover_text("Lejátszás ettől a ponttól")
                                .clicked()
                            {
                                ugras = Some(s.kezdet_ms as f64 / 1000.0);
                            }
                            ui.add(egui::Label::new(RichText::new(&s.szoveg).size(15.0)).wrap());
                            ui.end_row();
                        }
                    });
                } else {
                    ui.add(egui::Label::new(RichText::new(motor::szovegkent(szegmensek)).size(15.0)).wrap());
                }
            });
        if ugras.is_some() {
            self.lejatszas(ugras);
        }
    }

    /// Az „Összefoglaló” fül.
    fn osszefoglalo_ful(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, osszefoglalo: Option<elemzes::Osszefoglalo>, dolgozik: bool, cim: &str) {
        let Some(o) = osszefoglalo else {
            ui.add_space(6.0);
            ui.label("Rövid összefoglaló, kulcspontok, döntések és teendők az átiratból, időpontokkal.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!dolgozik, |ui| {
                    if ui.button(RichText::new("Összefoglaló készítése").strong()).clicked() {
                        self.osszefoglalo_inditas(ctx);
                    }
                });
                if self.b.groq_kulcs.trim().is_empty() {
                    ui.label(RichText::new("(Groq API-kulcs kell hozzá: Feldolgozás → Groq)").weak().size(12.5));
                } else {
                    ui.label(RichText::new("Az átirat szövege a Groq nyelvi modelljéhez kerül.").weak().size(12.5));
                }
            });
            return;
        };
        let md = elemzes::markdown(&o, cim);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!dolgozik, |ui| {
                if ui.button("Másolás").clicked() {
                    ctx.copy_text(md.clone());
                    self.uzenet = Some("Az összefoglaló a vágólapra került.".into());
                }
                if ui.button("Mentés (.md)").clicked() {
                    self.mentes("md", md.clone(), Some("összefoglaló"));
                }
                if ui.button("Újra").on_hover_text("Új összefoglaló készítése").clicked() {
                    self.osszefoglalo_inditas(ctx);
                }
            });
            if let Some(u) = &self.uzenet {
                ui.label(RichText::new(u).color(ZOLD));
            }
        });
        ui.add_space(6.0);
        let mut ugras = None;
        egui::ScrollArea::vertical().id_salt("osszefoglalo").auto_shrink([false, false]).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(&o.osszefoglalo).size(15.0)).wrap());
            let mut szakasz = |ui: &mut egui::Ui, cim: &str, tetelek: Vec<(String, Option<f64>)>| {
                if tetelek.is_empty() {
                    return;
                }
                ui.add_space(12.0);
                ui.label(RichText::new(cim).strong().size(16.0));
                ui.add_space(2.0);
                egui::Grid::new(cim).num_columns(2).spacing([10.0, 5.0]).show(ui, |ui| {
                    for (szoveg, ido) in tetelek {
                        match ido_gomb(ui, ido) {
                            Some(t) => ugras = Some(t),
                            None if ido.is_none() => {
                                ui.label("");
                            }
                            None => {}
                        }
                        ui.add(egui::Label::new(RichText::new(szoveg).size(14.5)).wrap());
                        ui.end_row();
                    }
                });
            };
            szakasz(ui, "Kulcspontok", o.kulcspontok.iter().map(|t| (format!("• {}", t.szoveg), t.ido)).collect());
            szakasz(ui, "Döntések", o.dontesek.iter().map(|t| (format!("• {}", t.szoveg), t.ido)).collect());
            szakasz(
                ui,
                "Teendők",
                o.teendok
                    .iter()
                    .map(|t| {
                        let mut extra = Vec::new();
                        if !t.ki.is_empty() {
                            extra.push(format!("felelős: {}", t.ki));
                        }
                        if !t.hatarido.is_empty() {
                            extra.push(format!("határidő: {}", t.hatarido));
                        }
                        let extra = if extra.is_empty() { String::new() } else { format!(" — {}", extra.join(", ")) };
                        (format!("☐ {}{extra}", t.szoveg), t.ido)
                    })
                    .collect(),
            );
        });
        if ugras.is_some() {
            self.lejatszas(ugras);
        }
    }

    /// A „Kérdezés” fül.
    fn kerdezes_ful(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, kerdesek: &[KerdesValasz], dolgozik: bool) {
        // beviteli sor alul; a beszélgetés fölötte görgethető
        let mut ugras = None;
        let also = 74.0;
        egui::ScrollArea::vertical()
            .id_salt("kerdesek")
            .auto_shrink([false, false])
            .max_height((ui.available_height() - also).max(80.0))
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if kerdesek.is_empty() {
                    ui.label(RichText::new(
                        "Kérdezz az átiratról, például: „Mit mondott a határidőről?”, „Ki mit vállalt?”, „Hol esett szó a költségvetésről?” \
A válasz mellé a program megmutatja, hol hangzott el, és oda tudsz ugrani a lejátszóban.",
                    ).weak());
                }
                for kv in kerdesek {
                    ui.add_space(8.0);
                    ui.label(RichText::new(format!("Kérdés: {}", kv.kerdes)).strong());
                    match &kv.valasz {
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Gondolkodom…").weak());
                            });
                        }
                        Some(Err(e)) => {
                            ui.colored_label(PIROS, e);
                        }
                        Some(Ok(v)) => {
                            ui.add(egui::Label::new(RichText::new(&v.szoveg).size(15.0)).wrap());
                            for t in &v.idopontok {
                                ui.horizontal_wrapped(|ui| {
                                    if let Some(x) = ido_gomb(ui, t.ido) {
                                        ugras = Some(x);
                                    }
                                    ui.label(RichText::new(&t.szoveg).weak());
                                });
                            }
                        }
                    }
                }
            });
        if ugras.is_some() {
            self.lejatszas(ugras);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let mezo = ui.add_enabled(
                !dolgozik,
                egui::TextEdit::singleline(&mut self.kerdes)
                    .hint_text("Kérdés az átiratról…")
                    .desired_width((ui.available_width() - 110.0).max(150.0)),
            );
            let enter = mezo.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_enabled(!dolgozik, egui::Button::new("Kérdezés")).clicked() || enter) && !self.kerdes.trim().is_empty() {
                self.kerdes_inditas(ctx);
            }
        });
        let megjegyzes = if self.b.groq_kulcs.trim().is_empty() {
            "Groq API-kulcs kell hozzá (Feldolgozás → Groq)."
        } else {
            "A kérdés és az átirat releváns része a Groq nyelvi modelljéhez kerül."
        };
        ui.label(RichText::new(megjegyzes).weak().size(12.5));
    }
}

impl eframe::App for Alkalmazas {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // ráhúzott fájl(ok) vagy mappa
        let (rahuzott, folotte) = ctx.input(|i| {
            (
                i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>(),
                !i.raw.hovered_files.is_empty(),
            )
        });
        if !rahuzott.is_empty() {
            if rahuzott.len() == 1 && rahuzott[0].is_file() {
                self.inditas(&ctx, Some(Bemenet::Fajl(rahuzott[0].clone())));
            } else {
                self.koteg_inditas(&ctx, rahuzott);
            }
        }

        let dolgozik = self.dolgozik();
        let (munka, forras, hossz_ms, szegmensek, forditas_nyelve, hiba, kezdes, idotartam, hogyan, osszefoglalo, kerdesek, koteg) = {
            let mut k = self.kozos.lock().unwrap();
            k.tordeles = self.b.tordeles;
            (
                k.munka.clone(),
                k.forras.clone(),
                k.hossz_ms,
                k.megjelenitett(),
                k.forditas.as_ref().map(|(n, _)| *n),
                k.hiba.clone(),
                k.kezdes,
                k.idotartam_mp,
                k.hogyan,
                k.osszefoglalo.clone(),
                k.kerdesek.clone(),
                k.koteg.clone(),
            )
        };
        let koteg_pozicio = koteg.as_ref().and_then(|v| {
            v.iter().position(|e| matches!(e.allapot, KotegAllapot::Fut)).map(|i| (i + 1, v.len()))
        });

        egui::Frame::central_panel(&ctx.global_style())
            .inner_margin(18.0)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());

                ui.heading(RichText::new("Hangátíró").size(26.0).strong());
                ui.add_space(8.0);
                self.beallitas_sor(ui, &ctx, dolgozik);
                ui.add_space(6.0);
                self.diktalas_sor(ui);
                ui.add_space(10.0);

                self.rahuzas_vagy_haladas(ui, &ctx, &munka, folotte, !szegmensek.is_empty() || koteg.is_some(), &forras, hossz_ms, kezdes, koteg_pozicio, forditas_nyelve);

                if let Some(h) = &hiba {
                    ui.add_space(8.0);
                    ui.colored_label(PIROS, h);
                }

                if let Some(k) = &koteg {
                    self.koteg_lista(ui, k, dolgozik);
                }

                // ---- Eredmény ----
                if !szegmensek.is_empty() {
                    ui.add_space(10.0);
                    let nev = forras.as_ref().map(Forras::nev).unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&nev).strong());
                        if let Some(mp) = idotartam {
                            let mod_ = hogyan.map(|h| format!(", {h}")).unwrap_or_default();
                            ui.label(RichText::new(format!("· {} hang, {:.0} mp alatt átírva{mod_}", motor::rovid_ido(hossz_ms), mp)).weak());
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.ful, Ful::Atirat, RichText::new("Átirat").size(15.0));
                        let jel = if osszefoglalo.is_some() { " ✔" } else { "" };
                        ui.selectable_value(&mut self.ful, Ful::Osszefoglalo, RichText::new(format!("Összefoglaló{jel}")).size(15.0));
                        let db = if kerdesek.is_empty() { String::new() } else { format!(" ({})", kerdesek.len()) };
                        ui.selectable_value(&mut self.ful, Ful::Kerdezes, RichText::new(format!("Kérdezés{db}")).size(15.0));
                        if self.ful == Ful::Atirat {
                            if let Some(u) = &self.uzenet {
                                ui.add_space(10.0);
                                ui.label(RichText::new(u).color(ZOLD));
                            }
                        }
                    });
                    ui.separator();
                    let cim = match &forras {
                        Some(Forras::YouTube { cim, .. }) => cim.clone(),
                        _ => nev.clone(),
                    };
                    match self.ful {
                        Ful::Atirat => self.atirat_ful(ui, &ctx, &szegmensek, dolgozik, forditas_nyelve),
                        Ful::Osszefoglalo => self.osszefoglalo_ful(ui, &ctx, osszefoglalo, dolgozik, &cim),
                        Ful::Kerdezes => self.kerdezes_ful(ui, &ctx, &kerdesek, dolgozik),
                    }
                }
            });

        // a beállítások (és a kulcs) mentése, ha változtak
        if self.b != self.mentett {
            beallitasok::mentes(&self.b);
            self.mentett = self.b.clone();
        }
    }
}

/// Csak fejlesztői változatban: próbaadatok a felület kipróbálásához.
#[cfg(debug_assertions)]
fn demo_adatok(app: &Alkalmazas) {
    if std::env::var_os("HANGATIRO_DEMO").is_none() {
        return;
    }
    let mut k = app.kozos.lock().unwrap();
    k.forras = Some(Forras::YouTube { id: "demo".into(), cim: "Heti megbeszélés – próbafelvétel".into() });
    k.hossz_ms = 95_000;
    k.idotartam_mp = Some(2.1);
    k.hogyan = Some("a Groqnál");
    let t = [
        "Szia, ez egy próbafelvétel a hangátíró programhoz.",
        "Holnap délelőtt tízkor megyek a fogorvoshoz, utána bevásárlás.",
        "Ne felejtsem el felhívni Pétert a vízszerelő ügyében.",
        "A jelentést péntekig kell leadni, kb. két óra munka.",
        "Ennyi volt, köszönöm.",
    ];
    for (i, s) in t.iter().enumerate() {
        k.szegmensek.push(Szegmens { szavak: Vec::new(), kezdet_ms: i as i64 * 19_000, veg_ms: i as i64 * 19_000 + 15_000, szoveg: s.to_string() });
    }
    if std::env::var_os("HANGATIRO_DEMO_FORDITAS").is_some() {
        let en = [
            "Hi, this is a test recording for the transcription app.",
            "Tomorrow at ten in the morning I'm going to the dentist, then shopping.",
            "Don't forget to call Péter about the plumber.",
            "The report is due Friday, about two hours of work.",
            "That's all, thank you.",
        ];
        let f = k.szegmensek.iter().zip(en).map(|(s, e)| Szegmens { szavak: Vec::new(), szoveg: e.to_string(), ..s.clone() }).collect();
        k.forditas = Some((0, f));
        k.nezet = Nezet::Mindketto;
    }
    if std::env::var_os("HANGATIRO_DEMO_ELEMZES").is_some() {
        let t = |s: &str, i: f64| elemzes::Tetel { szoveg: s.into(), ido: Some(i) };
        k.osszefoglalo = Some(elemzes::Osszefoglalo {
            osszefoglalo: "Rövid személyes hangjegyzet a következő napok teendőiről: fogorvos, bevásárlás, egy telefonhívás és egy jelentés leadása.".into(),
            kulcspontok: vec![t("Holnap 10-kor fogorvosi időpont, utána bevásárlás.", 19.0), t("A jelentés leadási határideje péntek, kb. két óra munka.", 57.0)],
            dontesek: vec![],
            teendok: vec![
                elemzes::Teendo { szoveg: "Péter felhívása a vízszerelő ügyében".into(), ki: "".into(), hatarido: "".into(), ido: Some(38.0) },
                elemzes::Teendo { szoveg: "A jelentés megírása és leadása".into(), ki: "".into(), hatarido: "péntek".into(), ido: Some(57.0) },
            ],
        });
        k.kerdesek.push(KerdesValasz {
            kerdes: "Mikor kell leadni a jelentést?".into(),
            valasz: Some(Ok(elemzes::Valasz { szoveg: "Péntekig; a felvétel szerint kb. két óra munka.".into(), idopontok: vec![t("„A jelentést péntekig kell leadni”", 57.0)] })),
        });
    }
    if std::env::var_os("HANGATIRO_DEMO_KOTEG").is_some() {
        let kesz = |n: &str| KotegElem {
            fajl: PathBuf::from(format!("/Users/demo/Felvételek/{n}")),
            allapot: KotegAllapot::Kesz { szegmensek: k.szegmensek.clone(), mentve: vec![n.replace(".m4a", ".txt"), n.replace(".m4a", ".srt")], hossz_ms: 95_000, hogyan: None },
        };
        k.koteg = Some(vec![
            kesz("2026-12-01 megbeszélés.m4a"),
            kesz("2026-12-03 interjú.m4a"),
            KotegElem { fajl: "/Users/demo/Felvételek/hibás felvétel.m4a".into(), allapot: KotegAllapot::Hiba("A fájlban nem találtam hangot.".into()) },
            KotegElem { fajl: "/Users/demo/Felvételek/2026-12-08 előadás.mp4".into(), allapot: KotegAllapot::Fut },
            KotegElem { fajl: "/Users/demo/Felvételek/2026-12-09 jegyzet.m4a".into(), allapot: KotegAllapot::Var },
        ]);
    }
}

/// Parancssori tesztmód (az automatikus ellenőrzéshez):
///   hangatiro --teszt <modellfájl> <hangfájl> [nyelv] [szótár]
///   hangatiro --groq-teszt <groq-modell> <hangfájl> [nyelv] [szótár]   (a kulcs a GROQ_API_KEY változóban)
///   hangatiro --yt-teszt <link>
///   hangatiro --forditas-teszt <célnyelv> <mondat>…
///   hangatiro --osszefoglalo-teszt <mondat>…
///   hangatiro --kerdes-teszt <kérdés> <mondat>…
///   hangatiro --koteg-teszt <groq-modell> <fájl vagy mappa>…   (Groq-módban; a kulcs a GROQ_API_KEY változóban)
fn teszt_mod(args: &[String]) -> Option<i32> {
    let parancs = args.get(1).map(String::as_str)?;
    let kulcs = std::env::var("GROQ_API_KEY").unwrap_or_default();
    let leall = Arc::new(AtomicBool::new(false));
    let mondatok = |tol: usize| -> Vec<Szegmens> {
        args[tol..]
            .iter()
            .enumerate()
            .map(|(i, t)| Szegmens { szavak: Vec::new(), kezdet_ms: i as i64 * 3000, veg_ms: i as i64 * 3000 + 2500, szoveg: t.clone() })
            .collect()
    };
    let hiba = |e: String| {
        eprintln!("{e}");
        4
    };
    match parancs {
        "--yt-teszt" if args.len() >= 3 => {
            let url = youtube::youtube_link(&args[2]).unwrap_or_else(|| args[2].clone());
            Some(match youtube::hang_letoltes(&url, &|s| eprintln!("{s}"), &|_| {}, &leall) {
                Ok(l) => {
                    let hossz = motor::hang_betoltes(&l.fajl).map(|h| h.len() as f64 / motor::MINTAVETEL as f64);
                    println!("id={} cim={} fajl={} hossz={:?}", l.id, l.cim, l.fajl.display(), hossz);
                    0
                }
                Err(e) => hiba(e),
            })
        }
        #[cfg(debug_assertions)]
        "--lejatszo-demo" if args.len() >= 3 => {
            let szeg: Vec<Szegmens> = (0..12)
                .map(|i| {
                    let szoveg = format!("Ez a(z) {}. próbamondat, ami a videón feliratként jelenik meg.", i + 1);
                    let n = szoveg.split(' ').count() as i64;
                    let szavak = szoveg
                        .split(' ')
                        .enumerate()
                        .map(|(k, w)| motor::Szo {
                            kezdet_ms: i * 2500 + k as i64 * 2300 / n,
                            veg_ms: i * 2500 + (k as i64 + 1) * 2300 / n,
                            szoveg: w.to_string(),
                        })
                        .collect();
                    Szegmens { kezdet_ms: i * 2500, veg_ms: i * 2500 + 2300, szoveg, szavak }
                })
                .collect();
            let media = if let Some(id) = args[2].strip_prefix("yt:") {
                lejatszo::Media::YouTube { id: id.to_string() }
            } else {
                lejatszo::Media::Fajl { utvonal: PathBuf::from(&args[2]) }
            };
            let url = lejatszo::cim_teszthez("Próbavideó felirattal", media, Arc::new(move || (szeg.clone(), true))).unwrap();
            println!("{url}");
            std::thread::sleep(std::time::Duration::from_secs(120));
            Some(0)
        }
        "--forditas-teszt" if args.len() >= 4 => {
            let cel = forditas::NYELVEK.iter().find(|(n, _)| *n == args[2]).map(|(_, e)| *e).unwrap_or("English");
            let szeg = mondatok(3);
            let szotar = motor::szotar_szavak(&std::env::var("SZOTAR").unwrap_or_default());
            Some(match forditas::forditas(&kulcs, &szeg, cel, &szotar, Arc::new(|_| {}), Arc::new(|_| {}), leall) {
                Ok(f) => {
                    print!("{}", motor::srt(&forditas::ketnyelvu(&szeg, &f)));
                    0
                }
                Err(e) => hiba(e),
            })
        }
        "--osszefoglalo-teszt" if args.len() >= 3 => {
            let szeg = mondatok(2);
            Some(match elemzes::osszefoglalas(&kulcs, &szeg, &[], &|s| eprintln!("{s}"), &leall) {
                Ok(o) => {
                    print!("{}", elemzes::markdown(&o, "Teszt"));
                    0
                }
                Err(e) => hiba(e),
            })
        }
        "--kerdes-teszt" if args.len() >= 4 => {
            let szeg = mondatok(3);
            Some(match elemzes::kerdezes(&kulcs, &szeg, &[], &[], &args[2], &leall) {
                Ok(v) => {
                    println!("{}", v.szoveg);
                    for t in v.idopontok {
                        println!("  {:?} {}", t.ido, t.szoveg);
                    }
                    0
                }
                Err(e) => hiba(e),
            })
        }
        "--koteg-teszt" if args.len() >= 4 => {
            let modell: &'static str = Box::leak(args[2].clone().into_boxed_str());
            let fajlok = media_fajlok(&args[3..].iter().map(PathBuf::from).collect::<Vec<_>>());
            let kozos = Arc::new(Mutex::new(Kozos {
                munka: Munka::Semmi,
                forras: None,
                hossz_ms: 0,
                szegmensek: Vec::new(),
                hiba: None,
                kezdes: None,
                idotartam_mp: None,
                hogyan: None,
                forditas: None,
                nezet: Nezet::Eredeti,
                osszefoglalo: None,
                kerdesek: Vec::new(),
                koteg: Some(fajlok.iter().map(|f| KotegElem { fajl: f.clone(), allapot: KotegAllapot::Var }).collect()),
                tordeles: true,
            }));
            let b = KotegBeallitas { txt: true, srt: true, idobelyegek: true, tordeles: true };
            let szotar = motor::szotar_prompt(&std::env::var("SZOTAR").unwrap_or_default());
            let e = koteg_munka(&kozos, &leall, &egui::Context::default(), &Feldolgozo::Groq { kulcs, modell }, "hu", &szotar, b);
            for el in kozos.lock().unwrap().koteg.as_ref().unwrap() {
                let allapot = match &el.allapot {
                    KotegAllapot::Kesz { mentve, .. } => format!("kész, mentve: {}", mentve.join(", ")),
                    KotegAllapot::Hiba(h) => format!("hiba: {h}"),
                    KotegAllapot::Kihagyva => "kihagyva".into(),
                    KotegAllapot::Var => "vár".into(),
                    KotegAllapot::Fut => "fut".into(),
                };
                println!("{} → {allapot}", el.fajl.display());
            }
            Some(if e.is_ok() { 0 } else { hiba(e.unwrap_err()) })
        }
        // a diktálás lánca egy hangfájlon (mikrofon és beírás nélkül): mondatonként egy sor
        "--diktalas-teszt" if args.len() >= 4 => {
            let nyelv = args.get(4).cloned().unwrap_or_else(|| "auto".into());
            let hang = match motor::hang_betoltes(Path::new(&args[3])) {
                Ok(h) => h,
                Err(e) => return Some(hiba(e)),
            };
            let f = match motor::Felismero::uj(Path::new(&args[2])) {
                Ok(f) => f,
                Err(e) => return Some(hiba(e)),
            };
            eprintln!("Felismerő: {}", if f.gpu { "grafikus egységen" } else { "processzoron" });
            let mut folyamat = diktalas::Folyamatos::uj(motor::MINTAVETEL, diktalas::Beallitasok::helyi(f.gpu));
            let mut atir = |mintak: &[f32], elozo: &str| {
                let r = f.atir(mintak, &nyelv, elozo);
                if let Ok(t) = &r {
                    eprintln!("[átírás {:.1} mp hangból: {t}]", mintak.len() as f32 / motor::MINTAVETEL as f32);
                }
                r
            };
            // a hangot úgy adagoljuk, mintha a mikrofon adná (valós időben nem várunk)
            let mut esemenyek = Vec::new();
            let kiir = |mp: f32, e: diktalas::Esemeny| {
                if let diktalas::Esemeny::Vegleges(t) = e {
                    eprintln!("({mp:.1}. mp-nél)");
                    println!("{t}");
                }
            };
            for (i, d) in hang.chunks(motor::MINTAVETEL as usize / 50).enumerate() {
                let mp = (i * (motor::MINTAVETEL as usize / 50)) as f32 / motor::MINTAVETEL as f32;
                match folyamat.halad(d, &mut atir) {
                    Ok(e) => esemenyek.extend(e.into_iter().map(|e| (mp, e))),
                    Err(e) => return Some(hiba(e)),
                }
                for (m, e) in esemenyek.drain(..) {
                    kiir(m, e);
                }
            }
            match folyamat.lezar(&mut atir) {
                Ok(e) => {
                    for e in e {
                        kiir(f32::NAN, e);
                    }
                }
                Err(e) => return Some(hiba(e)),
            }
            Some(0)
        }
        "--teszt" | "--groq-teszt" if args.len() >= 4 => {
            let nyelv: &'static str = Box::leak(args.get(4).cloned().unwrap_or_else(|| "auto".into()).into_boxed_str());
            let szotar = motor::szotar_prompt(args.get(5).map(String::as_str).unwrap_or(""));
            let hang = match motor::hang_betoltes(Path::new(&args[3])) {
                Ok(h) => h,
                Err(e) => return Some(hiba(e)),
            };
            eprintln!("Hang betöltve: {:.2} mp", hang.len() as f64 / motor::MINTAVETEL as f64);
            eprintln!("Rendszer: {}", whisper_rs::print_system_info().trim());
            let inditas = std::time::Instant::now();
            let eredmeny = if parancs == "--groq-teszt" {
                groq::atiras(&kulcs, &args[2], &hang, nyelv, &szotar, Arc::new(|_| {}), Arc::new(|_| {}), leall).map(|sz| (sz, "a Groqnál"))
            } else {
                motor::atiras(Path::new(&args[2]), &hang, nyelv, &szotar, Arc::new(|_| {}), Arc::new(|_| {}), || {}, leall)
                    .map(|(sz, gpu)| {
                        let hol = match (gpu, motor::grafikus_gyorsitas()) {
                            (true, Some(g)) => format!("a grafikus egységen ({g})"),
                            _ => "a processzoron".into(),
                        };
                        (sz, &*Box::leak(hol.into_boxed_str()))
                    })
            };
            Some(match eredmeny {
                Ok((sz, hol)) if !sz.is_empty() => {
                    eprintln!("Átírva {hol}, {:.1} mp alatt.", inditas.elapsed().as_secs_f64());
                    // szavankénti idők (a próbán ellenőrizzük, hogy megvannak)
                    let szavak: Vec<String> =
                        sz.iter().flat_map(|s| &s.szavak).map(|w| format!("{}@{:.2}", w.szoveg, w.kezdet_ms as f64 / 1000.0)).collect();
                    eprintln!("Szavak: {}", szavak.join(" "));
                    print!("{}", motor::idobelyeges_szoveg(&sz));
                    0
                }
                Ok(_) => {
                    eprintln!("Üres átirat.");
                    3
                }
                Err(e) => hiba(e),
            })
        }
        _ => None,
    }
}

/// A diktálás gyorsbillentyűje (Windowson Ctrl+Alt+D, Macen Control+Option+D).
/// A rendszer bármelyik programból ide jelzi, ha lenyomták.
fn gyorsbillentyu_beallitas(
    diktalas: Arc<diktalas::Diktalas>,
    ctx: egui::Context,
) -> Result<global_hotkey::GlobalHotKeyManager, String> {
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    let hiba = |e: String| {
        format!("A {} gyorsbillentyűt nem sikerült beállítani ({e}); a diktálás a gombbal indítható.", diktalas::GYORSBILLENTYU)
    };
    let m = GlobalHotKeyManager::new().map_err(|e| hiba(e.to_string()))?;
    let gyorsbill = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyD);
    m.register(gyorsbill).map_err(|e| hiba(e.to_string()))?;
    let id = gyorsbill.id();
    std::thread::spawn(move || {
        while let Ok(e) = GlobalHotKeyEvent::receiver().recv() {
            if e.id == id && e.state == HotKeyState::Pressed {
                diktalas.valtas();
                ctx.request_repaint();
            }
        }
    });
    Ok(m)
}

/// Megmutatja a fájlt a Finderben (Mac) vagy a Fájlkezelőben (Windows), kijelölve.
fn mutatas_mappaban(fajl: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg("-R").arg(fajl).spawn();
    }
    #[cfg(windows)]
    {
        // az explorer a /select,"útvonal" alakot várja egyben, a szokásos idézés nélkül
        use std::os::windows::process::CommandExt;
        let mut arg = std::ffi::OsString::from("/select,\"");
        arg.push(fajl.as_os_str());
        arg.push("\"");
        let _ = std::process::Command::new("explorer.exe").raw_arg(arg).spawn();
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = fajl;
}

fn main() -> eframe::Result {
    #[cfg(windows)]
    vulkan::elokeszites();
    motor::naplo_elnemitas();

    let args: Vec<String> = std::env::args().collect();
    if let Some(kod) = teszt_mod(&args) {
        std::process::exit(kod);
    }

    let opciok = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Hangátíró")
            .with_inner_size([860.0, 760.0])
            .with_min_inner_size([660.0, 520.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    // Windowson az ablak és a tálca ikonja (Macen az .app csomag ikonja látszik)
    #[cfg(windows)]
    let opciok = {
        let mut o = opciok;
        if let Ok(ikon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/ikon.png")) {
            o.viewport = o.viewport.with_icon(ikon);
        }
        o
    };
    eframe::run_native(
        "Hangátíró",
        opciok,
        Box::new(|_cc| {
            #[allow(unused_mut)]
            let mut app = Alkalmazas::new(&_cc.egui_ctx);
            #[cfg(debug_assertions)]
            if let Ok(f) = std::env::var("HANGATIRO_DEMO_FUL") {
                app.ful = match f.as_str() {
                    "osszefoglalo" => Ful::Osszefoglalo,
                    "kerdezes" => Ful::Kerdezes,
                    _ => Ful::Atirat,
                };
            }
            Ok(Box::new(app))
        }),
    )
}
