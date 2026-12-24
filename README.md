<p align="center">
  <img src="docs/media/hero-dark.png" alt="OmniMark: file queue with an open Markdown preview (dark theme)" width="100%">
</p>

<p align="center">
  <b>Turn any file into Markdown.</b><br>
  PDF, Word, Excel, PowerPoint, HTML, images, audio, ZIP archives and more. A light, fast, private desktop app for Windows, macOS and Linux.
</p>

<p align="center">
  <a href="https://github.com/KeremV1/OmniMark/releases/latest"><img alt="Download" src="https://img.shields.io/github/v/release/KeremV1/OmniMark?label=download&style=flat-square&color=4F46E5"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-5A5F6E?style=flat-square">
  <img alt="UI languages" src="https://img.shields.io/badge/UI-7%20languages-0E7490?style=flat-square">
  <img alt="Tests" src="https://img.shields.io/badge/tests-498%20passing-15803D?style=flat-square">
  <a href="LICENSE"><img alt="MIT" src="https://img.shields.io/badge/license-MIT-4F46E5?style=flat-square"></a>
</p>

---

# OmniMark

**OmniMark** converts documents, spreadsheets, slides, web pages, images, audio recordings and ZIP archives into clean Markdown (`.md`). Everything runs on your computer and no file is ever uploaded. It is written in Rust with a Tauri 2 shell, so it opens fast, the installer is about 16 MB on Windows and it idles at about 70 MB of memory.

