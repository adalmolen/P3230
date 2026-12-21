# Philips P3230: een 80286-pc uit 1988 als programma

Dit programma bootst een Philips P3230 personal computer na, compleet met
kleurenmonitor, systeemkast, LEDs, diskettestations en de geluiden van
ventilator, harde schijf en diskettedrives. Je installeert er je eigen
MS-DOS 6.22 op en draait er echte DOS-programma's en spellen mee.

Het is een volledig zelfstandig programma in Rust. Er zit geen DOSBox,
ScummVM of andere emulator in: processor, BIOS, videokaart, geluidskaart en
schijven zijn allemaal zelf geschreven.

## Kant-en-klaar starten

Je hoeft niets te installeren of te bouwen.

* **macOS** (Apple Silicon en Intel, macOS 11 of nieuwer): pak
  `p3230-macos-universal.zip` uit en sleep **Philips P3230** naar
  Programma's. De app is niet bij Apple geregistreerd, dus de eerste keer
  opent macOS hem niet zomaar. Klik dan met de rechtermuisknop (of Control-klik)
  op de app, kies **Open** en daarna nog eens **Open**. Lukt dat niet, ga dan
  naar Systeeminstellingen > Privacy en beveiliging en klik op
  **Open toch**. Daarna start hij gewoon met een dubbelklik.
* **Windows** (10 en 11, 64-bit): pak `p3230-windows-x64.zip` uit en
  dubbelklik op `p3230.exe`. Toont Windows SmartScreen een melding, klik dan
  op **Meer informatie** en daarna op **Toch uitvoeren**.
* **Linux** (x86_64 of ARM64, elke distributie vanaf ongeveer 2014): pak
  `p3230-linux-x86_64.tar.gz` (of `-arm64`) uit en start `./p3230`. Het
  programma werkt met X11 en Wayland. Voor geluid gebruikt het ALSA (op
  vrijwel elke desktop al aanwezig, ook met PulseAudio of PipeWire).

## Wat er wordt nagebootst

| Onderdeel | Emulatie |
|---|---|
| Processor | Intel 80286 op 10 MHz, real mode en protected mode |
| Geheugen | 1 MB: 640 KB conventioneel + 384 KB extended |
| Harde schijf C: | 40 MB (977 cilinders, 5 koppen, 17 sectoren), bestand `hdd-c.img` |
| Diskette A: | 5¼" 1.2 MB (HD/DD) |
| Diskette B: | 3½" 1.44 MB (HD/DD) |
| Video | ATI EGA Wonder (EGA, 256 KB): tekst, CGA- en EGA-grafische modes |
| Geluid | Sound Blaster Pro 2 (DSP 3.02, OPL3 FM-muziek, mixer) op A220 I7 D1, plus de pc-speaker |
| Muis | Ingebouwd muisstuurprogramma (INT 33h) en een Microsoft seriële muis op COM1 |
| Extra schijf D: | Een map op je eigen computer, als harde schijf in DOS |
| Overig | 8259 interrupts, 8254 timer, 8237 DMA, 8042 toetsenbord, CMOS-klok, NEC 765 diskettecontroller |

De 80286 is getest met de SingleStepTests-verzameling (1,48 miljoen
instructietests); 99,5% daarvan klopt tot op de bit, de rest zijn zeldzame
randgevallen van foutafhandeling.

## Jaren-80 gevoel

* Opstartscherm van de Philips BIOS met geheugentest die optelt tot 1024 KB.
* De beeldbuis heeft scanlines, een licht gebold glas met reflectie, een
  RGB-maskerpatroon en moet even opwarmen. Bij uitzetten krimpt het beeld tot
  een streep en een stip.
* Diskettes en de harde schijf werken op de snelheid van toen: je hoort de
  kop stappen, de motor draaien en de ventilator zoemen.
* LEDs voor aan/uit, turbo, harde schijf en beide diskettestations.
* Het toetsenbord heeft dezelfde herhaalvertraging als een AT-toetsenbord.

