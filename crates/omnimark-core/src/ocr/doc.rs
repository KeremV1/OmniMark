//! OCR state of one document conversion.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::OcrError;
use super::{decode, OcrCache, OcrEngine, OcrImage, OcrLanguage};
use crate::cancel::CancelToken;
use crate::document::{ConvertOptions, Document};
use crate::error::{ConvertError, Result};
use crate::warning::Warning;

/// Most engine calls (cache hits are free) made for one document.
pub const MAX_OCR_IMAGES: usize = 1000;

/// The batch's engine, the language and a cache that lives for one document.
pub struct DocumentOcr {
    engine: Arc<dyn OcrEngine>,
    language: OcrLanguage,
    cache: OcrCache,
    /// Answers of the engine that `prepare` got ahead of time, by pixel key.
    prepared: HashMap<[u8; 32], std::result::Result<String, OcrError>>,
    calls: usize,
}

impl DocumentOcr {
    /// `None` when OCR is off.
    pub fn new(options: &ConvertOptions) -> Option<Self> {
        options.ocr.clone().map(|engine| Self {
            engine,
            language: options.ocr_language,
            cache: OcrCache::new(),
            prepared: HashMap::new(),
            calls: 0,
        })
    }

    pub fn engine_name(&self) -> &'static str {
        self.engine.name()
    }

    /// Text of an encoded image. `Ok(None)` when it holds no text or cannot be read (with a
    /// warning); only cancellation is an error.
    pub fn image_bytes(
        &mut self,
        bytes: &[u8],
        cancel: &CancelToken,
        doc: &mut Document,
    ) -> Result<Option<String>> {
        cancel.check()?;
        let key = OcrCache::key(bytes);
        if let Some(hit) = self.cache.get(&key) {
            return Ok(hit);
        }
        if self.limit_reached(doc) {
            return Ok(None);
        }
        let text = match decode(bytes) {
            Ok(Some(image)) => self.run(&image, None, doc)?,
            Ok(None) => None,
            Err(_) => {
                doc.warn_once(Warning::OcrImagesSkipped);
                None
            }
        };
        self.cache.insert(key, text.clone());
        Ok(text)
    }

    /// Reads several images at the same time, if the engine gains from that. `image` then has the
    /// answers at hand; order, warnings, limit and cache stay as if it had asked for each itself.
    /// `on_read` gets the number of images read so far.
    pub fn prepare(
        &mut self,
        images: &[&OcrImage],
        cancel: &CancelToken,
        on_read: &(dyn Fn(usize) + Sync),
    ) {
        let threads = self.engine.parallel().min(images.len());
        if threads < 2 {
            return;
        }
        in_parallel(threads, images, |image| {
            OcrCache::pixel_key(image);
        });
        let mut seen = HashSet::new();
        let mut todo = images.to_vec();
        todo.retain(|image| {
            let key = OcrCache::pixel_key(image);
            self.cache.get(&key).is_none() && seen.insert(key)
        });
        todo.truncate(MAX_OCR_IMAGES - self.calls);
        let (engine, language) = (&self.engine, &self.language);
        let (answers, read) = (Mutex::new(Vec::new()), AtomicUsize::new(0));
        in_parallel(threads, &todo, |image| {
            if cancel.is_cancelled() {
                return;
            }
            let answer = (
                OcrCache::pixel_key(image),
                engine.recognize(image, language),
            );
            answers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(answer);
            on_read(read.fetch_add(1, Ordering::Relaxed) + 1);
        });
        self.prepared = answers
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .into_iter()
            .collect();
    }

    /// Text of an already prepared image (PDF image objects and rendered pages).
    pub fn image(
        &mut self,
        image: &OcrImage,
        cancel: &CancelToken,
        doc: &mut Document,
    ) -> Result<Option<String>> {
        cancel.check()?;
        let key = OcrCache::pixel_key(image);
        if let Some(hit) = self.cache.get(&key) {
            return Ok(hit);
        }
        let answer = self.prepared.remove(&key);
        let text = self.run(image, answer, doc)?;
        self.cache.insert(key, text.clone());
        Ok(text)
    }

    /// True (with a one-time warning) once the per-document engine-call limit is used up.
    fn limit_reached(&self, doc: &mut Document) -> bool {
        let reached = self.calls >= MAX_OCR_IMAGES;
        if reached {
            doc.warn_once(Warning::OcrLimit {
                limit: MAX_OCR_IMAGES,
            });
        }
        reached
    }

    /// Asks the engine, unless `answer` is there already. Only cancellation is an error; an engine
    /// failure becomes a warning.
    fn run(
        &mut self,
        image: &OcrImage,
        answer: Option<std::result::Result<String, OcrError>>,
        doc: &mut Document,
    ) -> Result<Option<String>> {
        if self.limit_reached(doc) {
            return Ok(None);
        }
        self.calls += 1;
        match answer.unwrap_or_else(|| self.engine.recognize(image, &self.language)) {
            Ok(text) => Ok(clean_text(&text)),
            Err(OcrError::Cancelled) => Err(ConvertError::Cancelled),
            Err(error) => {
                doc.warn_once(Warning::OcrFailed {
                    reason: error.to_string(),
                });
                Ok(None)
            }
        }
    }
}

