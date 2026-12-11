//! Windowson az .exe-be beépíti az ikont (assets/ikon.ico, az assets/ikon.png-ből
//! készült) és a program adatait (név, leírás, változat), és késleltetve tölti be a Vulkant.
//! Macen és máshol nem csinál semmit.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/ikon.ico");
    println!("cargo:rustc-check-cfg=cfg(vulkan_beagyazva)");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // A Vulkan-betöltőt (vulkan-1.dll) csak első használatkor tölti be a program,
        // így videókártya-illesztőprogram nélkül is elindul (lásd src/vulkan.rs).
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:vulkan-1.dll");
        println!("cargo:rustc-link-lib=delayimp");
        // A HANGATIRO_VULKAN_DLL-ben megadott vulkan-1.dll bekerül az .exe-be, tartaléknak.
        println!("cargo:rerun-if-env-changed=HANGATIRO_VULKAN_DLL");
        if let Some(dll) = std::env::var_os("HANGATIRO_VULKAN_DLL") {
            let cel = std::path::Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("vulkan-1.dll");
            std::fs::copy(&dll, &cel).expect("a HANGATIRO_VULKAN_DLL fájl nem másolható");
            println!("cargo:rustc-cfg=vulkan_beagyazva");
        }
    }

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
