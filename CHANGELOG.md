# Changelog

All notable changes to OmniMark are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0] - 2026-12-23

### Added

- Transcription on the graphics card. A 12-minute recording took 21 seconds instead of 7 and a half minutes
  with the Advanced model (NVIDIA GeForce RTX 4050 laptop). It needs a card with its own memory, and is on
  by default on Windows. On Linux and on Macs with Apple silicon it is experimental: turn it on in
  Settings > Audio. If the card cannot be
  used, the processor takes over and the finished file says so.

### Changed

- Scanned PDFs on Windows are read about twice as fast: up to four pages are recognized at the same time.
  This needs more memory while it runs.
- The built-in OCR engine of macOS and Linux (ocrs) takes about half as long.
- The Windows installer grows from 9 MB to 16 MB, because of the program for graphics cards. The Linux
  packages grow as well.

## [0.4.0] - 2026-12-23

### Added

- Opus audio: voice messages from WhatsApp and Telegram (`.opus`, `.ogg`, `.oga`) are transcribed. Audio
  books and podcasts in `.m4b` files are accepted too.
- Video files and unsupported audio say why they cannot be converted and what to do. After you drop a
  folder, OmniMark says how many of its files were not added.
- Warnings about a converted file (a truncated table, a page without text, skipped archive files) are
  shown in the language of the interface.

### Changed

- "Create Markdown" leaves finished files alone and converts only the rest. When only finished files are
  selected, the button says "Convert again".
- A file that has no progress to report yet shows a moving bar instead of 0%.
- Command-line tool: pdfium is no longer loaded from the current folder, which could hold files from
  someone else. It is looked up next to the program and in the source folder; `--pdfium` still works.

### Fixed

- Damaged or malicious `.xls` and `.ods` files that name very distant cells are refused instead of using up
  the memory or never ending.
- Password-protected `.xls`, `.xlsx` and `.ods` files say that they are password-protected.
- Large CSV files and long PDF files can be cancelled while they are read.
- One damaged value in the settings file no longer resets all settings, and a file that cannot be read
  at all is kept as `settings.json.bad`.
- A file no longer stays "converting" when a run ends unexpectedly.
- Files with very long names are converted; the name of the output is shortened.
- CSV files that start with many blank lines, or that use old Mac line ends, get the right columns.

## [0.3.0] - 2026-12-23

### Added

- Audio transcription: OmniMark writes the speech in a recording (`.mp3`, `.m4a`, `.wav`, `.flac` or
  `.ogg` with Vorbis audio) to a Markdown file. The spoken language is detected automatically.
  In recordings of 5 minutes or more, every paragraph starts with its time.
- Two speech models to choose from. **Standard** (190 MB) gives quick results, takes up little space
  and is ideal for English and Spanish. **Advanced** (574 MB) gives the most detailed results in every
  language and takes longer on long recordings. You can download, switch and delete them in
  Settings > Audio.
- Transcription runs on your computer, and your recordings never leave it. A model is downloaded only
  when you press Download; after that, no internet connection is needed.
- Command-line tool (built from source): `models fetch whisper-standard`,
  `models fetch whisper-advanced` and `convert --audio-model`.

Not supported: Opus audio (used by WhatsApp and Telegram voice messages), video files, and audio
files inside ZIP archives.

Transcription needs one of the two models. On Intel and AMD computers it also needs a processor with
AVX2, which some older or low-cost models lack; everything else in OmniMark works without it. On a Mac
it needs macOS 11 or later.

### Changed

- Model downloads no longer fail on a slow connection. They give up only when the server sends
  nothing for a minute, and they check the free disk space first.

### Fixed

- Installing an update no longer interrupts a running conversion. The update is offered again when
  the work is done, and no new work starts while it is being installed.
- The warnings of a converted file can be read: press the warning count in its row, or choose Details
  in its menu.

## [0.2.1] - 2026-11-01

### Fixed

- macOS: PDF conversion failed on every file with "A required component is missing". macOS refused
  to load the bundled PDF engine (pdfium) because the library was unsigned. The library is now
  signed, so PDFs convert on both Intel and Apple silicon Macs. ([#1])

### Changed

- When a required component exists but cannot be loaded, the error now says so instead of
  reporting it as missing.
- The release build checks the macOS code signatures before the packages are published.

## [0.2.0] - 2026-10-21

First public beta.

### Added

- Converters for PDF, Word (`.docx`), Excel (`.xlsx`, `.xls`, `.ods`), PowerPoint (`.pptx`),
  HTML, CSV, text and JSON.
- ZIP archives: every supported file inside, as a folder, one combined `.md` or a `.zip`.
- Images: EXIF/XMP metadata and optional OCR (built-in Windows OCR, or ocrs on macOS and Linux).
- OCR for scanned PDF pages and for pictures inside Office files.
- Drag and drop queue, parallel conversion, in-app preview, light and dark themes.
- Interface in English, Türkçe, Русский, Deutsch, Español, Français and Português (Brasil).
- Automatic update check, which can be turned off in Settings.

[Unreleased]: https://github.com/KeremV1/OmniMark/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/KeremV1/OmniMark/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/KeremV1/OmniMark/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/KeremV1/OmniMark/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/KeremV1/OmniMark/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/KeremV1/OmniMark/releases/tag/v0.2.0
[#1]: https://github.com/KeremV1/OmniMark/issues/1
