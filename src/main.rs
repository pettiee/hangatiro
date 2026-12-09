//! Hangátíró – hangfájlok átírása szöveggé a Whisper modellel, a gépen helyben.
//!
//! Ráhúzol egy hang- vagy videófájlt, a program átírja, és elmentheted
//! szövegként (.txt) vagy feliratként (.srt).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod modellek;
mod motor;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{self, Color32, RichText};
use motor::Szegmens;

const NYELVEK: [(&str, &str); 4] = [
    ("Magyar", "hu"),
    ("Angol", "en"),
    ("Német", "de"),
    ("Automatikus felismerés", "auto"),
];

const KIEMELT: Color32 = Color32::from_rgb(64, 132, 255);

/// Mit csinál éppen a háttérszál.
#[derive(Clone, PartialEq)]
enum Munka {
    Semmi,
    Letoltes { kesz: u64, teljes: u64 },
    Betoltes,
    Atiras { szazalek: i32 },
}

/// A felület és a háttérszál közös adatai.
struct Kozos {
    munka: Munka,
    fajl: Option<PathBuf>,
    hossz_ms: i64,
    szegmensek: Vec<Szegmens>,
    hiba: Option<String>,
    kezdes: Option<Instant>,
    idotartam_mp: Option<f32>,
    /// a grafikus egységen futott-e az utolsó átírás
    gpu: Option<bool>,
}

struct Alkalmazas {
    modell: usize,
    nyelv: usize,
    idobelyegek: bool,
    kozos: Arc<Mutex<Kozos>>,
    leallitas: Arc<AtomicBool>,
    uzenet: Option<String>,
}

impl Alkalmazas {
    fn new() -> Self {
        let app = Alkalmazas {
            modell: modellek::ALAP_MODELL,
            nyelv: 0,
            idobelyegek: true,
            kozos: Arc::new(Mutex::new(Kozos {
                munka: Munka::Semmi,
                fajl: None,
                hossz_ms: 0,
                szegmensek: Vec::new(),
                hiba: None,
                kezdes: None,
                idotartam_mp: None,
                gpu: None,
            })),
            leallitas: Arc::new(AtomicBool::new(false)),
            uzenet: None,
        };
        // csak fejlesztői változatban: próbaátirat a felület kipróbálásához
        #[cfg(debug_assertions)]
        if std::env::var_os("HANGATIRO_DEMO").is_some() {
            let mut k = app.kozos.lock().unwrap();
            k.fajl = Some("/Users/demo/Hangjegyzet 2026-12-09.m4a".into());
            k.hossz_ms = 95_000;
            k.idotartam_mp = Some(6.4);
            let t = ["Szia, ez egy próbafelvétel a hangátíró programhoz.", "Holnap délelőtt tízkor megyek a fogorvoshoz, utána bevásárlás.", "Ne felejtsem el felhívni Pétert a vízszerelő ügyében.", "A jelentést péntekig kell leadni, kb. két óra munka.", "Ennyi volt, köszönöm."];
            for (i, s) in t.iter().enumerate() {
                k.szegmensek.push(Szegmens { kezdet_ms: i as i64 * 19_000, veg_ms: i as i64 * 19_000 + 15_000, szoveg: s.to_string() });
            }
        }
        app
    }

    fn dolgozik(&self) -> bool {
        self.kozos.lock().unwrap().munka != Munka::Semmi
    }

