//! Hangátíró – hangfájlok átírása szöveggé a Whisper modellel.
//!
//! Két feldolgozási mód van:
//! * helyben, a gépen (whisper.cpp, Macen a grafikus egységen),
//! * a Groq felhőszolgáltatással (saját API-kulccsal), ami sokkal gyorsabb.
//!
//! Ráhúzol egy hang- vagy videófájlt, vagy beillesztesz egy YouTube-linket; a program
//! átírja, elmentheted szövegként (.txt) vagy feliratként (.srt), és visszajátszhatod
//! a videót a felirattal a böngészőben.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod beallitasok;
mod forditas;
mod groq;
mod lejatszo;
mod modellek;
mod motor;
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
}

/// Mit mutasson az átirat, a mentés és a lejátszó.
#[derive(Clone, Copy, PartialEq)]
enum Nezet {
    Eredeti,
    Forditas,
    Mindketto,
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
                let letoltesek = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Downloads"));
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
    kozos: Arc<Mutex<Kozos>>,
    leallitas: Arc<AtomicBool>,
    uzenet: Option<String>,
}

impl Alkalmazas {
    fn new() -> Self {
        let mut b = beallitasok::betoltes();
        b.helyi_modell = b.helyi_modell.min(modellek::MODELLEK.len() - 1);
        b.groq_modell = b.groq_modell.min(groq::MODELLEK.len() - 1);
        b.nyelv = b.nyelv.min(NYELVEK.len() - 1);
        let app = Alkalmazas {
            mentett: b.clone(),
            b,
            kulcs_latszik: false,
            link: String::new(),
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
            })),
            leallitas: Arc::new(AtomicBool::new(false)),
            uzenet: None,
        };
        // csak fejlesztői változatban: próbaátirat a felület kipróbálásához
        #[cfg(debug_assertions)]
        if std::env::var_os("HANGATIRO_DEMO").is_some() {
            let mut k = app.kozos.lock().unwrap();
            k.forras = Some(Forras::YouTube { id: "demo".into(), cim: "Hangjegyzet – próbavideó".into() });
            k.hossz_ms = 95_000;
            k.idotartam_mp = Some(2.1);
            k.hogyan = Some("a Groqnál");
            let t = ["Szia, ez egy próbafelvétel a hangátíró programhoz.", "Holnap délelőtt tízkor megyek a fogorvoshoz, utána bevásárlás.", "Ne felejtsem el felhívni Pétert a vízszerelő ügyében.", "A jelentést péntekig kell leadni, kb. két óra munka.", "Ennyi volt, köszönöm."];
            for (i, s) in t.iter().enumerate() {
                k.szegmensek.push(Szegmens { kezdet_ms: i as i64 * 19_000, veg_ms: i as i64 * 19_000 + 15_000, szoveg: s.to_string() });
            }
            if std::env::var_os("HANGATIRO_DEMO_FORDITAS").is_some() {
                let en = ["Hi, this is a test recording for the transcription app.", "Tomorrow at ten in the morning I'm going to the dentist, then shopping.", "Don't forget to call Péter about the plumber.", "The report is due Friday, about two hours of work.", "That's all, thank you."];
                let f = k.szegmensek.iter().zip(en).map(|(s, e)| Szegmens { szoveg: e.to_string(), ..s.clone() }).collect();
                k.forditas = Some((0, f));
                k.nezet = Nezet::Mindketto;
            }
        }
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

    /// Elindítja a háttérben: (ha kell) modell letöltése, hang betöltése, átírás.
    fn inditas(&mut self, ctx: &egui::Context, bemenet: Option<Bemenet>) {
        if self.dolgozik() {
            return;
        }
        let feldolgozo = self.feldolgozo();
        self.uzenet = None;
        self.leallitas.store(false, Ordering::Relaxed);
        {
            let mut k = self.kozos.lock().unwrap();
            k.hiba = None;
            if let Feldolgozo::Groq { kulcs, .. } = &feldolgozo {
                if kulcs.is_empty() {
                    k.hiba = Some("Groq módhoz add meg az API-kulcsodat fent, vagy válts helyi feldolgozásra.".into());
                    return;
                }
            }
            if bemenet.is_some() {
                k.forras = None;
                k.szegmensek.clear();
                k.idotartam_mp = None;
                k.hogyan = None;
                k.forditas = None;
                k.nezet = Nezet::Eredeti;
            }
            k.munka = match &feldolgozo {
                Feldolgozo::Helyi { modell } if !modellek::letoltve(&modellek::MODELLEK[*modell]) => {
                    Munka::Letoltes { kesz: 0, teljes: 0 }
                }
                _ => Munka::Betoltes,
            };
        }

        let kozos = self.kozos.clone();
        let leallitas = self.leallitas.clone();
        let ctx = ctx.clone();
        let nyelv = NYELVEK[self.b.nyelv].1;

        std::thread::spawn(move || {
            let eredmeny = hatter_munka(&kozos, &leallitas, &ctx, feldolgozo, nyelv, bemenet);
            let mut k = kozos.lock().unwrap();
            if let Err(h) = eredmeny {
                k.hiba = Some(h);
            }
            k.munka = Munka::Semmi;
            ctx.request_repaint();
        });
    }

    fn fajl_valasztas(&mut self, ctx: &egui::Context) {
        if let Some(utvonal) = rfd::FileDialog::new()
            .set_title("Hang- vagy videófájl kiválasztása")
            .add_filter(
                "Hang és videó",
                &["mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "caf", "aiff", "aif", "mp4", "m4v", "mov", "mkv", "webm"],
            )
            .add_filter("Minden fájl", &["*"])
            .pick_file()
        {
            self.inditas(ctx, Some(Bemenet::Fajl(utvonal)));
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

    /// A lejátszó megnyitása a böngészőben, felirattal.
    fn lejatszas(&mut self) {
        let (forras, pillanatkep) = {
            let k = self.kozos.lock().unwrap();
            (k.forras.clone(), k.megjelenitett())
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
                (k.megjelenitett(), k.munka == Munka::Semmi)
            } else {
                (pillanatkep.clone(), true)
            }
        });
        let cim = match &forras {
            Forras::YouTube { cim, .. } => cim.clone(),
            f => f.nev(),
        };
        if let Err(e) = lejatszo::megnyitas(&cim, media, adat) {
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
        let (kozos, leallitas, ctx) = (self.kozos.clone(), self.leallitas.clone(), ctx.clone());
        std::thread::spawn(move || {
            let (k1, c1) = (kozos.clone(), ctx.clone());
            let (k2, c2) = (kozos.clone(), ctx.clone());
            let eredmeny = forditas::forditas(
                &kulcs,
                &eredeti,
                forditas::NYELVEK[cel].1,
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

    fn mentes(&mut self, kiterjesztes: &str, tartalom: String) {
        let (mappa, alapnev) = {
            let k = self.kozos.lock().unwrap();
            let (m, mut n) = k.forras.as_ref().map(Forras::mentes_hely).unwrap_or((None, "atirat".into()));
            if let Some((ny, _)) = &k.forditas {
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
            .set_title("Átirat mentése")
            .set_file_name(format!("{alapnev}.{kiterjesztes}"))
            .add_filter(kiterjesztes.to_uppercase(), &[kiterjesztes]);
        if let Some(m) = mappa {
            dialog = dialog.set_directory(m);
        }
        if let Some(cel) = dialog.save_file() {
            self.uzenet = Some(match std::fs::write(&cel, tartalom) {
                Ok(()) => format!(
                    "Elmentve: {}",
                    cel.file_name().and_then(|s| s.to_str()).unwrap_or("")
                ),
                Err(e) => format!("Nem sikerült menteni: {e}"),
            });
        }
    }
}

/// A háttérszál teljes munkája.
fn hatter_munka(
    kozos: &Arc<Mutex<Kozos>>,
    leallitas: &Arc<AtomicBool>,
    ctx: &egui::Context,
    feldolgozo: Feldolgozo,
    nyelv: &'static str,
    bemenet: Option<Bemenet>,
) -> Result<(), String> {
    // 1. helyi módban a modell letöltése, ha még nincs meg
    if let Feldolgozo::Helyi { modell } = feldolgozo {
        let m = &modellek::MODELLEK[modell];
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

    let Some(bemenet) = bemenet else {
        return Ok(()); // csak a modellt kellett letölteni
    };

    // 2. hang betöltése (YouTube-nál előbb letöltés)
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

    // 3. átírás, a szegmensek menet közben jelennek meg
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
                &modellek::utvonal(&modellek::MODELLEK[modell]),
                &hang,
                nyelv,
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
            let sz = groq::atiras(&kulcs, modell, &hang, nyelv, uj_szegmens, haladas, leallitas.clone())?;
            (sz, "a Groqnál")
        }
    };

    let mut k = kozos.lock().unwrap();
    k.szegmensek = vegleges;
    k.idotartam_mp = k.kezdes.map(|t| t.elapsed().as_secs_f32());
    k.hogyan = Some(hogyan);
    Ok(())
}

fn mb(b: u64) -> String {
    format!("{:.0}", b as f64 / 1_000_000.0)
}

impl Alkalmazas {
    /// A feldolgozás, a modell és a nyelv választói, valamint a módtól függő sor alattuk.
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
                        .width(170.0)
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
}

impl eframe::App for Alkalmazas {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // ráhúzott fájl
        let (rahuzott, folotte) = ctx.input(|i| {
            (
                i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| !p.as_os_str().is_empty()),
                !i.raw.hovered_files.is_empty(),
            )
        });
        if let Some(f) = rahuzott {
            self.inditas(&ctx, Some(Bemenet::Fajl(f)));
        }

        let dolgozik = self.dolgozik();
        let (munka, forras, hossz_ms, szegmensek, forditas_nyelve, hiba, kezdes, idotartam, hogyan) = {
            let k = self.kozos.lock().unwrap();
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
            )
        };

        egui::Frame::central_panel(&ctx.global_style())
            .inner_margin(18.0)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());

                ui.heading(RichText::new("Hangátíró").size(26.0).strong());
                ui.add_space(8.0);
                self.beallitas_sor(ui, &ctx, dolgozik);
                ui.add_space(12.0);

                // ---- Ráhúzási terület / haladás ----
                let keret_szin = if folotte { KIEMELT } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
                egui::Frame::new()
                    .stroke(egui::Stroke::new(if folotte { 2.5 } else { 1.5 }, keret_szin))
                    .corner_radius(12.0)
                    .inner_margin(18.0)
                    .fill(if folotte { KIEMELT.gamma_multiply(0.08) } else { Color32::TRANSPARENT })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| match &munka {
                            Munka::Semmi => {
                                if szegmensek.is_empty() {
                                    ui.add_space(60.0);
                                }
                                ui.label(RichText::new("Húzz ide egy hang- vagy videófájlt").size(18.0));
                                ui.label(RichText::new("mp3, m4a, wav, flac, ogg, mp4, mov…").weak());
                                ui.add_space(6.0);
                                if ui.button(RichText::new("Fájl kiválasztása…").size(15.0)).clicked() {
                                    self.fajl_valasztas(&ctx);
                                }
                                ui.add_space(14.0);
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
                                            self.youtube_inditas(&ctx);
                                        }
                                    },
                                );
                                if szegmensek.is_empty() {
                                    ui.add_space(60.0);
                                }
                            }
                            Munka::Letoltes { kesz, teljes } => {
                                ui.label(format!("Modell letöltése (csak első alkalommal): {} / {} MB", mb(*kesz), mb(*teljes)));
                                let arany = if *teljes > 0 { *kesz as f32 / *teljes as f32 } else { 0.0 };
                                ui.add(egui::ProgressBar::new(arany).show_percentage());
                                if ui.button("Leállítás").clicked() {
                                    self.leallitas.store(true, Ordering::Relaxed);
                                }
                            }
                            Munka::YouTube { szoveg, szazalek } => {
                                ui.label(szoveg.as_str());
                                ui.add(egui::ProgressBar::new(*szazalek / 100.0).show_percentage().animate(true));
                                if ui.button("Leállítás").clicked() {
                                    self.leallitas.store(true, Ordering::Relaxed);
                                }
                            }
                            Munka::Forditas { szazalek } => {
                                let ny = forditas_nyelve.map(|n| forditas::NYELVEK[n].0).unwrap_or("");
                                ui.label(format!("Fordítás ({ny})…"));
                                ui.add(egui::ProgressBar::new(*szazalek as f32 / 100.0).show_percentage().animate(true));
                                if ui.button("Leállítás").clicked() {
                                    self.leallitas.store(true, Ordering::Relaxed);
                                }
                            }
                            Munka::Betoltes => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Hang betöltése…");
                                });
                            }
                            Munka::Atiras { szazalek } => {
                                let nev = forras.as_ref().map(Forras::nev).unwrap_or_default();
                                let mit = if self.b.groq { "Feltöltés és átírás a Groqnál" } else { "Átírás" };
                                ui.label(format!("{mit}: {nev} ({})", motor::rovid_ido(hossz_ms)));
                                ui.add(egui::ProgressBar::new(*szazalek as f32 / 100.0).show_percentage().animate(true));
                                if let Some(t) = kezdes {
                                    ui.label(RichText::new(format!("Eltelt idő: {}", motor::rovid_ido(t.elapsed().as_millis() as i64))).weak());
                                    ctx.request_repaint_after(std::time::Duration::from_millis(500));
                                }
                                if ui.button("Leállítás").clicked() {
                                    self.leallitas.store(true, Ordering::Relaxed);
                                }
                            }
                        });
                    });

                if let Some(h) = &hiba {
                    ui.add_space(8.0);
                    ui.colored_label(PIROS, h);
                }

                // ---- Eredmény ----
                if !szegmensek.is_empty() {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let nev = forras.as_ref().map(Forras::nev).unwrap_or_default();
                        ui.label(RichText::new(nev).strong());
                        if let Some(mp) = idotartam {
                            let mod_ = hogyan.map(|h| format!(", {h}")).unwrap_or_default();
                            ui.label(RichText::new(format!("· {} hang, {:.0} mp alatt átírva{mod_}", motor::rovid_ido(hossz_ms), mp)).weak());
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        // lejátszás átírás közben is mehet: a felirat menet közben bővül
                        if ui
                            .add(egui::Button::new(RichText::new("▶ Lejátszás felirattal").strong()).fill(KIEMELT.gamma_multiply(0.35)))
                            .on_hover_text("Megnyitja a videót a böngészőben, a feliratot a videóra írva")
                            .clicked()
                        {
                            self.lejatszas();
                        }
                        ui.add_enabled_ui(!dolgozik, |ui| {
                            if ui.button("Másolás").clicked() {
                                let t = if self.b.idobelyegek { motor::idobelyeges_szoveg(&szegmensek) } else { motor::szovegkent(&szegmensek) };
                                ctx.copy_text(t);
                                self.uzenet = Some("A szöveg a vágólapra került.".into());
                            }
                            if ui.button("Mentés szövegként (.txt)").clicked() {
                                let t = if self.b.idobelyegek { motor::idobelyeges_szoveg(&szegmensek) } else { motor::szovegkent(&szegmensek) };
                                self.mentes("txt", t);
                            }
                            if ui.button("Mentés feliratként (.srt)").clicked() {
                                self.mentes("srt", motor::srt(&szegmensek));
                            }
                        });
                        ui.checkbox(&mut self.b.idobelyegek, "Időbélyegek");
                        if let Some(u) = &self.uzenet {
                            ui.label(RichText::new(u).color(ZOLD));
                        }
                    });

                    // ---- Fordítás ----
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_enabled_ui(!dolgozik, |ui| {
                            ui.label("Fordítás:");
                            egui::ComboBox::from_id_salt("forditas_nyelv")
                                .selected_text(forditas::NYELVEK[self.b.forditas_nyelv.min(forditas::NYELVEK.len() - 1)].0)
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
                                self.forditas_inditas(&ctx);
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

                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .stick_to_bottom(dolgozik)
                        .show(ui, |ui| {
                            if self.b.idobelyegek {
                                egui::Grid::new("szegmensek").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                                    for s in &szegmensek {
                                        ui.label(RichText::new(motor::rovid_ido(s.kezdet_ms)).monospace().color(KIEMELT));
                                        ui.add(egui::Label::new(RichText::new(&s.szoveg).size(15.0)).wrap());
                                        ui.end_row();
                                    }
                                });
                            } else {
                                ui.add(egui::Label::new(RichText::new(motor::szovegkent(&szegmensek)).size(15.0)).wrap());
                            }
                        });
                }
            });

        // a beállítások (és a kulcs) mentése, ha változtak
        if self.b != self.mentett {
            beallitasok::mentes(&self.b);
            self.mentett = self.b.clone();
        }
    }
}

