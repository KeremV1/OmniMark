//! Windows.Media.Ocr engine: no download; uses the OCR languages installed in Windows.

use std::sync::{Condvar, Mutex};

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine as WinOcr;
use windows::Storage::Streams::DataWriter;

use super::{OcrEngine, OcrError, OcrImage, OcrLanguage};
use crate::cancel::CancelToken;

/// Windows reads one image on one core. More than this at once gains little and costs memory.
const MOST_AT_ONCE: usize = 4;

/// Half of the logical processors, at most [`MOST_AT_ONCE`].
fn places_for(processors: usize) -> usize {
    (processors / 2).clamp(1, MOST_AT_ONCE)
}

/// A limit for all documents of a batch together.
struct Places {
    free: Mutex<usize>,
    freed: Condvar,
}

/// Gives its place back on every way out.
struct Place<'a>(&'a Places);

impl Places {
    fn take(&self) -> Place<'_> {
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        while *free == 0 {
            free = self.freed.wait(free).unwrap_or_else(|e| e.into_inner());
        }
        *free -= 1;
        Place(self)
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.0.freed.notify_one();
    }
}

/// Installed recognizer languages as BCP-47 tags; empty when Windows OCR is unusable.
pub fn available_languages() -> Vec<String> {
    let Ok(languages) = WinOcr::AvailableRecognizerLanguages() else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    for language in &languages {
        if let Ok(tag) = language.LanguageTag() {
            tags.push(tag.to_string_lossy());
        }
    }
    tags
}

/// The installed tag whose primary subtag matches `wanted` (`en` matches `en-US`).
pub fn pick_language(available: &[String], wanted: OcrLanguage) -> Option<String> {
    let primary = wanted.primary_tag()?;
    available
        .iter()
        .find(|tag| {
            tag.split('-')
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case(primary))
        })
        .cloned()
}

/// Holds only the tag list: the WinRT engine is created per call, so the type is `Send + Sync`
/// without relying on the thread affinity of WinRT objects.
pub struct WindowsEngine {
    languages: Vec<String>,
    at_once: usize,
    places: Places,
}

impl WindowsEngine {
    pub fn new() -> Result<Self, OcrError> {
        let languages = available_languages();
        if languages.is_empty() {
            return Err(OcrError::Unavailable(
                "no Windows OCR language is installed".into(),
            ));
        }
        let at_once = places_for(std::thread::available_parallelism().map_or(1, |n| n.get()));
        Ok(Self {
            languages,
            at_once,
            places: Places {
                free: Mutex::new(at_once),
                freed: Condvar::new(),
            },
        })
    }

    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    fn engine_for(&self, language: OcrLanguage) -> Result<WinOcr, OcrError> {
        let mut errors: Vec<String> = Vec::new();
        if let Some(tag) = pick_language(&self.languages, language) {
            match create_for_tag(&tag) {
                Ok(engine) => return Ok(engine),
                Err(e) => errors.push(e),
            }
        }
        match WinOcr::TryCreateFromUserProfileLanguages() {
            Ok(engine) => return Ok(engine),
            Err(e) => errors.push(e.to_string()),
        }
        if let Some(tag) = self.languages.first() {
            match create_for_tag(tag) {
                Ok(engine) => return Ok(engine),
                Err(e) => errors.push(e),
            }
        }
        Err(OcrError::Unavailable(if errors.is_empty() {
            "no matching Windows OCR language".into()
        } else {
            errors.join("; ")
        }))
    }
}

fn create_for_tag(tag: &str) -> Result<WinOcr, String> {
    let language = Language::CreateLanguage(&HSTRING::from(tag)).map_err(|e| e.to_string())?;
    WinOcr::TryCreateFromLanguage(&language).map_err(|e| e.to_string())
}

/// Size scaled down to fit within `max` x `max`, keeping the aspect ratio; never 0, never larger.
fn fit_within(width: u32, height: u32, max: u32) -> (u32, u32) {
    if width <= max && height <= max {
        return (width, height);
    }
    let scale = f64::from(max) / f64::from(width.max(height));
    let scaled = |side: u32| ((f64::from(side) * scale).round() as u32).clamp(1, max);
    (scaled(width), scaled(height))
}

impl WindowsEngine {
    fn read(&self, image: &OcrImage, language: &OcrLanguage) -> Result<String, OcrError> {
        let failed = |e: windows::core::Error| OcrError::Engine(e.to_string());
        let max = WinOcr::MaxImageDimension().map_err(failed)?;
        let engine = self.engine_for(*language)?;
        let (width, height) = fit_within(image.width(), image.height(), max);
        // Windows wants BGRA. Swapping here and dropping each copy at once keeps several pages at
        // the same time affordable.
        let mut bgra = image.rgba().to_vec();
        if (width, height) != (image.width(), image.height()) {
            let source = image::RgbaImage::from_raw(image.width(), image.height(), bgra)
                .ok_or_else(|| OcrError::Image("inconsistent RGBA buffer".into()))?;
            let filter = image::imageops::FilterType::Lanczos3;
            bgra = image::imageops::resize(&source, width, height, filter).into_raw();
        }
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let bitmap = {
            let writer = DataWriter::new().map_err(failed)?;
            writer.WriteBytes(&bgra).map_err(failed)?;
            drop(bgra);
            let buffer = writer.DetachBuffer().map_err(failed)?;
            SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
                &buffer,
                BitmapPixelFormat::Bgra8,
                width as i32,
                height as i32,
                BitmapAlphaMode::Ignore,
            )
            .map_err(failed)?
        };
        let result = engine
            .RecognizeAsync(&bitmap)
            .map_err(failed)?
            .join()
            .map_err(failed)?;
        let mut lines = Vec::new();
        for line in result.Lines().map_err(failed)? {
            lines.push(line.Text().map_err(failed)?.to_string_lossy());
        }
        Ok(lines.join("\n"))
    }
}