/// Calls `work` for every item on `threads` threads. A panic in one reaches the caller.
fn in_parallel<T: Sync>(threads: usize, items: &[T], work: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads.min(items.len()) {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    work(item);
                }
            });
        }
    });
}

/// Unifies line endings, trims the end of every line and the whole text; `None` if empty.
pub fn clean_text(text: &str) -> Option<String> {
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let joined = unified
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::ocr::test_render::png_bytes;
    use crate::ocr::{MockEngine, OcrError, MOCK_TEXT};

    fn ocr_with(engine: &Arc<MockEngine>) -> DocumentOcr {
        let options = ConvertOptions {
            ocr: Some(engine.clone() as Arc<dyn OcrEngine>),
            ..ConvertOptions::default()
        };
        DocumentOcr::new(&options).unwrap()
    }

    #[test]
    fn off_without_an_engine() {
        assert!(DocumentOcr::new(&ConvertOptions::default()).is_none());
    }

    #[test]
    fn identical_images_are_recognized_once() {
        let engine = Arc::new(MockEngine::default());
        let mut ocr = ocr_with(&engine);
        let mut doc = Document::default();
        let cancel = CancelToken::new();
        let png = png_bytes(20, 20, [0, 0, 0, 255]);
        for _ in 0..2 {
            let text = ocr.image_bytes(&png, &cancel, &mut doc).unwrap();
            assert_eq!(text.as_deref(), Some(MOCK_TEXT));
        }
        let pixels = crate::ocr::decode(&png).unwrap().unwrap();
        ocr.image(&pixels, &cancel, &mut doc).unwrap();
        ocr.image(&pixels, &cancel, &mut doc).unwrap();
        assert_eq!(engine.calls(), 2);
        assert!(doc.warnings.is_empty());
        assert_eq!(ocr.engine_name(), "mock");
    }

    #[test]
    fn engine_failures_warn_once_and_keep_going() {
        let engine = Arc::new(MockEngine::failing(OcrError::Engine("boom".into())));
        let mut ocr = ocr_with(&engine);
        let mut doc = Document::default();
        let cancel = CancelToken::new();
        assert_eq!(
            ocr.image_bytes(&png_bytes(20, 20, [0; 4]), &cancel, &mut doc)
                .unwrap(),
            None
        );
        assert_eq!(
            ocr.image_bytes(&png_bytes(21, 20, [0; 4]), &cancel, &mut doc)
                .unwrap(),
            None
        );
        assert_eq!(
            doc.warnings,
            [Warning::OcrFailed {
                reason: "OCR failed: boom".into()
            }]
        );
    }

    #[test]
    fn unreadable_images_warn_once_without_calling_the_engine() {
        let engine = Arc::new(MockEngine::default());
        let mut ocr = ocr_with(&engine);
        let mut doc = Document::default();
        let cancel = CancelToken::new();
        assert_eq!(ocr.image_bytes(b"junk", &cancel, &mut doc).unwrap(), None);
        assert_eq!(ocr.image_bytes(b"junk2", &cancel, &mut doc).unwrap(), None);
        assert_eq!(doc.warnings, [Warning::OcrImagesSkipped]);
        assert_eq!(engine.calls(), 0);
    }

    #[test]
    fn cancellation_is_checked_before_each_image() {
        let engine = Arc::new(MockEngine::default());
        let mut ocr = ocr_with(&engine);
        let cancel = CancelToken::new();
        cancel.cancel();
        let err = ocr
            .image_bytes(
                &png_bytes(20, 20, [0; 4]),
                &cancel,
                &mut Document::default(),
            )
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Cancelled);
        assert_eq!(engine.calls(), 0);
    }

    #[test]
    fn an_engine_reporting_cancellation_cancels_the_conversion() {
        let engine = Arc::new(MockEngine::failing(OcrError::Cancelled));
        let mut ocr = ocr_with(&engine);
        let mut doc = Document::default();
        let err = ocr
            .image_bytes(&png_bytes(20, 20, [0; 4]), &CancelToken::new(), &mut doc)
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Cancelled);
        assert!(doc.warnings.is_empty());
    }

    /// Reads several images at once and answers with their width.
    #[derive(Default)]
    struct Widths {
        calls: AtomicUsize,
        now: AtomicUsize,
        most: AtomicUsize,
    }
    impl OcrEngine for Widths {
        fn name(&self) -> &'static str {
            "widths"
        }
        fn parallel(&self) -> usize {
            3
        }
        fn recognize(
            &self,
            image: &OcrImage,
            _: &OcrLanguage,
        ) -> std::result::Result<String, OcrError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(30));
            self.now.fetch_sub(1, Ordering::SeqCst);
            if image.width() == 13 {
                return Err(OcrError::Engine("13".into()));
            }
            Ok(image.width().to_string())
        }
    }

    fn blank(width: u32) -> OcrImage {
        OcrImage::new(width, 1, vec![0; width as usize * 4]).unwrap()
    }

    #[test]
    fn prepared_images_give_the_same_answers_with_the_same_calls() {
        let images: Vec<OcrImage> = [10, 11, 10, 13, 14, 15].map(blank).into();
        let read = |prepare: bool| {
            let engine = Arc::new(Widths::default());
            let options = ConvertOptions {
                ocr: Some(engine.clone() as Arc<dyn OcrEngine>),
                ..ConvertOptions::default()
            };
            let mut ocr = DocumentOcr::new(&options).unwrap();
            let mut doc = Document::default();
            let cancel = CancelToken::new();
            let most_read = AtomicUsize::new(0);
            if prepare {
                let all: Vec<&OcrImage> = images.iter().collect();
                ocr.prepare(&all, &cancel, &|n| {
                    most_read.fetch_max(n, Ordering::SeqCst);
                });
                assert_eq!(most_read.into_inner(), 5);
                assert_eq!(engine.most.load(Ordering::SeqCst), 3);
            }
            let texts: Vec<_> = images
                .iter()
                .map(|image| ocr.image(image, &cancel, &mut doc).unwrap())
                .collect();
            (
                texts,
                doc.warnings,
                ocr.calls,
                engine.calls.load(Ordering::SeqCst),
            )
        };
        let one_by_one = read(false);
        assert_eq!(one_by_one.0[2].as_deref(), Some("10"));
        assert_eq!((one_by_one.0[3].as_ref(), one_by_one.3), (None, 5));
        assert_eq!(read(true), one_by_one);
    }

    #[test]
    fn preparing_keeps_to_the_limit_and_stops_when_cancelled() {
        let engine = Arc::new(Widths::default());
        let options = ConvertOptions {
            ocr: Some(engine.clone() as Arc<dyn OcrEngine>),
            ..ConvertOptions::default()
        };
        let mut ocr = DocumentOcr::new(&options).unwrap();
        ocr.calls = MAX_OCR_IMAGES - 2;
        let images: Vec<OcrImage> = (20..26).map(blank).collect();
        let all: Vec<&OcrImage> = images.iter().collect();
        let cancel = CancelToken::new();
        cancel.cancel();
        ocr.prepare(&all, &cancel, &|_| {});
        assert_eq!(engine.calls.load(Ordering::SeqCst), 0);
        ocr.prepare(&all, &CancelToken::new(), &|_| {});
        assert_eq!(engine.calls.load(Ordering::SeqCst), 2);
        let mut doc = Document::default();
        let texts: Vec<_> = images
            .iter()
            .map(|image| ocr.image(image, &CancelToken::new(), &mut doc).unwrap())
            .collect();
        assert_eq!(texts.iter().flatten().count(), 2);
        assert_eq!(engine.calls.load(Ordering::SeqCst), 2);
        assert_eq!(doc.warnings.len(), 1);
    }

    #[test]
    fn ocr_stops_after_the_per_document_image_limit() {
        let engine = Arc::new(MockEngine::default());
        let mut ocr = ocr_with(&engine);
        let mut doc = Document::default();
        let cancel = CancelToken::new();
        let png = |n: u32| png_bytes(20 + n % 500, 20 + n / 500, [0, 0, 0, 255]);
        for n in 0..MAX_OCR_IMAGES as u32 {
            ocr.image_bytes(&png(n), &cancel, &mut doc).unwrap();
        }
        assert_eq!(engine.calls(), MAX_OCR_IMAGES);
        assert!(doc.warnings.is_empty());
        // A cache hit still answers.
        assert!(ocr
            .image_bytes(&png(0), &cancel, &mut doc)
            .unwrap()
            .is_some());
        let over = ocr.image_bytes(&png(5000), &cancel, &mut doc).unwrap();
        assert_eq!(over, None);
        // Over the limit nothing is decoded: junk bytes give the limit warning, not a decode one.
        assert_eq!(ocr.image_bytes(b"junk", &cancel, &mut doc).unwrap(), None);
        ocr.image_bytes(&png(5001), &cancel, &mut doc).unwrap();
        assert_eq!(engine.calls(), MAX_OCR_IMAGES);
        assert_eq!(
            doc.warnings,
            [Warning::OcrLimit {
                limit: MAX_OCR_IMAGES
            }]
        );
    }

    #[test]
    fn clean_text_unifies_line_endings_and_trims() {
        assert_eq!(clean_text("  a \r\nb\r\r").as_deref(), Some("a\nb"));
        assert_eq!(clean_text(" \n \t"), None);
    }
}