/// Parancssori tesztmód (az automatikus ellenőrzéshez):
///   hangatiro --teszt <modellfájl> <hangfájl> [nyelv]
///   hangatiro --groq-teszt <groq-modell> <hangfájl> [nyelv]   (a kulcs a GROQ_API_KEY változóban)
fn teszt_mod(args: &[String]) -> Option<i32> {
    if args.get(1).map(String::as_str) == Some("--yt-teszt") && args.len() >= 3 {
        let url = youtube::youtube_link(&args[2]).unwrap_or_else(|| args[2].clone());
        let leall = Arc::new(AtomicBool::new(false));
        return Some(match youtube::hang_letoltes(&url, &|s| eprintln!("{s}"), &|_| {}, &leall) {
            Ok(l) => {
                let hossz = motor::hang_betoltes(&l.fajl).map(|h| h.len() as f64 / motor::MINTAVETEL as f64);
                println!("id={} cim={} fajl={} hossz={:?}", l.id, l.cim, l.fajl.display(), hossz);
                0
            }
            Err(e) => {
                eprintln!("{e}");
                4
            }
        });
    }
    // csak fejlesztői változatban: a lejátszó oldal kipróbálása próbaátirattal
    #[cfg(debug_assertions)]
    if args.get(1).map(String::as_str) == Some("--lejatszo-demo") && args.len() >= 3 {
        let szeg: Vec<Szegmens> = (0..12)
            .map(|i| Szegmens {
                kezdet_ms: i * 2500,
                veg_ms: i * 2500 + 2300,
                szoveg: format!("Ez a(z) {}. próbamondat, ami a videón feliratként jelenik meg.", i + 1),
            })
            .collect();
        let media = if args[2].starts_with("yt:") {
            lejatszo::Media::YouTube { id: args[2][3..].to_string() }
        } else {
            lejatszo::Media::Fajl { utvonal: PathBuf::from(&args[2]) }
        };
        let url = lejatszo::cim_teszthez("Próbavideó felirattal", media, Arc::new(move || (szeg.clone(), true))).unwrap();
        println!("{url}");
        std::thread::sleep(std::time::Duration::from_secs(120));
        return Some(0);
    }
    if args.get(1).map(String::as_str) == Some("--forditas-teszt") && args.len() >= 4 {
        let cel = forditas::NYELVEK.iter().find(|(n, _)| *n == args[2]).map(|(_, e)| *e).unwrap_or("English");
        let szeg: Vec<Szegmens> = args[3..]
            .iter()
            .enumerate()
            .map(|(i, t)| Szegmens { kezdet_ms: i as i64 * 3000, veg_ms: i as i64 * 3000 + 2500, szoveg: t.clone() })
            .collect();
        let kulcs = std::env::var("GROQ_API_KEY").unwrap_or_default();
        return Some(match forditas::forditas(&kulcs, &szeg, cel, Arc::new(|_| {}), Arc::new(|_| {}), Arc::new(AtomicBool::new(false))) {
            Ok(f) => {
                print!("{}", motor::srt(&forditas::ketnyelvu(&szeg, &f)));
                0
            }
            Err(e) => {
                eprintln!("{e}");
                4
            }
        });
    }
    let groq_mod = match args.get(1).map(String::as_str) {
        Some("--teszt") => false,
        Some("--groq-teszt") => true,
        _ => return None,
    };
    if args.len() < 4 {
        eprintln!("Használat: hangatiro --teszt <modell> <hangfájl> [nyelv]");
        return Some(1);
    }
    let nyelv: &'static str = Box::leak(args.get(4).cloned().unwrap_or_else(|| "auto".into()).into_boxed_str());
    let hang = match motor::hang_betoltes(Path::new(&args[3])) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("{e}");
            return Some(2);
        }
    };
    eprintln!("Hang betöltve: {:.2} mp", hang.len() as f64 / motor::MINTAVETEL as f64);
    let leall = Arc::new(AtomicBool::new(false));
    let eredmeny = if groq_mod {
        let kulcs = std::env::var("GROQ_API_KEY").unwrap_or_default();
        groq::atiras(&kulcs, &args[2], &hang, nyelv, Arc::new(|_| {}), Arc::new(|_| {}), leall)
            .map(|sz| (sz, "a Groqnál"))
    } else {
        motor::atiras(Path::new(&args[2]), &hang, nyelv, Arc::new(|_| {}), Arc::new(|_| {}), || {}, leall)
            .map(|(sz, gpu)| (sz, if gpu { "a grafikus egységen (Metal)" } else { "a processzoron" }))
    };
    match eredmeny {
        Ok((sz, hol)) if !sz.is_empty() => {
            eprintln!("Átírva {hol}.");
            print!("{}", motor::idobelyeges_szoveg(&sz));
            Some(0)
        }
        Ok(_) => {
            eprintln!("Üres átirat.");
            Some(3)
        }
        Err(e) => {
            eprintln!("{e}");
            Some(4)
        }
    }
}

fn main() -> eframe::Result {
    motor::naplo_elnemitas();

    let args: Vec<String> = std::env::args().collect();
    if let Some(kod) = teszt_mod(&args) {
        std::process::exit(kod);
    }

    let opciok = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Hangátíró")
            .with_inner_size([800.0, 660.0])
            .with_min_inner_size([620.0, 460.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("Hangátíró", opciok, Box::new(|_cc| Ok(Box::new(Alkalmazas::new()))))
}