impl OcrEngine for WindowsEngine {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn parallel(&self) -> usize {
        self.at_once
    }

    fn recognize(&self, image: &OcrImage, language: &OcrLanguage) -> Result<String, OcrError> {
        let _place = self.places.take();
        self.read(image, language)
    }

    fn recognize_unless_cancelled(
        &self,
        image: &OcrImage,
        language: &OcrLanguage,
        cancel: &CancelToken,
    ) -> Result<String, OcrError> {
        let _place = self.places.take();
        if cancel.is_cancelled() {
            return Err(OcrError::Cancelled);
        }
        self.read(image, language)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::test_render::{render_text, system_font};
    use crate::ocr::{build_engine, EngineConfig, OcrChoice};

    fn tags(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn half_the_processors_read_up_to_four_images() {
        assert_eq!([1, 2, 4, 6, 16].map(places_for), [1, 1, 2, 3, 4]);
    }

    #[test]
    fn a_place_is_given_back_even_after_a_panic() {
        let places = Places {
            free: Mutex::new(1),
            freed: Condvar::new(),
        };
        std::thread::scope(|scope| {
            let failed = scope.spawn(|| {
                let _place = places.take();
                panic!("expected in this test");
            });
            assert!(failed.join().is_err());
        });
        drop(places.take());
        assert_eq!(*places.free.lock().unwrap(), 1);
    }

    #[test]
    fn languages_match_on_the_primary_subtag() {
        assert_eq!(
            pick_language(&tags(&["tr", "en-US"]), OcrLanguage::En).as_deref(),
            Some("en-US")
        );
        assert_eq!(
            pick_language(&tags(&["TR"]), OcrLanguage::Tr).as_deref(),
            Some("TR")
        );
        assert_eq!(pick_language(&tags(&["tr"]), OcrLanguage::En), None);
        assert_eq!(pick_language(&tags(&["tr"]), OcrLanguage::Auto), None);
    }

    /// Skipped when Windows has no OCR language installed.
    #[test]
    fn reads_rendered_turkish_and_english_text() {
        if available_languages().is_empty() {
            eprintln!("no Windows OCR language installed; skipping");
            return;
        }
        let Some(font) = system_font() else {
            eprintln!("no system font; skipping");
            return;
        };
        let engine = WindowsEngine::new().unwrap();
        for (text, language, expected) in [
            (
                "Merhaba dünya, bugün hava güzel.",
                OcrLanguage::Tr,
                "Merhaba",
            ),
            (
                "The quick brown fox jumps over 12 lazy dogs.",
                OcrLanguage::En,
                "quick brown",
            ),
        ] {
            let image = render_text(text, &font, 32.0);
            let result = engine.recognize(&image, &language).unwrap();
            println!("{language:?}: {result:?}");
            assert!(result.contains(expected), "{language:?}: {result:?}");
        }
    }

    #[test]
    fn fit_within_keeps_aspect_ratio_and_never_hits_zero() {
        assert_eq!(fit_within(800, 600, 2600), (800, 600));
        assert_eq!(fit_within(2600, 2600, 2600), (2600, 2600));
        assert_eq!(fit_within(2480, 3508, 2600), (1838, 2600));
        assert_eq!(fit_within(5200, 1000, 2600), (2600, 500));
        assert_eq!(fit_within(100_000, 10, 2600), (2600, 1));
    }

    #[test]
    fn reads_images_larger_than_the_engine_limit() {
        if available_languages().is_empty() {
            return;
        }
        let Some(font) = system_font() else { return };
        let engine = WindowsEngine::new().unwrap();
        let text = "The quick brown fox jumps over the lazy dogs ".repeat(5);
        let image = render_text(&text, &font, 150.0);
        let max = WinOcr::MaxImageDimension().unwrap();
        assert!(image.width() > max, "{} vs max {max}", image.width());
        let result = engine.recognize(&image, &OcrLanguage::En).unwrap();
        println!("large: {}px -> {result:?}", image.width());
        assert!(result.contains("quick brown"), "{result:?}");
    }

    #[test]
    fn auto_selects_windows_when_a_language_is_installed() {
        if available_languages().is_empty() {
            return;
        }
        assert_eq!(
            build_engine(OcrChoice::Auto, &EngineConfig::default())
                .unwrap()
                .name(),
            "windows"
        );
    }
}
