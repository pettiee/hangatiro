//! Windowson az .exe-be beépíti az ikont (assets/ikon.ico, az assets/ikon.png-ből
//! készült) és a program adatait (név, leírás, változat). Macen és máshol nem csinál semmit.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/ikon.ico");

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/ikon.ico")
            .set("ProductName", "Hangátíró")
            .set("FileDescription", "Hangátíró – hangfájlok átírása szöveggé")
            .set("LegalCopyright", "pettiee");
        if let Err(e) = res.compile() {
            println!("cargo:warning=Az ikon beépítése nem sikerült: {e}");
        }
    }
}
