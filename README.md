<div align="center">

# ⚡ Better Arduino IDE

**L'IDE Arduino riscritto da zero in Rust: nativo, leggero, istantaneo.**

Si apre in un decimo di secondo, compila in parallelo su tutti i core
e non ricompila mai quello che non è cambiato.

[![CI](https://github.com/matthias-peterlini/Better-ArduinoIDE/actions/workflows/ci.yml/badge.svg)](https://github.com/matthias-peterlini/Better-ArduinoIDE/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-2024-orange?logo=rust)
![Platforms](https://img.shields.io/badge/Linux%20·%20Windows%20·%20macOS-supported-008184)

<img src="docs/screenshot-light.png" alt="Better Arduino IDE — editor e output di compilazione" width="860">

</div>

---

## Perché

L'Arduino IDE 2 è un'applicazione Electron (Chromium + Node.js) che a sua volta
pilota `arduino-cli` scritto in Go. Funziona, ma è pesante: avvio lento, molta
RAM, e ogni *Verify* rifà lavoro che potrebbe essere evitato.

**Better Arduino IDE** è un unico eseguibile nativo in Rust che fa tutto da sé:
interfaccia, parsing delle piattaforme, preprocessing degli sketch, generazione
dei prototipi, compilazione parallela, upload e monitor seriale. È compatibile
con le piattaforme e le librerie che hai già installato.

## Prestazioni

Misure reali su una sketch con 2 file `.ino` e 4 librerie (Wire, SPI, EEPROM e una
libreria utente) per Arduino Uno, macchina a 4 core:

| Operazione | Tempo |
|---|---:|
| Finestra visibile dall'avvio | **~0,1 s** |
| Primo build in assoluto (30 unità di compilazione, core incluso) | **~0,35 s** |
| Nuova sketch, core già in cache | **~0,14 s** |
| Verify dopo aver modificato una riga | **~0,13 s** |
| Verify senza modifiche | **~0,007 s** |
| Dimensione eseguibile (release, tutto incluso) | ~16 MB |

I binari prodotti sono identici per dimensione a quelli dell'IDE ufficiale
(es. *Blink* su Uno: 924 byte di Flash), perché vengono usate le stesse
ricette e gli stessi flag definiti dalla piattaforma.

### Da dove arriva la velocità

- **Compilazione parallela** — tutte le unità (sketch, librerie, core, variant)
  vanno in un'unica coda servita da un thread per core.
- **Build incrementale vera** — un oggetto viene riusato se sorgente *e*
  tutte le sue dipendenze (lette dai file `.d` di GCC) sono più vecchie.
  Il `.cpp` generato viene riscritto solo se il contenuto cambia, così gli
  mtime restano stabili.
- **Cache globale del core** — `core.a` viene compilato una sola volta per
  configurazione di scheda e condiviso fra *tutte* le sketch.
- **Niente link inutili** — se nessun oggetto è cambiato, link e `objcopy`
  vengono saltati.
- **Prototipi senza ctags** — lo scanner C++ scritto in Rust sostituisce il
  processo `ctags` esterno usato dal toolchain ufficiale.
- **Scoperta librerie statica** — gli `#include` vengono risolti leggendo i
  sorgenti, senza lanciare ripetutamente il preprocessore.
- **UI immediate-mode nativa** ([egui](https://github.com/emilk/egui)) con
  evidenziazione della sintassi in cache: nessun browser incorporato.

## Funzionalità

<img src="docs/screenshot-dark.png" alt="Serial Plotter e Serial Monitor in tema scuro" width="860" align="center">

**Editor**
- Evidenziazione sintassi C++/Arduino, numeri di riga, tab per ogni file della sketch
- Errori del compilatore evidenziati in linea; clic sull'errore → salta alla riga
- Trova / Sostituisci (con maiuscole/minuscole), Vai alla riga
- Commenta/decommenta, indenta/de-indenta, **Auto Format** (`clang-format` se
  presente, altrimenti formattatore integrato)
- Tema chiaro e scuro, zoom del font, tab nuove/rinomina/elimina

**Build e upload**
- Verify, Upload, Upload con programmatore, Burn Bootloader, Export binario compilato
- Legge `platform.txt`, `boards.txt`, `programmers.txt` (+ `.local.txt`),
  menu delle schede (CPU, clock, …), hook `recipe.hooks.*`, riferimenti
  `vendor:core`, tool per sistema operativo
- Reset 1200 bps e attesa della nuova porta per le schede USB native (Leonardo, Micro, Zero…)
- Riepilogo memoria Flash/RAM come nell'IDE ufficiale

**Schede, porte e librerie**
- Rilevamento nativo delle porte seriali con VID/PID; la scheda collegata viene
  riconosciuta e selezionata automaticamente
- Selettore scheda/porta con ricerca
- **Tutte le schede ufficiali Arduino già pronte**: al primo avvio l'IDE scarica e
  installa da solo, in background, tutte le piattaforme ufficiali (AVR per prima,
  così Uno/Nano/Mega sono pronte in pochi secondi)
- Boards Manager **nativo** (nessun `arduino-cli` necessario): indice dei
  pacchetti, download con verifica SHA-256, installazione/aggiornamento/rimozione,
  versioni dei tool fissate come nell'IDE ufficiale
- Library Manager (download tramite `arduino-cli`, se presente; le librerie
  installate vengono comunque rilevate in modo nativo)
- Menu *Includi libreria* ed esempi delle librerie installate

**Serial Monitor e Serial Plotter**
- Monitor con baud rate, fine riga, timestamp, autoscroll
- Plotter con più serie, etichette `nome:valore`, pausa, numero di punti configurabile
- La porta viene liberata automaticamente durante l'upload e riaperta dopo

**Esempi integrati** — Blink, Fade, Button, Debounce, BlinkWithoutDelay,
AnalogReadSerial, SerialEcho, ASCIITable, PlotterWaves e altri.

## Installazione

### Binari pronti

Scarica l'archivio per il tuo sistema dalla pagina
[**Releases**](https://github.com/matthias-peterlini/Better-ArduinoIDE/releases/latest):

| Sistema | File |
|---|---|
| Linux x86_64 | `better-arduino-ide-<versione>-linux-x86_64.tar.gz` |
| Windows x86_64 | `better-arduino-ide-<versione>-windows-x86_64.zip` |
| macOS Apple Silicon | `better-arduino-ide-<versione>-macos-arm64.tar.gz` |
| macOS Intel | `better-arduino-ide-<versione>-macos-x86_64.tar.gz` |

Estrai l'archivio e avvia `better-arduino-ide` (`better-arduino-ide.exe` su
Windows). È un singolo eseguibile, senza installazione. Ogni archivio ha il
suo file `.sha256` per verificarne l'integrità.

> Su macOS i binari non sono firmati: al primo avvio usa *clic destro → Apri*,
> oppure `xattr -d com.apple.quarantine better-arduino-ide`.

### Da sorgente

Serve [Rust](https://rustup.rs) stabile (edizione 2024).

```bash
git clone https://github.com/matthias-peterlini/Better-ArduinoIDE.git
cd Better-ArduinoIDE
cargo build --release
./target/release/better-arduino-ide
```

Su Linux non servono pacchetti `-dev` aggiuntivi per compilare.

### Toolchain e schede

Better Arduino IDE usa le piattaforme che trova in:

| Dove | Cosa |
|---|---|
| `~/.arduino15/packages/…` (Linux), `~/Library/Arduino15` (macOS), `%LOCALAPPDATA%\Arduino15` (Windows) | Piattaforme e tool installati dal Boards Manager o da `arduino-cli` |
| `~/Arduino/hardware/…` | Piattaforme nella sketchbook |
| `/usr/share/arduino/hardware/…` | Pacchetti di sistema (es. Debian/Ubuntu `arduino-core-avr`) |
| `~/Arduino/libraries`, librerie della piattaforma, `/usr/share/arduino/libraries` | Librerie |

**Non serve installare niente a mano.** Al primo avvio Better Arduino IDE
installa automaticamente tutte le schede ufficiali Arduino (AVR, megaAVR, SAM,
SAMD, Renesas UNO R4/Portenta C33, mbed Nano/Portenta/GIGA/Opta/RP2040, Zephyr,
ESP32 Nano, nRF52…): circa 0,9 GB di download e ~5,7 GB su disco. L'avanzamento
compare nella barra di stato (clic per aprire il Boards Manager) e si può
annullare in qualsiasi momento. L'installazione automatica si disattiva in
*Preferenze → Schede*; dal Boards Manager c'è anche il pulsante
**Installa tutte le schede Arduino**.

Lo stesso dal terminale:

```bash
better-arduino-ide core install --all-arduino   # tutte le schede ufficiali
better-arduino-ide core install arduino:avr     # solo AVR (~50 MB)
```

Le cartelle si possono spostare con le variabili `ARDUINO_DIRECTORIES_DATA` e
`ARDUINO_DIRECTORIES_USER` (le stesse di `arduino-cli`).

## Uso

### Scorciatoie

| Tasti | Azione |
|---|---|
| `Ctrl+R` | Verify / Compila |
| `Ctrl+U` | Upload |
| `Ctrl+Shift+U` | Upload con programmatore |
| `Ctrl+S` / `Ctrl+Shift+S` | Salva / Salva con nome |
| `Ctrl+N` / `Ctrl+O` | Nuova / Apri sketch |
| `Ctrl+F`, `F3`, `Shift+F3` | Trova, successivo, precedente |
| `Ctrl+L` | Vai alla riga |
| `Ctrl+T` | Auto Format |
| `Ctrl+/` | Commenta / decommenta |
| `Ctrl+]` / `Ctrl+[` | Indenta / de-indenta |
| `Ctrl+Shift+M` | Serial Monitor |
| `Ctrl+Shift+L` | Serial Plotter |
| `Ctrl+Shift+I` / `Ctrl+Shift+B` | Library / Boards Manager |
| `Ctrl +` / `Ctrl -` | Dimensione font |

Su macOS `Ctrl` diventa `⌘`.

### Riga di comando

Lo stesso motore è disponibile senza interfaccia, utile per CI e script:

```bash
better-arduino-ide compile -b arduino:avr:uno ~/Arduino/Blink
better-arduino-ide compile -b arduino:avr:mega:cpu=atmega2560 -v --warnings all ./MySketch
better-arduino-ide upload  -b arduino:avr:uno -p /dev/ttyACM0 ./MySketch
better-arduino-ide boards       # schede installate
better-arduino-ide core list    # piattaforme installate e disponibili
better-arduino-ide core search esp32
better-arduino-ide core install arduino:samd arduino:renesas_uno
better-arduino-ide core install --all-arduino
better-arduino-ide core uninstall arduino:mbed_giga
better-arduino-ide ports        # porte seriali e schede riconosciute
better-arduino-ide examples     # esempi integrati
better-arduino-ide --help
```

Opzioni di `compile`: `-v` (verbose), `--warnings none|default|more|all`,
`-j N` (job paralleli), `--build-path DIR`, `-e/--export` (copia i binari in
`<sketch>/build/`).

## Architettura

```
src/
├── main.rs            avvio: CLI oppure GUI
├── cli.rs             comandi headless (compile, upload, boards, ports…)
├── core/              motore, senza dipendenze grafiche
│   ├── props.rs       parser dei file di proprietà Arduino ed espansione {variabili}
│   ├── platform.rs    scoperta piattaforme, schede, menu, tool, FQBN
│   ├── sketch.rs      modello sketch, merge .ino, generatore di prototipi
│   ├── library.rs     scansione librerie e risoluzione degli #include
│   ├── builder.rs     build parallelo/incrementale, cache del core, size
│   ├── uploader.rs    upload, programmatore, bootloader, reset 1200 bps
│   ├── ports.rs       enumerazione nativa porte seriali (VID/PID)
│   ├── format.rs      Auto Format
│   ├── examples.rs    esempi integrati
│   ├── prefs.rs       preferenze (JSON)
│   ├── packages.rs    Boards Manager nativo: indice, download, verifica, estrazione
│   └── cli_backend.rs Library Manager via arduino-cli
└── ui/                interfaccia egui/eframe
    ├── app.rs         finestra principale, menu, pannelli, dialoghi
    ├── editor.rs      editor di codice e operazioni sul testo
    ├── highlight.rs   evidenziatore di sintassi con cache
    ├── serial.rs      Serial Monitor e Plotter
    ├── managers.rs    Boards Manager e Library Manager
    └── widgets.rs     icone vettoriali della toolbar
```

Pipeline di un *Verify*:

```mermaid
flowchart LR
    A[.ino + .cpp/.h] --> B[merge .ino<br/>+ prototipi in Rust]
    B --> C[scoperta librerie<br/>dagli #include]
    C --> D{oggetti<br/>aggiornati?}
    D -- no --> E[compilazione parallela<br/>su N core]
    D -- sì --> F
    E --> F{core.a in cache?}
    F -- no --> G[compila core<br/>e salva in cache]
    F -- sì --> H
    G --> H{qualcosa<br/>è cambiato?}
    H -- sì --> I[link + objcopy]
    H -- no --> J[riusa .hex]
    I --> K[size Flash/RAM]
    J --> K
```

## Sviluppo

```bash
cargo test                                   # test unitari del motore e dell'editor
cargo clippy --all-targets -- -D warnings
cargo run -- compile -b arduino:avr:uno path/to/Sketch
```

La CI compila e testa su Linux, Windows e macOS, e su Linux compila davvero
diversi esempi per Uno, Mega, Nano e Leonardo con il toolchain AVR.

## Limiti attuali

- Il download di nuove librerie passa ancora per `arduino-cli`; tutto il resto
  (schede, build, upload, porte, monitor) è nativo.
- La scoperta delle librerie è statica: un `#include` dentro un `#if` falso può
  comunque far includere una libreria installata (di solito innocuo).
- I prototipi non vengono generati per le funzioni template (come nell'IDE
  ufficiale con molte versioni di ctags).
- Non ci sono ancora debugger, completamento del codice (LSP) e upload via rete (OTA).

## Roadmap

- [ ] Completamento del codice tramite `clangd`
- [x] Boards Manager nativo, con tutte le schede ufficiali preinstallate
- [ ] Library Manager nativo (senza `arduino-cli`)
- [ ] Upload OTA / porte di rete
- [ ] Debugger
- [x] Binari pronti per Linux, Windows e macOS
- [ ] Installer nativi (.msi, .dmg, .deb)

## Autore

**Matthias Peterlini** — [@matthias-peterlini](https://github.com/matthias-peterlini)

*Arduino è un marchio di Arduino SA. Questo progetto è indipendente e non è
affiliato né approvato da Arduino.*
