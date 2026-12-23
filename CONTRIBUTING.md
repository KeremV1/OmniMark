# Contributing to OmniMark

Thanks for your interest! Bug reports and focused pull requests are welcome.

## Building

Prerequisites and build commands are in the [README](README.md). In short:
Rust (stable, MSVC toolchain on Windows), Node.js, then `npm ci` and `npm run tauri dev`.
pdfium is fetched with `scripts/fetch-pdfium.ps1` (Windows) or `scripts/fetch-pdfium.sh`.

### Speech engine

Audio files are transcribed by a separate program, the speech engine (`crates/omnimark-audio`). It
contains [whisper.cpp](https://github.com/ggml-org/whisper.cpp), which is C++ code: CMake builds it, and
libclang (a part of LLVM) reads its header to generate the Rust bindings. Install both:

- **Windows:** `winget install Kitware.CMake` and `winget install LLVM.LLVM`, set the environment
  variable `LIBCLANG_PATH` to `C:\Program Files\LLVM\bin`, and open a new terminal.
- **macOS:** `xcode-select --install` (it includes libclang) and `brew install cmake`.
- **Debian/Ubuntu:** `sudo apt install cmake libclang-dev`.

Then build the engine:

```
powershell -ExecutionPolicy Bypass -File scripts/build-audio-helper.ps1   # Windows
bash scripts/build-audio-helper.sh                                        # macOS and Linux
```

The script puts the program into `src-tauri/binaries`. **Everything that compiles `src-tauri` fails
until it is there**: `npm run tauri dev`, `npm run tauri build`, `cargo test --workspace` and
`cargo clippy --workspace`. Run the script again after a change in `crates/omnimark-audio`
or `crates/omnimark-core/src/audio`.

A second program does the same on graphics cards. It is optional: without it the app uses the processor.
To build it, unpack the pinned Vulkan SDK (Windows and Linux; Apple silicon uses Metal and needs nothing)
and pass the extra configuration when you build an installer:

```
# Windows. The short folder avoids the 260-character path limit.
powershell -ExecutionPolicy Bypass -File scripts/fetch-vulkan-sdk.ps1 C:\vulkan-sdk
$env:VULKAN_SDK = 'C:\vulkan-sdk'
powershell -ExecutionPolicy Bypass -File scripts/build-audio-helper.ps1 -Gpu -TargetDir C:\omnimark-gpu
# Linux
bash scripts/fetch-vulkan-sdk.sh ~/vulkan-sdk
VULKAN_SDK=~/vulkan-sdk/x86_64 bash scripts/build-audio-helper.sh --gpu
# Apple silicon
bash scripts/build-audio-helper.sh --gpu

npm run tauri build -- --config src-tauri/tauri.gpu.conf.json
```

In development, set `OMNIMARK_AUDIO_GPU_HELPER` to the full path of the program. To run the tests of the speech
engine with it, set `OMNIMARK_AUDIO_TEST_HELPER` instead.

- After a change in `.cargo/config.toml` or `crates/omnimark-audio/cmake`, delete `target/helper` and
  run `cargo clean -p whisper-rs-sys` first. Cargo does not notice these changes by itself.
- On Windows, keep the path of your checkout short. In a deep folder the whisper.cpp build can hit the
  260-character path limit.
- Tests that need a speech model are skipped by default. To run them, download the small test model
  (32 MB) with `bash scripts/fetch-test-model.sh <file>` and set `OMNIMARK_AUDIO_TEST_MODEL` to the
  full path of that file.

## Before opening a pull request

Run all of these and make sure they pass (pdfium and the speech engine must be in place, see above):

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm test
npm run typecheck
```

## Pull request expectations

- One focused change per PR, with a clear description of the problem it solves.
- Add or update tests. Conversion behaviour is covered by golden tests in `tests/golden/`.
- Keep the app light: no new heavy dependencies without discussion (low RAM and small installer are goals).
- UI strings go through `src/locales/*`; add keys to every locale (English is the source).
- Code, comments and commit messages are in English.

## MarkItDown: no code copying

OmniMark's behaviour follows Microsoft's [MarkItDown](https://github.com/microsoft/markitdown)
(MIT), but **no MarkItDown code may be copied or translated line by line**. Behaviour is
re-implemented in Rust from observed input/output. Test files under `tests/fixtures/markitdown/`,
and the recordings made from one of them in `tests/fixtures/audio/`, are the only copied material and
keep their original license notice.

## License

By contributing you agree that your contribution is licensed under the [MIT License](LICENSE).
