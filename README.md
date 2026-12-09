# Hangátíró

Hang- és videófájlok átírása szöveggé Macen, a Whisper beszédfelismerővel (whisper.cpp).
Minden a gépeden fut: nem kell internet (a modell első letöltése után), nincs előfizetés,
és a felvételeid nem kerülnek fel sehova. Az M1/M2/M3/M4 grafikus egységét használja, ezért gyors.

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

## Használat

1. Válassz **modellt** és **nyelvet** a jobb felső sarokban.
2. Húzz egy hang- vagy videófájlt az ablakba, vagy kattints a **Fájl kiválasztása…** gombra.
   (mp3, m4a, aac, wav, flac, ogg, aiff, caf, mp4, mov, mkv…)
3. A szöveg menet közben jelenik meg. A végén:
   - **Másolás**: a vágólapra
   - **Mentés szövegként (.txt)**: folyó szöveg, vagy az **Időbélyegek** bekapcsolásával soronként időponttal
   - **Mentés feliratként (.srt)**: videólejátszókhoz és vágóprogramokhoz

### Modellek

Az első használatkor a program letölti a választott modellt (egyszer, utána a gépen marad).

| Modell | Méret | Mire jó |
|---|---|---|
| Gyors | 148 MB | rövid, tiszta angol felvételekhez |
| Közepes | 488 MB | jó egyensúly |
| **Pontos (ajánlott)** | 574 MB | magyarul is pontos, és gyors |
| Legpontosabb | 1,6 GB | a legjobb minőség, kicsit lassabb |

A modellek helye: `~/Library/Application Support/Hangatiro/modellek`. Ha helyet akarsz
felszabadítani, innen törölheted őket.

## Hogyan készül?

Minden feltöltés után a GitHub Actions egy Apple Silicon Macen lefordítja a programot,
egy próbafelvétellel ellenőrzi, hogy az átírás működik, és a kész appot közzéteszi a
[Releases](https://github.com/pettiee/hangatiro/releases) oldalon
(`.github/workflows/mac-forditas.yml`).

Saját gépen is lefordítható, ha telepítve van a Rust és a CMake:
```
sh app-keszites.sh
```
