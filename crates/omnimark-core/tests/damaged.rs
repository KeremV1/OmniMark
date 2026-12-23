//! Converts damaged copies of the test files. Any result is fine as long as every conversion ends:
//! no crash of the program (stack, memory), no endless loop, and no panic in OmniMark's own code.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use omnimark_core::assets::NullAssetSink;
use omnimark_core::formats::{default_registry, pdfium_library_file_name, RegistryConfig};
use omnimark_core::{convert_isolated, CancelToken, ConvertContext, ConvertOptions, Registry};

/// Far more than any of these small files needs, also in a debug build on a slow machine.
const TIME_LIMIT: Duration = Duration::from_secs(120);

/// xorshift: the same damage in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit.max(1) as u64) as usize
    }
}

/// Changes about one byte in `every`.
fn scramble(bytes: &[u8], every: usize, random: &mut Random) -> Vec<u8> {
    let mut out = bytes.to_vec();
    if !out.is_empty() {
        for _ in 0..bytes.len().div_ceil(every) {
            let at = random.below(out.len());
            out[at] = random.below(256) as u8;
        }
    }
    out
}

/// The same ZIP file with damage inside of its entries, which checksums would otherwise hide.
fn repacked(bytes: &[u8], damage: &mut dyn FnMut(&[u8]) -> Vec<u8>) -> Option<Vec<u8>> {
    let mut source = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..source.len() {
        let mut entry = source.by_index(index).ok()?;
        let name = entry.name().ok()?.into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).ok()?;
        target
            .start_file(name, zip::write::SimpleFileOptions::default())
            .ok()?;
        target.write_all(&damage(&data)).ok()?;
    }
    Some(target.finish().ok()?.into_inner())
}

fn damaged_copies(bytes: &[u8], seed: u64) -> Vec<(String, Vec<u8>)> {
    let mut random = Random(seed | 1);
    let mut copies = Vec::new();
    for percent in [10, 50, 90] {
        let cut = bytes[..bytes.len() * percent / 100].to_vec();
        copies.push((format!("cut to {percent}%"), cut));
    }
    for every in [100, 2_000] {
        copies.push((
            format!("one byte in {every} changed"),
            scramble(bytes, every, &mut random),
        ));
        let mut inside = |data: &[u8]| scramble(data, every, &mut random);
        if let Some(copy) = repacked(bytes, &mut inside) {
            copies.push((format!("one byte in {every} changed inside"), copy));
        }
    }
    let mut half = |data: &[u8]| data[..data.len() / 2].to_vec();
    if let Some(copy) = repacked(bytes, &mut half) {
        copies.push(("every part cut in half".into(), copy));
    }
    copies
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn pdfium() -> Option<PathBuf> {
    let name = pdfium_library_file_name();
    let vendor = repo_root().join("vendor/pdfium");
    std::env::var_os("OMNIMARK_PDFIUM_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            ["", "bin", "lib"]
                .iter()
                .map(|folder| vendor.join(folder).join(name))
                .find(|path| path.is_file())
        })
}

fn convert(registry: &Registry, path: &Path) {
    let options = ConvertOptions::default();
    let cancel = CancelToken::new();
    let progress = |_: f32| {};
    let mut ctx = ConvertContext {
        options: &options,
        assets: &mut NullAssetSink,
        cancel: &cancel,
        progress: &progress,
    };
    let _ = convert_isolated(registry, path, &mut ctx);
}

#[test]
fn damaged_copies_of_every_test_file_end_with_a_result() {
    let own_panics = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = own_panics.clone();
    // Panics in a library become an error message; a panic in our own code is a bug to fix.
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map(|l| format!("{l}")).unwrap_or_default();
        if place.contains("omnimark-core") {
            seen.lock().unwrap().push(format!("{place}: {info}"));
        }
    }));

    let mut files: Vec<PathBuf> =
        std::fs::read_dir(repo_root().join("tests/fixtures/markitdown/files"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .collect();
    files.sort();
    assert!(files.len() > 30);

    // More rounds search for new problems: `OMNIMARK_DAMAGE_ROUNDS=50 cargo test --test damaged`.
    let rounds: u64 = std::env::var("OMNIMARK_DAMAGE_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(1);
    let folder = tempfile::tempdir().unwrap();
    let mut problems = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let name = file.file_name().unwrap().to_str().unwrap();
        let bytes = std::fs::read(file).unwrap();
        let seeds = (0..rounds).map(|round| round * 1_000 + index as u64 + 1);
        for (damage, copy) in seeds.flat_map(|seed| damaged_copies(&bytes, seed)) {
            let path = folder.path().join(name);
            std::fs::write(&path, copy).unwrap();
            let (done, finished) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let registry = default_registry(&RegistryConfig {
                    pdfium_library: pdfium(),
                    ..RegistryConfig::default()
                });
                convert(&registry, &path);
                let _ = done.send(());
            });
            if finished.recv_timeout(TIME_LIMIT).is_err() {
                // The thread cannot be stopped; the test ends here.
                let _ = std::panic::take_hook();
                panic!("{name}, {damage}: not finished after {TIME_LIMIT:?}");
            }
            worker.join().unwrap();
            for panic in own_panics.lock().unwrap().drain(..) {
                problems.push(format!("{name}, {damage}: {panic}"));
            }
        }
    }
    let _ = std::panic::take_hook();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
