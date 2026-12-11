# Hangátíró

Hang- és videófájlok átírása szöveggé Macen és Windowson, a Whisper beszédfelismerővel. Két módja van:

- **Helyben (a gépen)**: whisper.cpp, Macen az M1/M2/M3/M4 grafikus egységén, Windowson a
  videókártyán (Vulkan: NVIDIA, AMD, Intel), videókártya nélkül a processzoron. Nem kell internet
  (a modell első letöltése után), nincs előfizetés, és a felvételeid nem kerülnek fel sehova.
- **Groq (felhő)**: ugyanaz a Whisper modell a Groq szerverein, a saját API-kulcsoddal.
  Egy órás felvétel is pár másodperc alatt kész, és nagyon olcsó (van ingyenes keret is).

## Letöltés

**[Hangátíró letöltése (Apple Silicon Mac)](https://github.com/pettiee/hangatiro/releases/latest/download/Hangatiro-mac.zip)**

1. Töltsd le, majd dupla kattintással csomagold ki.
2. Húzd a **Hangátíró.app**-ot az **Alkalmazások** mappába.
3. Első indításkor a macOS figyelmeztet, hogy nem tudja ellenőrizni a fejlesztőt.
   Kattints a **Kész** gombra, majd a **Rendszerbeállítások → Adatvédelem és biztonság**
   oldalon görgess le, és kattints a **Megnyitás mindenképp** gombra. Ezt csak egyszer kell.

   Vagy a Terminálban:
   ```
   xattr -dr com.apple.quarantine /Applications/Hangátíró.app
   ```

**[Hangátíró letöltése (Windows 10/11, 64 bites)](https://github.com/pettiee/hangatiro/releases/latest/download/Hangatiro-windows.zip)**

1. Töltsd le, kattints rá jobb gombbal → **Összes kibontása…**
2. Indítsd el a **Hangatiro.exe**-t (a mappát bárhová áthelyezheted, telepíteni nem kell).
3. Első indításkor a Windows SmartScreen figyelmeztethet („A Windows megvédte a számítógépet”).
   Kattints a **További információ**, majd a **Futtatás mindenképp** gombra. Ezt csak egyszer kell.

A Windows-változathoz 2013 utáni (AVX2-t ismerő) Intel vagy AMD processzor kell.

## Használat

1. Válassz **modellt** és **nyelvet** a jobb felső sarokban.
2. Húzz egy hang- vagy videófájlt az ablakba, kattints a **Fájl(ok) kiválasztása…** gombra
   (mp3, m4a, aac, wav, flac, ogg, aiff, caf, mp4, mov, mkv…), vagy illessz be egy YouTube-linket.
   Több fájlt vagy egy egész mappát is ráhúzhatsz (lásd lent).
3. A szöveg menet közben jelenik meg. A végén:
   - **Másolás**: a vágólapra
   - **Mentés szövegként (.txt)**: folyó szöveg, vagy az **Időbélyegek** bekapcsolásával soronként időponttal
   - **Mentés feliratként (.srt)**: videólejátszókhoz és vágóprogramokhoz

### Saját szótár

A **Szótár** mezőbe írd be vesszővel elválasztva a gyakori neveket és szakszavakat
(pl. `Pettiee, Smart Day, Kovács Péter`). A beszédfelismerő ezeket részesíti előnyben, és
pontosan így írja le őket; a fordítás és az összefoglaló is ezt az írásmódot használja.
Helyi és Groq módban is működik. Kb. 600 karakternyi szót vesz figyelembe.

### Több fájl egyszerre

Húzz az ablakba több fájlt vagy egy egész mappát (almappákkal együtt), vagy használd a
**Fájl(ok) kiválasztása…** / **Mappa…** gombot. A program sorban átírja mindet, és az
átiratot **a fájlok mellé menti** (.txt és/vagy .srt, a ráhúzási terület alatti pipák szerint).
Meglévő fájlt nem ír felül: ha már van `felvetel.txt`, az új `felvetel (átirat).txt` lesz.
A lista mutatja az állapotot; a **Megnyitás** gombbal bármelyik átirat betölthető
(lejátszáshoz, fordításhoz, összefoglalóhoz), a **Finderben** (Windowson **Fájlkezelőben**) gomb megmutatja a fájlt.

### Összefoglaló és kérdezés

Az átirat felett három fül van: **Átirat**, **Összefoglaló**, **Kérdezés**.

- **Összefoglaló**: rövid összefoglaló, kulcspontok, döntések és teendők (felelőssel,
  határidővel, ha elhangzott). Minden pont mellett ott az időpont: rákattintva a lejátszó
  onnan indul. Másolható, és elmenthető Markdown-fájlként (.md).
- **Kérdezés**: kérdezz az átiratról („Mit mondott a határidőről?”, „Ki mit vállalt?”).
  A válasz mellett látszik, hol hangzott el, és oda lehet ugrani.
- Mindkettő a Groq nyelvi modelljét használja (ugyanaz az API-kulcs), helyi átírás után is.
  A Groq ingyenes keretének percenkénti korlátja miatt a hosszú átiratot részletekben
  foglalja össze, kérdésnél pedig csak a kérdéshez illő részeket küldi el.

Az **Átirat** fülön az időbélyegekre kattintva is onnan indul a lejátszás.

### Feliratszabványos tördelés

Bekapcsolva (alapból be van kapcsolva) a feliratban legfeljebb 2 sor × 42 karakter áll,
ahogy a profi feliratoknál szokás; a túl hosszú mondatokat a program több feliratra bontja
(lehetőleg mondat- vagy tagmondathatáron), az időt a szöveg hossza szerint osztva el.
Az .srt mentésre és a lejátszóra vonatkozik, a .txt-re nem.

### YouTube-videók

Másold be a videó linkjét a **„vagy illessz be egy YouTube-linket”** mezőbe, és nyomd meg az
**Átírás** gombot (vagy az Entert). A program letölti a videó hangját, és átírja.
Ehhez a [yt-dlp](https://github.com/yt-dlp/yt-dlp) ingyenes letöltőt használja, amit első
alkalommal magától letölt (kb. 35 MB), és ha a YouTube változik, magától frissít.
Privát, korhatáros és élő videókat nem tud letölteni.

### Fordítás

Az átirat alatt válaszd ki a **célnyelvet**, és kattints a **Fordítás** gombra. A program
mondatonként fordít, ezért **minden időbélyeg megmarad**: a lefordított szöveg ugyanott
jelenik meg a feliratban, mint az eredeti.

- **Mutat: Eredeti / (nyelv) / Mindkettő**: a „Mindkettő” kétnyelvű feliratot ad (eredeti fent, fordítás alatta).
- A másolás, a .txt és .srt mentés és a **Lejátszás felirattal** mindig a kiválasztott nézetet használja.
- A fordítást a Groq nyelvi modellje végzi, ugyanazzal az API-kulccsal, ezért **helyi átírás
  után is működik**, ha a kulcs meg van adva (Feldolgozás → Groq, a kulcs beírása után
  visszaválthatsz helyire). A szöveg ilyenkor feltöltődik a Groqhoz.

### Folyamatos diktálás bármelyik programba

A **🎙 Diktálás** gombbal vagy a gyorsbillentyűvel (Windowson **Ctrl + Alt + D**, Macen
**⌃⌥D**, vagyis Control + Option + D) bekapcsolod, és onnantól csak beszélsz: a program
**beszéd közben, szünet nélkül is** folyamatosan beírja a szöveget oda, ahol a kurzor áll
(Word, e-mail, chat, bármi). Ugyanazzal a gyorsbillentyűvel kapcsolod ki; be- és kikapcsoláskor rövid
hangjelzést ad.

- A teljes diktált szöveg a főablakban is látszik (a még bizonytalan vége szürkén), onnan
  **📋 másolható** és **💾 menthető** txt-be. A „Beírás a programba” kikapcsolásával csak az
  ablakban jelenik meg, sehova nem ír be.
- Működés: a program kb. másodpercenként újra átírja az eddig elhangzott részt, és amit két
  egymás utáni átírás ugyanúgy hozott, azt véglegesnek veszi és beírja; a szünetnél (hosszú
  mondatnál egy levegővételnél) lezárja az adagot.
- A fenti beállításokkal ír át: a gépen (a modell betöltve marad, így mondatonként gyors)
  vagy a Groqnál, a megadott nyelven és szótárral.
- A csendet, köhintést, kattanást nem írja be, és a Whisper csendben „kitalált” mondatait
  (pl. „Köszönöm a figyelmet”) is kiszűri.
- Macen első alkalommal engedélyezni kell a mikrofont és a **Kisegítő lehetőségeket**
  (Rendszerbeállítások → Adatvédelem és biztonság), mert a program ezzel írja be a szöveget.
  Egy-egy új változat letöltése után ezt újra kérheti.
- Rendszergazdaként futó programokba (pl. emelt szintű parancssor) Windowson nem tud írni.

### Lejátszás felirattal

Az átírás után (vagy akár közben) a **▶ Lejátszás felirattal** gomb megnyitja a videót a
böngésződben, és az átirat feliratként jelenik meg rajta, a lejátszással együtt haladva.
Alatta látszik a teljes átirat: bármelyik mondatra kattintva oda ugrik a videó.

- YouTube-videónál a YouTube saját lejátszója szól, a felirat a program sajátja (a YouTube
  saját feliratát a lejátszó kikapcsolja, hogy ne legyen kettő).
- **Szókiemelés**: a feliratban az éppen elhangzó szó sárga kiemelést kap (karaoke-szerűen).
  A gépen futó és a Groqos átírásnál is működik, a lefordított feliratnál nem. Kikapcsolható.
- Saját fájlnál (mp4, mov, m4a, mp3, wav…) a böngésző játssza le, ugrálható.
- A **Teljes képernyő felirattal** gombbal teljes képernyőn is látszik a felirat.
  (A lejátszók saját teljes képernyős gombja eltakarná.)
- A felirat mérete az **A−/A+** gombokkal állítható, a program megjegyzi.
- A lejátszó oldal csak ezen a gépen érhető el, és csak amíg a Hangátíró fut.

### Groq mód

1. Igényelj ingyenes kulcsot: [console.groq.com/keys](https://console.groq.com/keys) (Create API Key).
2. A programban válaszd: **Feldolgozás → Groq (felhő)**, és másold be a kulcsot (`gsk_…`).
3. Modell: **Legpontosabb (large-v3)** vagy **Gyors (large-v3-turbo)**, ami olcsóbb.

A hosszú felvételeket a program kb. 10 perces darabokra vágja (csendes pontokon), így a
Groq fájlméret-korlátja nem gond. A kulcs csak a gépeden, a beállítások fájlban van
(Macen `~/Library/Application Support/Hangatiro/beallitasok.json`, csak te olvashatod;
Windowson `%APPDATA%\Hangatiro\beallitasok.json`).
Groq módban a hang feltöltődik a Groq szervereire. Bizalmas felvételhez használd a helyi módot.
Az aktuális árakat lásd: [groq.com/pricing](https://groq.com/pricing).

### Helyi modellek

Az első használatkor a program letölti a választott modellt (egyszer, utána a gépen marad).

| Modell | Méret | Mire jó |
|---|---|---|
| Gyors | 148 MB | rövid, tiszta angol felvételekhez |
| Közepes | 488 MB | jó egyensúly |
| **Pontos (ajánlott)** | 574 MB | large-v3-turbo, tömörített: magyarul is pontos, és gyors |
| Pontos, teljes | 1,6 GB | large-v3-turbo tömörítés nélkül (mint a Groq „Gyors” modellje) |
| Legpontosabb, tömörített | 1,1 GB | large-v3, a legjobb modell tömörítve; lassabb, 8 GB memóriás Machez |
| Legpontosabb | 3,1 GB | large-v3 teljes méretben (mint a Groq „Legpontosabb” modellje); a leglassabb, 16 GB memória ajánlott |

A modellek helye Macen `~/Library/Application Support/Hangatiro/modellek`, Windowson
`%APPDATA%\Hangatiro\modellek` (a Fájlkezelő címsorába beírva megnyílik). Ha helyet akarsz
felszabadítani, innen törölheted őket.

## Hogyan készül?

Minden feltöltés után a GitHub Actions egy Apple Silicon Macen és egy Windows-gépen
lefordítja a programot, egy-egy próbafelvétellel (a Mac, illetve a Windows beépített
felolvasójával) ellenőrzi, hogy az átírás működik, és ha mindkettő sikerült, a kész
Mac-es és Windows-os zipet közzéteszi a [Releases](https://github.com/pettiee/hangatiro/releases)
oldalon (`.github/workflows/forditas.yml`).

Saját Macen is lefordítható, ha telepítve van a Rust és a CMake:
```
sh app-keszites.sh
```

Windowson a Rust, a CMake, a Ninja, a Visual Studio C++ fordítója a hozzá tartozó Clanggel
(Build Tools, „C++ Clang tools”), az LLVM és a Vulkan SDK kell. A Visual Studio fejlesztői
parancssorában:
```
set GGML_NATIVE=OFF
set CC=clang-cl
set CXX=clang-cl
set CXXFLAGS=/EHsc
set CMAKE_GENERATOR=Ninja
cargo build --release
```
(az MSVC-vel fordított whisper.cpp a processzoron 10–18-szor lassabb, ezért kell a clang-cl).
(a `GGML_NATIVE=OFF` nélkül a program csak a fordítógép processzorán biztosan fut, másikon összeomolhat).
A kész program: `target\release\hangatiro.exe`.