    /// Elindítja a háttérben: (ha kell) modell letöltése, hang betöltése, átírás.
    fn inditas(&mut self, ctx: &egui::Context, fajl: Option<PathBuf>) {
        if self.dolgozik() {
            return;
        }
        self.uzenet = None;
        self.leallitas.store(false, Ordering::Relaxed);
        {
            let mut k = self.kozos.lock().unwrap();
            k.hiba = None;
            if fajl.is_some() {
                k.fajl = fajl.clone();
                k.szegmensek.clear();
                k.idotartam_mp = None;
                k.gpu = None;
            }
            k.munka = if modellek::letoltve(&modellek::MODELLEK[self.modell]) {
                Munka::Betoltes
            } else {
                Munka::Letoltes { kesz: 0, teljes: 0 }
            };
        }

        let kozos = self.kozos.clone();
        let leallitas = self.leallitas.clone();
        let ctx = ctx.clone();
        let modell_idx = self.modell;
        let nyelv = NYELVEK[self.nyelv].1;

        std::thread::spawn(move || {
            let eredmeny = hatter_munka(&kozos, &leallitas, &ctx, modell_idx, nyelv, fajl);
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
            self.inditas(ctx, Some(utvonal));
        }
    }

    fn mentes(&mut self, kiterjesztes: &str, tartalom: String) {
        let (mappa, alapnev) = {
            let k = self.kozos.lock().unwrap();
            let f = k.fajl.clone().unwrap_or_default();
            (
                f.parent().map(Path::to_path_buf),
                f.file_stem().and_then(|s| s.to_str()).unwrap_or("atirat").to_string(),
            )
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
    modell_idx: usize,
    nyelv: &'static str,
    fajl: Option<PathBuf>,
) -> Result<(), String> {
    let modell = &modellek::MODELLEK[modell_idx];

    // 1. modell letöltése, ha még nincs meg
    if !modellek::letoltve(modell) {
        let k2 = kozos.clone();
        let c2 = ctx.clone();
        let mut utolso = 0u64;
        modellek::letoltes(
            modell,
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

    let Some(fajl) = fajl else {
        return Ok(()); // csak a modellt kellett letölteni
    };

    // 2. hang betöltése
    kozos.lock().unwrap().munka = Munka::Betoltes;
    ctx.request_repaint();
    let hang = motor::hang_betoltes(&fajl)?;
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
    let k_ujra = kozos.clone();
    let (vegleges, gpu) = motor::atiras(
        &modellek::utvonal(modell),
        &hang,
        nyelv,
        Arc::new(move |s| {
            k_szeg.lock().unwrap().szegmensek.push(s);
            c_szeg.request_repaint();
        }),
        Arc::new(move |p| {
            k_hal.lock().unwrap().munka = Munka::Atiras { szazalek: p };
            c_hal.request_repaint();
        }),
        move || {
            // a grafikus gyorsítás nem sikerült: újrakezdés a processzoron
            let mut k = k_ujra.lock().unwrap();
            k.szegmensek.clear();
            k.munka = Munka::Atiras { szazalek: 0 };
        },
        leallitas.clone(),
    )?;

    let mut k = kozos.lock().unwrap();
    k.szegmensek = vegleges;
    k.idotartam_mp = k.kezdes.map(|t| t.elapsed().as_secs_f32());
    k.gpu = Some(gpu);
    Ok(())
}

fn mb(b: u64) -> String {
    format!("{:.0}", b as f64 / 1_000_000.0)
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
            self.inditas(&ctx, Some(f));
        }

        let dolgozik = self.dolgozik();
        let (munka, fajl, hossz_ms, szegmensek, hiba, kezdes, idotartam, gpu) = {
            let k = self.kozos.lock().unwrap();
            (
                k.munka.clone(),
                k.fajl.clone(),
                k.hossz_ms,
                k.szegmensek.clone(),
                k.hiba.clone(),
                k.kezdes,
                k.idotartam_mp,
                k.gpu,
            )
        };

        egui::Frame::central_panel(&ctx.global_style())
            .inner_margin(18.0)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());

                // ---- Fejléc és beállítások ----
                ui.horizontal(|ui| {
                    ui.heading(RichText::new("Hangátíró").size(26.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled_ui(!dolgozik, |ui| {
                            egui::ComboBox::from_id_salt("nyelv")
                                .selected_text(NYELVEK[self.nyelv].0)
                                .show_ui(ui, |ui| {
                                    for (i, (nev, _)) in NYELVEK.iter().enumerate() {
                                        ui.selectable_value(&mut self.nyelv, i, *nev);
                                    }
                                });
                            ui.label("Nyelv:");
                            ui.add_space(12.0);
                            let m = &modellek::MODELLEK[self.modell];
                            egui::ComboBox::from_id_salt("modell")
                                .selected_text(m.nev)
                                .width(170.0)
                                .show_ui(ui, |ui| {
                                    for (i, m) in modellek::MODELLEK.iter().enumerate() {
                                        let jel = if modellek::letoltve(m) { "✔ " } else { "" };
                                        ui.selectable_value(
                                            &mut self.modell,
                                            i,
                                            format!("{jel}{} – {} ({} MB)", m.nev, m.leiras, m.meret_mb),
                                        );
                                    }
                                });
                            ui.label("Modell:");
                        });
                    });
                });

                let m = &modellek::MODELLEK[self.modell];
                if !modellek::letoltve(m) && !dolgozik {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "A(z) „{}” modell még nincs letöltve (kb. {} MB). Az első átíráskor magától letölti, vagy töltsd le most:",
                                m.nev, m.meret_mb
                            ))
                            .weak(),
                        );
                        if ui.button("Letöltés").clicked() {
                            self.inditas(&ctx, None);
                        }
                    });
                }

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
                                    ui.add_space(70.0);
                                }
                                ui.label(RichText::new("Húzz ide egy hang- vagy videófájlt").size(18.0));
                                ui.label(RichText::new("mp3, m4a, wav, flac, ogg, mp4, mov…").weak());
                                ui.add_space(6.0);
                                if ui.button(RichText::new("Fájl kiválasztása…").size(15.0)).clicked() {
                                    self.fajl_valasztas(&ctx);
                                }
                                if szegmensek.is_empty() {
                                    ui.add_space(70.0);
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
                            Munka::Betoltes => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Hang betöltése…");
                                });
                            }
                            Munka::Atiras { szazalek } => {
                                let nev = fajl.as_ref().and_then(|f| f.file_name()).and_then(|s| s.to_str()).unwrap_or("");
                                ui.label(format!("Átírás: {nev} ({})", motor::rovid_ido(hossz_ms)));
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
                    ui.colored_label(Color32::from_rgb(230, 80, 70), h);
                }

                // ---- Eredmény ----
                if !szegmensek.is_empty() {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let nev = fajl.as_ref().and_then(|f| f.file_name()).and_then(|s| s.to_str()).unwrap_or("");
                        ui.label(RichText::new(nev).strong());
                        if let Some(mp) = idotartam {
                            let mod_ = match gpu {
                                Some(true) => ", grafikus gyorsítással",
                                Some(false) => ", processzoron",
                                None => "",
                            };
                            ui.label(RichText::new(format!("· {} hang, {:.0} mp alatt átírva{mod_}", motor::rovid_ido(hossz_ms), mp)).weak());
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_enabled_ui(!dolgozik, |ui| {
                            if ui.button("Másolás").clicked() {
                                let t = if self.idobelyegek { motor::idobelyeges_szoveg(&szegmensek) } else { motor::szovegkent(&szegmensek) };
                                ctx.copy_text(t);
                                self.uzenet = Some("A szöveg a vágólapra került.".into());
                            }
                            if ui.button("Mentés szövegként (.txt)").clicked() {
                                let t = if self.idobelyegek { motor::idobelyeges_szoveg(&szegmensek) } else { motor::szovegkent(&szegmensek) };
                                self.mentes("txt", t);
                            }
                            if ui.button("Mentés feliratként (.srt)").clicked() {
                                self.mentes("srt", motor::srt(&szegmensek));
                            }
                        });
                        ui.checkbox(&mut self.idobelyegek, "Időbélyegek");
                        if let Some(u) = &self.uzenet {
                            ui.label(RichText::new(u).color(Color32::from_rgb(70, 170, 100)));
                        }
                    });
                    ui.add_space(6.0);

                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .stick_to_bottom(dolgozik)
                        .show(ui, |ui| {
                            if self.idobelyegek {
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
    }
}

fn main() -> eframe::Result {
    motor::naplo_elnemitas();

    // Parancssori tesztmód (az automatikus ellenőrzéshez):
    //   hangatiro --teszt <modellfájl> <hangfájl> [nyelv]
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--teszt") && args.len() >= 4 {
        let nyelv = args.get(4).map(String::as_str).unwrap_or("auto").to_string();
        let hang = motor::hang_betoltes(Path::new(&args[3])).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        });
        eprintln!("Hang betöltve: {:.2} mp", hang.len() as f64 / motor::MINTAVETEL as f64);
        let nyelv: &'static str = Box::leak(nyelv.into_boxed_str());
        match motor::atiras(Path::new(&args[2]), &hang, nyelv, Arc::new(|_| {}), Arc::new(|_| {}), || {}, Arc::new(AtomicBool::new(false))) {
            Ok((sz, gpu)) if !sz.is_empty() => {
                eprintln!("Átírva {}.", if gpu { "a grafikus egységen (Metal)" } else { "a processzoron" });
                print!("{}", motor::idobelyeges_szoveg(&sz));
                std::process::exit(0)
            }
            Ok(_) => {
                eprintln!("Üres átirat.");
                std::process::exit(3)
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(4)
            }
        }
    }

    let opciok = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Hangátíró")
            .with_inner_size([780.0, 640.0])
            .with_min_inner_size([560.0, 420.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("Hangátíró", opciok, Box::new(|_cc| Ok(Box::new(Alkalmazas::new()))))
}
