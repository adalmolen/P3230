# Philips P3230: a 1988 80286 PC as an application

This application recreates a Philips P3230 personal computer, complete with
colour monitor, system unit, LEDs, diskette drives and the sounds of the fan,
hard disk and diskette drives. You install your own MS-DOS 6.22 on it and run
real DOS programs and games.

It is a fully self-contained program written in Rust with the help of Claude.ai (Opus 5.5). There is no DOSBox,
ScummVM or any other emulator inside: the processor, BIOS, video card, sound
card and disks are all written from scratch.

## Video

https://www.youtube.com/embed/Ezau5h-Y6cU
## Ready to run

There is nothing to install or build.

* **macOS** (Apple Silicon and Intel, macOS 11 or newer): unzip
  `p3230-macos-universal.zip` and drag **Philips P3230** to Applications.
  The app is not registered with Apple, so the first time macOS will not
  simply open it. Right-click (or Control-click) the app, choose **Open**
  and then **Open** again. If that does not work, go to System Settings >
  Privacy & Security and click **Open Anyway**. After that it starts with a
  normal double-click.
* **Windows** (10 and 11, 64-bit): unzip `p3230-windows-x64.zip` and
  double-click `p3230.exe`. If Windows SmartScreen shows a warning, click
  **More info** and then **Run anyway**.
* **Linux** (x86_64 or ARM64, any distribution from about 2014 onwards):
  unpack `p3230-linux-x86_64.tar.gz` (or `-arm64`) and run `./p3230`. It
  works with X11 and Wayland. Sound uses ALSA (present on virtually every
  desktop, also with PulseAudio or PipeWire).

## What is emulated

| Component | Emulation |
|---|---|
| Processor | Intel 80286 at 10 MHz, real mode and protected mode |
| Memory | 1 MB: 640 KB conventional + 384 KB extended |
| Hard disk C: | 40 MB (977 cylinders, 5 heads, 17 sectors), file `hdd-c.img` |
| Diskette A: | 5¼" 1.2 MB (HD/DD) |
| Diskette B: | 3½" 1.44 MB (HD/DD) |
| Video | ATI EGA Wonder (EGA, 256 KB): text, CGA and EGA graphics modes |
| Sound | Sound Blaster Pro 2 (DSP 3.02, OPL3 FM music, mixer) at A220 I7 D1, plus the PC speaker |
| Mouse | Built-in mouse driver (INT 33h) and a Microsoft serial mouse on COM1 |
| Extra disk D: | A folder on your own computer, as a hard disk in DOS |
| Other | 8259 interrupts, 8254 timer, 8237 DMA, 8042 keyboard, CMOS clock, NEC 765 diskette controller |

The 80286 has been tested with the SingleStepTests suite (1.48 million
instruction tests); 99.5% of them match bit for bit, the rest are rare edge
cases of fault handling.

## That 1980s feeling

* Philips BIOS start-up screen with a memory test counting up to 1024 KB.
* The picture tube has scanlines, slightly curved glass with a reflection,
  an RGB mask pattern, and needs a moment to warm up. When switched off, the
  picture collapses to a line and a dot.
* Diskettes and the hard disk run at the speed of the time: you hear the
  head stepping, the motor spinning and the fan humming.
* LEDs for power, turbo, hard disk and both diskette drives.
* The keyboard has the same repeat delay as an AT keyboard.

## Controls

| What | How |
|---|---|
| Menu | **F12** (diskettes, turbo, CRT look, sound, volume, Ctrl+Alt+Del, reset, quit) |
| Insert or eject a diskette | Click a diskette drive: A: (5¼") is the lower one, B: (3½") the upper one |
| Power | Click the large button to the right of the upper drive |
| Turbo (as fast as your computer allows) | Click the left small button below the LEDs, or use the menu |
| Reset (cold boot) | Click the right small button below the LEDs |
| Warm boot | Ctrl+Alt+Del, or via the menu |
| Mouse | Move your mouse over the screen; left, right and middle buttons work |

You can resize the window; the proportions stay correct.

## The mouse

As soon as your mouse is over the monitor's screen, it is the P3230's mouse.
DOS programs can use it in two ways:

* **Without a driver**: the BIOS has a built-in mouse driver. Programs and
  games that look for a mouse (INT 33h) find it straight away; you do not
  need to load MOUSE.COM or MOUSE.SYS. Sierra SCI games (such as Space
  Quest III) use it when you choose a Microsoft compatible mouse in their
  setup.