## Bediening

| Wat | Hoe |
|---|---|
| Menu | **F12** (diskettes, turbo, CRT-beeld, geluid, volume, Ctrl+Alt+Del, reset, afsluiten) |
| Diskette kiezen of uitwerpen | Klik op een diskettestation: onder zit A: (5¼"), boven B: (3½") |
| Aan/uit | Klik op de grote knop rechts naast het bovenste station |
| Turbo (zo snel als je computer kan) | Klik op het linker knopje onder de LEDs, of gebruik het menu |
| Reset (koude start) | Klik op het rechter knopje onder de LEDs |
| Warme start | Ctrl+Alt+Del, of via het menu |
| Muis | Beweeg je muis over het beeldscherm; links, rechts en middelste knop werken |

Het venster kun je groter maken; de verhoudingen blijven kloppen.

## De muis

Zodra je muis boven het beeldscherm van de monitor staat, is het de muis van
de P3230. Er zijn twee manieren waarop DOS-programma's hem kunnen gebruiken:

* **Zonder stuurprogramma**: de BIOS heeft een ingebouwd muisstuurprogramma.
  Programma's en spellen die een muis zoeken (INT 33h) vinden hem meteen; je
  hoeft geen MOUSE.COM te laden.
* **Seriële muis op COM1**: voor stuurprogramma's die zelf de hardware
  aanspreken, zoals MOUSE.COM, CTMOUSE of Windows 3.x (kies daar "Microsoft
  Serial Mouse" op COM1). Laad je zo'n stuurprogramma, dan neemt dat het
  over van het ingebouwde.

## Waar alles staat

Bij de eerste start maakt het programma een map aan:

* Windows: `C:\Users\<naam>\P3230`
* macOS: `/Users/<naam>/P3230`
* Linux: `/home/<naam>/P3230`

Daarin staan:

* `p3230.toml`: de instellingen (zie hieronder).
* `hdd-c.img`: de harde schijf C: (40 MB). Wordt leeg aangemaakt.
* `HOST`: deze map is in DOS harde schijf **D:**. Zet hier programma's,
  spellen of bestanden in om ze in DOS te gebruiken.
* `floppies`: de standaardmap voor diskette-images.

Wil je een andere map gebruiken, zet dan de omgevingsvariabele `P3230_HOME`.

## MS-DOS 6.22 installeren

MS-DOS 6.22 is software van Microsoft en zit daarom niet in dit programma.
Je hebt je eigen installatiediskettes nodig als image-bestanden (`.img`,
`.ima` of `.vfd`, meestal drie diskettes van 1.44 MB).

1. Zet de images in de map `floppies`.
2. Start het programma, klik op station A: en kies **Disk 1**.
   (A: is een 5¼"-station, maar neemt ook een 1.44 MB-image aan, zodat je
   ervan kunt opstarten.)
3. Klik op de resetknop (het rechter knopje onder de LEDs). De pc start op van de diskette en Setup begint.
4. Kies in Setup voor het indelen van de vrije schijfruimte. Setup maakt C:
   aan, start opnieuw op en formatteert C:.
5. Vraagt Setup om de volgende diskette: klik op station A: (uitwerpen),
   klik nog een keer en kies de volgende diskette. Druk dan op Enter.
6. Als Setup klaar is: werp de diskette uit en klik op de resetknop. De pc start
   nu op van C:.

Zolang C: nog niet is ingedeeld, blijft de host-map D: verborgen. Zo kan Setup
de host-map niet aanzien voor schijf C:. Na het indelen verschijnt D: vanzelf.

Voeg na de installatie deze regel toe aan `C:\AUTOEXEC.BAT`, zodat spellen
de Sound Blaster vinden:

```
SET BLASTER=A220 I7 D1 T4
```

## De host-map D:

* Alles in de map `HOST` staat in DOS op D:, met korte 8.3-namen
  (`Mijn document.txt` wordt bijvoorbeeld `MIJNDO~1.TXT`).
* Wat DOS op D: schrijft, wordt teruggeschreven naar de map op je computer:
  nieuwe en gewijzigde bestanden, nieuwe mappen en verwijderingen. Dat gebeurt
  zodra DOS een seconde niets naar D: schrijft, via het menu ("Host-map nu
  wegschrijven") en bij afsluiten.
* Een bestand op je computer wordt alleen verwijderd als DOS het verwijdert
  en het sinds de start niet op je computer is gewijzigd.
* Bestanden die je op je computer in `HOST` zet terwijl de P3230 aanstaat,
  zie je na een koude start (resetknop of uit en aan) van de P3230.
* D: is even groot als de inhoud plus 64 MB vrije ruimte (maximaal 504 MB).
* Wil je D: alleen-lezen, zet dan `host_write_back = false`.

## Instellingen (`p3230.toml`)

| Instelling | Betekenis | Standaard |
|---|---|---|
| `hdd` | image van C: | `hdd-c.img` |
| `floppy_a`, `floppy_b` | diskette bij het opstarten | leeg |
| `host_dir` | map voor D: (leeg = geen D:) | `HOST` |
| `host_write_back` | wijzigingen op D: terugschrijven | `true` |
| `authentic_disk_speed` | schijven zo snel als in 1988 | `true` |
| `drive_sounds` | geluid van ventilator en drives | `true` |
| `volume` | volume 0.0 tot 1.0 | `0.8` |
| `crt_effect` | scanlines en glaseffect | `true` |
| `window_scale` | 2.0 = venster twee keer zo groot | `1.0` |
| `floppy_dir` | startmap voor diskettes | `floppies` |

Paden zijn relatief ten opzichte van de P3230-map, tenzij ze volledig zijn.

## Opstarten vanaf de opdrachtregel

```
p3230                         normaal starten
p3230 spel.img                met spel.img in station A:
p3230 --floppy-b disk.img     diskette in B:
p3230 --host-dir ~/dosspul    andere map als D:
p3230 --no-host               zonder D:
p3230 --help                  alle opties
```

## Zelf bouwen (niet nodig)

Je hebt Rust nodig (https://rustup.rs). Daarna:

```
cargo build --release
```

Het programma staat dan in `target/release/p3230` (Windows:
`target\release\p3230.exe`).

* **Windows**: Rust installeren met rustup is genoeg (kies de standaard
  MSVC-toolchain met de Visual Studio Build Tools).
* **macOS**: installeer eerst de Xcode command line tools
  (`xcode-select --install`).
* **Linux** (Debian/Ubuntu):
  `sudo apt install build-essential pkg-config libasound2-dev libx11-dev libxkbcommon-dev libwayland-dev`

Zonder venster en geluid bouwen (voor tests):
`cargo build --release --no-default-features`.

In `.github/workflows/build.yml` staat een GitHub Actions-workflow die het
programma voor alle drie de systemen bouwt.

## Bekende beperkingen

* Het toetsenbord volgt de Amerikaanse indeling, net als MS-DOS zonder
  `KEYB`. `KEYB NL` in DOS zou de Nederlandse indeling moeten geven, maar dat
  is nog niet getest.
* MS-DOS 6.22 zelf kon niet worden getest, omdat het niet vrij beschikbaar
  is. Getest zijn MS-DOS 4.0 (vrijgegeven broncode van Microsoft), FreeDOS,
  FDISK van DOS 3.3, en lezen en schrijven op C: en D:.

## Licenties

* Deze emulator: MIT.
* De lettertypen van de videokaart komen uit SeaBIOS (`vgasrc/vgafonts.c`,
  LGPL), oorspronkelijk uit de fntcol16-verzameling van Joseph Gil.
* Philips en P3230 zijn merknamen van Koninklijke Philips N.V.; dit is een
  hobbyproject zonder banden met Philips.
