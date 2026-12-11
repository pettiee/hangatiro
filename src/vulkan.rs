//! Windowson a beszédfelismerés a videókártyán fut, Vulkannal (NVIDIA, AMD, Intel).
//!
//! A Vulkan-betöltőt (vulkan-1.dll) a videókártya illesztőprogramja telepíti. A program
//! késleltetve tölti be (lásd build.rs), így akkor is elindul, ha nincs a gépen. Ilyenkor
//! a beépített példányt teszi a program mappájába (%APPDATA%\Hangatiro), mert a
//! whisper.cpp indításkor mindenképp megnézi, van-e Vulkan; videókártya nélkül a
//! betöltő egyszerűen nem talál eszközt, és az átírás a processzoron fut.

use std::ffi::{CStr, c_void};
use std::os::windows::ffi::OsStrExt;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(nev: *const u16) -> *mut c_void;
}

fn betoltes(nev: &std::ffi::OsStr) -> bool {
    let szeles: Vec<u16> = nev.encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: nullával lezárt UTF-16 szöveg
    !unsafe { LoadLibraryW(szeles.as_ptr()) }.is_null()
}

#[cfg(vulkan_beagyazva)]
const BEAGYAZOTT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/vulkan-1.dll"));

/// A program legelején kell hívni, minden whisper-hívás előtt.
pub fn elokeszites() {
    if betoltes("vulkan-1.dll".as_ref()) {
        return;
    }
    #[cfg(vulkan_beagyazva)]
    {
        let mappa = crate::modellek::program_mappa();
        let fajl = mappa.join("vulkan-1.dll");
        let rendben = std::fs::metadata(&fajl).is_ok_and(|m| m.len() == BEAGYAZOTT.len() as u64);
        if !rendben {
            let _ = std::fs::create_dir_all(&mappa);
            let ideiglenes = mappa.join("vulkan-1.dll.uj");
            if std::fs::write(&ideiglenes, BEAGYAZOTT).is_ok() {
                let _ = std::fs::rename(&ideiglenes, &fajl);
            }
        }
        if betoltes(fajl.as_os_str()) {
            return;
        }
    }
    eprintln!("A Vulkan nem tölthető be; a beszédfelismerés nem fog működni.");
}

/// Az első különálló videókártya sorszáma (a whisper.cpp számozása szerint) és neve.
/// A processzorba épített grafikus vezérlőt (pl. a Ryzenekben) kihagyjuk: azon
/// a processzor általában gyorsabb, és a whisper.cpp magától azt is választhatná.
pub fn videokartya() -> Option<(i32, String)> {
    use whisper_rs::whisper_rs_sys as sys;
    let mut sorszam = 0;
    // SAFETY: a ggml eszközlistája a program futása alatt állandó
    unsafe {
        for i in 0..sys::ggml_backend_dev_count() {
            let d = sys::ggml_backend_dev_get(i);
            if d.is_null() {
                continue;
            }
            let fajta = sys::ggml_backend_dev_type(d);
            if fajta == sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU {
                let leiras = sys::ggml_backend_dev_description(d);
                let nev = if leiras.is_null() { "videókártya".into() } else { CStr::from_ptr(leiras).to_string_lossy().into_owned() };
                return Some((sorszam, nev));
            }
            if fajta == sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU {
                sorszam += 1;
            }
        }
    }
    None
}