* **Serial mouse on COM1**: for drivers that talk to the hardware
  themselves, such as MOUSE.COM, CTMOUSE or Windows 3.x (choose "Microsoft
  Serial Mouse" on COM1 there). If you load such a driver, it takes over
  from the built-in one.

## Where everything is

On first start the application creates a folder:

* Windows: `C:\Users\<name>\P3230`
* macOS: `/Users/<name>/P3230`
* Linux: `/home/<name>/P3230`

It contains:

* `p3230.toml`: the settings (see below).
* `hdd-c.img`: hard disk C: (40 MB). Created empty.
* `HOST`: this folder is hard disk **D:** in DOS. Put programs, games or
  files here to use them in DOS.
* `floppies`: the default folder for diskette images.

To use a different folder, set the environment variable `P3230_HOME`.

## Installing MS-DOS 6.22

MS-DOS 6.22 is Microsoft software and is therefore not included. You need
your own installation diskettes as image files (`.img`, `.ima` or `.vfd`,
usually three 1.44 MB diskettes).

1. Put the images in the `floppies` folder.
2. Start the application, click drive A: and choose **Disk 1**.
   (A: is a 5¼" drive, but it also accepts a 1.44 MB image, so you can boot
   from it.)
3. Click the reset button (the right small button below the LEDs). The PC
   boots from the diskette and Setup starts.
4. In Setup, choose to allocate the free disk space. Setup creates C:,
   restarts and formats C:.
5. When Setup asks for the next diskette: click drive A: (eject), click
   again and choose the next diskette. Then press Enter.
6. When Setup is finished: eject the diskette and click the reset button.
   The PC now boots from C:.

As long as C: has not been partitioned, the host folder D: stays hidden.
That way Setup cannot mistake the host folder for drive C:. After
partitioning, D: appears automatically.

After installation, add this line to `C:\AUTOEXEC.BAT` so games can find the
Sound Blaster:

```
SET BLASTER=A220 I7 D1 T4
```

## The host folder D:

* Everything in the `HOST` folder appears in DOS on D:, with short 8.3
  names (`My document.txt`, for example, becomes `MYDOCU~1.TXT`).
* What DOS writes to D: is written back to the folder on your computer: new
  and changed files, new folders and deletions. This happens as soon as DOS
  has not written to D: for one second, via the menu ("Write host folder
  (D:) now") and when quitting.
* A file on your computer is only deleted if DOS deletes it and it has not
  been changed on your computer since the start.
* Files you put in `HOST` on your computer while the P3230 is running show
  up after a cold boot (reset button, or off and on) of the P3230.
* D: is as large as its contents plus 64 MB of free space (at most 504 MB).
* To make D: read-only, set `host_write_back = false`.

## Settings (`p3230.toml`)

| Setting | Meaning | Default |
|---|---|---|
| `hdd` | image for C: | `hdd-c.img` |
| `floppy_a`, `floppy_b` | diskette at start-up | empty |
| `host_dir` | folder for D: (empty = no D:) | `HOST` |
| `host_write_back` | write changes on D: back | `true` |
| `authentic_disk_speed` | disks as fast as in 1988 | `true` |
| `drive_sounds` | fan and drive sounds | `true` |
| `volume` | volume 0.0 to 1.0 | `0.8` |
| `crt_effect` | scanlines and glass effect | `true` |
| `window_scale` | 2.0 = window twice as large | `1.0` |
| `floppy_dir` | start folder for diskettes | `floppies` |

Paths are relative to the P3230 folder unless they are absolute.

## Starting from the command line

```
p3230                         normal start
p3230 game.img                with game.img in drive A:
p3230 --floppy-b disk.img     diskette in B:
p3230 --host-dir ~/dosgames   different folder as D:
p3230 --no-host               without D:
p3230 --help                  all options
```

## Building it yourself (not needed)

You need Rust (https://rustup.rs). Then:

```
cargo build --release
```

The program is then in `target/release/p3230` (Windows:
`target\release\p3230.exe`).

* **Windows**: installing Rust with rustup is enough (choose the default
  MSVC toolchain with the Visual Studio Build Tools).
* **macOS**: first install the Xcode command line tools
  (`xcode-select --install`).
* **Linux** (Debian/Ubuntu):
  `sudo apt install build-essential pkg-config libasound2-dev libx11-dev libxkbcommon-dev libwayland-dev`

Building without window and sound (for tests):
`cargo build --release --no-default-features`.

`.github/workflows/build.yml` contains a GitHub Actions workflow that builds
the program for all three systems.

## Known limitations

* The keyboard follows the US layout, just like MS-DOS without `KEYB`.
  Other layouts via `KEYB` in DOS have not been tested yet.
* Tested with MS-DOS 6.22 (installation, Sierra AGI games such as Leisure
  Suit Larry 1 and Space Quest 2), MS-DOS 4.0 (Microsoft's released source
  code), FreeDOS, FDISK from DOS 3.3, and reading and writing on C: and D:.

## Contributing & Open Source

* This project is open source, and community contributions are very welcome! Whether you want to fix a bug in the hardware emulation, improve performance, or expand the documentation, your help is appreciated.
* Found a bug or have an idea? Open an Issue on GitHub to report it or start a discussion.
* Want to contribute code? Please read our Contributing Guidelines first. All changes must be submitted via a Pull Request targeting the main branch.

## Licenses

* This emulator: Licensed under the GNU General Public License v3.0 (GPL-3.0) — see the LICENSE file for details.
* Video card fonts: Sourced from SeaBIOS (vgasrc/vgafonts.c, LGPL), originally based on the fntcol16 collection by Joseph Gil.
* Trademarks: Philips and P3230 are trademarks of Koninklijke Philips N.V. This is an independent, non-commercial hobby project and is not affiliated with or endorsed by Philips.