> **Beta (v0.5.0).** OmniMark is usable today and we are looking for feedback. The installers are not code-signed yet, so your system will show a warning the first time; see [Installation](#installation). Please [open an issue](https://github.com/KeremV1/OmniMark/issues/new/choose) for bugs, wrong output or ideas.

## Download

Get the latest version from **[Releases](https://github.com/KeremV1/OmniMark/releases/latest)**:

| System | File |
| --- | --- |
| Windows 10/11 (x64) | `OmniMark_<version>_x64-setup.exe` |
| macOS, Apple silicon (M1 and later) | `OmniMark_<version>_aarch64.dmg` |
| macOS, Intel | `OmniMark_<version>_x64.dmg` |
| Linux x64 (Ubuntu 22.04+ and similar) | `OmniMark_<version>_amd64.AppImage` or `.deb` |

The app checks for new versions at startup and offers to install them; nothing is installed without your click. You can turn the check off in **Settings**. What changed in each version is in the [changelog](CHANGELOG.md).

## Highlights

- **One drop zone for everything:** drop files, folders or ZIP archives, convert them in parallel and preview the result.
- **Faithful output:** headings, lists, tables, links, equations (LaTeX), slide notes, chart data, one table per sheet. Behaviour follows Microsoft [MarkItDown](https://github.com/microsoft/markitdown) and is checked with golden tests.
- **Optional OCR:** reads the text in images, scanned PDF pages and pictures inside Office files. Off by default, one switch to turn it on.
- **Optional audio transcription:** turns the speech in recordings into text on your computer, after a one-time model download.
- **Private:** conversion is fully local. The only network requests are the optional update check and the model downloads you start yourself (for audio, and for OCR where the system has none built in).
- **Light:** ≈16 MB installer on Windows, ≈70 MB of memory when idle.
- **7 interface languages:** English, Türkçe, Русский, Deutsch, Español, Français, Português (Brasil). OmniMark follows your system language and falls back to English; you can change it in Settings.

## Supported formats

| Format | Extensions | Output |
| --- | --- | --- |
| PDF | `.pdf` | Text, tables where possible; optional OCR for embedded images and scanned pages |
| Word | `.docx` | Headings, lists, tables, links, equations (LaTeX); optional OCR for images |
| Excel | `.xlsx`, `.xlsm`, `.xls`, `.ods` | One heading and Markdown table per sheet; optional OCR for `.xlsx` images |
| PowerPoint | `.pptx` | Slide titles, text, tables, chart data, speaker notes; optional OCR for images |
| HTML | `.html`, `.htm` | Page content; scripts and styles removed |
| Images | `.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, `.bmp`, `.tif`, `.tiff` | EXIF/XMP metadata, optional OCR |
| Text | `.txt`, `.md`, `.markdown`, `.json`, `.jsonl`, `.csv` | Plain text; JSON as a code block; CSV as a Markdown table |
| Audio | `.mp3`, `.m4a`, `.m4b`, `.wav`, `.flac`, `.ogg`, `.oga`, `.opus` (WhatsApp and Telegram voice messages) | Title, artist and album from the file's tags, then the spoken text in paragraphs; in recordings of 5 minutes or more, each paragraph starts with its time |
| ZIP | `.zip` | Every supported file inside, except audio. Output as a folder with the same structure (default), one combined `.md`, or a `.zip` of Markdown files |

Not supported: video files, and audio inside ZIP archives.

## Installation

The beta installers are not signed with a paid developer certificate yet, so the first launch needs one extra step.

**Windows.** Run `OmniMark_<version>_x64-setup.exe`. If SmartScreen says "Windows protected your PC", click **More info → Run anyway**. OmniMark installs for your user only and does not need administrator rights.

**macOS.** Open the `.dmg` and drag OmniMark to **Applications**. On first launch macOS says it cannot verify the developer: open **System Settings → Privacy & Security**, scroll down and click **Open Anyway** next to the OmniMark message, then confirm.

**Linux.** For the AppImage: `chmod +x OmniMark_*.AppImage` and run it. For Debian/Ubuntu: `sudo apt install ./OmniMark_*_amd64.deb`. OmniMark needs WebKitGTK 4.1, which current Ubuntu, Debian, Fedora and Mint releases include.

## How to use

1. Open OmniMark. The first time, a card shows where Markdown files will be saved; click **Change** to pick another folder.
2. Optionally turn on **Settings → OCR**.
3. Drop files, folders or ZIP archives onto the window, or use **Add files** / **Add folder**.
4. Click **Create Markdown**. Progress and errors are shown per file; ✕ on a row or **Cancel** stops the run.
5. Open the output folder, or preview the result inside the app.

## OCR

OCR is optional and off by default. When you turn it on, OmniMark picks the engine:

| System | Engine | Download |
| --- | --- | --- |
| Windows 10/11 | The OCR built into Windows: fast, uses the OCR languages installed in Windows | None |
| macOS, Linux (and Windows without an OCR language) | [ocrs](https://github.com/robertknight/ocrs), pure Rust, Latin-script text | ≈12 MB of models on first use |

Recognized text is placed between `*[Image OCR]` and `[End OCR]*` in the output. The ocrs models are published by the ocrs project under CC BY-SA 4.0 and are downloaded from it at run time; they are not part of the OmniMark installers.

## Audio transcription

Transcription needs a speech model, which is not part of the installer. When you add an audio file and have no model yet, its row shows **Choose model**: pick one of the two and click **Download**. Nothing is downloaded before that, and afterwards transcription works offline.

| Model | Download | 10 minutes, processor* | 10 minutes, graphics card* | Memory while working | Good for |
| --- | --- | --- | --- | --- | --- |
| Standard | 190 MB | ≈2 minutes | ≈20 seconds | ≈650 MB | Gives quick results and takes up little space; ideal for English and Spanish |
| Advanced | 574 MB | ≈7 minutes | ≈20 seconds | ≈1.1 GB | The most detailed results in every language; takes longer on long recordings |

\* Measured on a laptop with an AMD Ryzen 7 7435HS and an NVIDIA GeForce RTX 4050; other computers take longer or are faster. The memory is released when the file is done.

You can download, switch or delete models in **Settings > Audio**. OmniMark detects the spoken language by itself, one language per recording. As with any speech recognition, check names, numbers and important passages against the recording. Long stretches of noise or music can produce a stray sentence.

### Graphics card

With a graphics card that has its own memory (about 1 GB of it free), or on a Mac with Apple silicon, transcription can be many times faster. The first recording takes some 15 seconds longer, because the driver prepares the card once.

- **Windows:** used automatically, through Vulkan, which NVIDIA, AMD and Intel drivers include. So far it was tried out with an NVIDIA card.
- **Linux** (Vulkan) **and Macs with Apple silicon** (Metal): experimental and off by default, because we could only test them on GitHub's servers. Turn it on in **Settings > Audio** and please [tell us](https://github.com/KeremV1/OmniMark/issues/new/choose) how it works.

The option appears in **Settings > Audio** only if OmniMark finds such a card. Without one, or if the card fails, the processor does the work. Graphics built into Intel and AMD processors is not used, and Macs with an Intel processor always use the processor.

On Intel and AMD computers transcription needs a processor with AVX2 support, which some older and low-cost ones lack; everything else in OmniMark works without it.

The models are [OpenAI Whisper](https://github.com/openai/whisper) in the [whisper.cpp](https://github.com/ggml-org/whisper.cpp) format (MIT) and are downloaded from [Hugging Face](https://huggingface.co/ggerganov/whisper.cpp).

## Command line

The repository also contains a command-line tool built on the same core:

```sh
cargo run -p omnimark-cli -- convert report.pdf -o out
cargo run -p omnimark-cli -- convert photo.jpg --stdout --ocr
cargo run -p omnimark-cli -- convert archive.zip --zip-output folder -o out   # folder | single | zip
cargo run -p omnimark-cli -- models fetch ocrs
```

For audio files, build the speech engine once and download a model:

```sh
cargo build -p omnimark-audio
cargo run -p omnimark-cli -- models fetch whisper-standard                    # or whisper-advanced
cargo run -p omnimark-cli -- convert talk.mp3 --audio-model standard -o out   # standard | advanced
```

The speech engine needs CMake and libclang; see [Building from source](#building-from-source).

## Building from source

Requirements: Rust 1.90+ (MSVC toolchain on Windows, plus Visual Studio 2022 Build Tools with the C++ workload), Node.js 20+, CMake and libclang (part of LLVM) for the speech engine, and on Linux the WebKitGTK 4.1 development packages.

```sh
scripts/fetch-pdfium.ps1          # Windows; macOS/Linux: bash scripts/fetch-pdfium.sh
scripts/build-audio-helper.ps1    # Windows; macOS/Linux: bash scripts/build-audio-helper.sh
npm ci
npm run tauri dev                 # run the app in development mode
npm run tauri build               # build an installer for your system
cargo test --workspace            # Rust tests, including golden tests
npm test                          # UI tests
```

`fetch-pdfium` downloads a pinned, SHA-256-verified [pdfium](https://github.com/bblanchon/pdfium-binaries) build into `vendor/pdfium`. `build-audio-helper` compiles the speech engine into `src-tauri/binaries`. Run both before the first build: the desktop app (`src-tauri`) does not build without them. See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

## Roadmap

| Version | Scope | Status |
| --- | --- | --- |
| 0.1 | Core converters and desktop app: PDF, Word, Excel, PowerPoint, HTML, CSV, text, JSON | ✅ |
| 0.2 | Image metadata and OCR, ZIP archives, 7 interface languages, automatic updates, installers for all platforms | ✅ |
| 0.3 | Audio transcription on your own computer: an optional module with two speech models, Standard and Advanced, downloaded only when you choose one | ✅ |
| 0.4 | Opus voice messages (WhatsApp, Telegram), clearer messages, damaged and very large files | ✅ |
| 0.5 (this beta) | Performance: transcription on the graphics card, scanned documents about twice as fast | ✅ |
| 1.0 | Signed installers for Windows and macOS | Planned |

Urgent fixes are released in between as small versions such as 0.5.1.

## Acknowledgements

Conversion behaviour is designed by studying Microsoft's [MarkItDown](https://github.com/microsoft/markitdown) (MIT). OmniMark contains no MarkItDown code; it is written from scratch in Rust. MarkItDown's test files and expected outputs are used as golden tests in `tests/fixtures/markitdown/`, with their own MIT notice. Third-party licenses are listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## License

[MIT](LICENSE) © 2026 MoNoR (KeremV1).
