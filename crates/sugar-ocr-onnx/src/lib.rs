//! Local PP-OCR for Sugar's fixed OCR probes. No artifacts are fetched at run time.

mod cache;
mod models;
mod pipeline;

use std::{
    cell::RefCell,
    fmt, io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::Mutex,
};

use ort::{
    session::Session,
    value::{Tensor, TensorElementType, ValueType},
};
use sugar_vision::{Crop, OcrLine, OcrProvider, OcrResult, OcrSite};

use cache::OcrCache;
pub use cache::OcrCacheStats;
use models::VerifiedModels;
pub use models::{
    CheckedFile, DETECTOR_FILE, DICTIONARY_FILE, ModelConfig, ModelHashes, RECOGNIZER_FILE,
    RUNTIME_FILE,
};
use pipeline::{
    ImageTensor, MIN_CONFIDENCE, TextBox, decode_ctc, detector_boxes, detector_tensor,
    recognizer_tensor, site_image, site_result,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OcrUnavailable {
    NotConfigured,
    MissingFile(PathBuf),
    ReadFailed {
        path: PathBuf,
        kind: io::ErrorKind,
    },
    InvalidFileSize(PathBuf),
    HashMismatch {
        path: PathBuf,
        expected: [u8; 32],
        actual: [u8; 32],
    },
    InvalidDictionary,
    RuntimeConflict(PathBuf),
    Runtime(String),
    ModelContract(&'static str),
    Inference(String),
}

impl fmt::Display for OcrUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured => f.write_str("local OCR bundle is not configured"),
            Self::MissingFile(path) => write!(f, "OCR file is missing: {}", path.display()),
            Self::ReadFailed { path, kind } => write!(f, "cannot read {}: {kind}", path.display()),
            Self::InvalidFileSize(path) => write!(f, "invalid OCR file size: {}", path.display()),
            Self::HashMismatch { path, .. } => {
                write!(f, "OCR SHA-256 mismatch: {}", path.display())
            }
            Self::InvalidDictionary => f.write_str("invalid PP-OCR dictionary"),
            Self::RuntimeConflict(path) => write!(
                f,
                "another ONNX Runtime is already initialized: {}",
                path.display()
            ),
            Self::Runtime(error) => write!(f, "ONNX Runtime initialization failed: {error}"),
            Self::ModelContract(model) => write!(f, "unsupported PP-OCR tensor contract: {model}"),
            Self::Inference(error) => write!(f, "PP-OCR inference failed: {error}"),
        }
    }
}

impl std::error::Error for OcrUnavailable {}

/// An owned local provider. Sessions move with the observer and need no shared
/// synchronization during frame processing.
pub struct LocalOcr {
    backend: Result<RefCell<Pipeline>, OcrUnavailable>,
    cache: RefCell<OcrCache>,
}

impl Default for LocalOcr {
    fn default() -> Self {
        Self {
            backend: Err(OcrUnavailable::NotConfigured),
            cache: RefCell::default(),
        }
    }
}

impl LocalOcr {
    pub fn load(config: &ModelConfig) -> Self {
        let backend = catch_unwind(AssertUnwindSafe(|| Pipeline::load(config)))
            .unwrap_or_else(|_| {
                Err(OcrUnavailable::Runtime(
                    "runtime rejected the configured bundle".into(),
                ))
            })
            .map(RefCell::new);
        Self {
            backend,
            cache: RefCell::default(),
        }
    }

    pub fn unavailable_reason(&self) -> Option<&OcrUnavailable> {
        self.backend.as_ref().err()
    }

    pub fn backend_name(&self) -> Option<&'static str> {
        self.backend.as_ref().ok().map(|pipeline| {
            if pipeline.borrow().directml {
                "DirectML"
            } else {
                "CPU"
            }
        })
    }

    pub fn cache_stats(&self) -> OcrCacheStats {
        self.cache.borrow().stats()
    }

    /// Exposes local validation or inference errors for diagnostics. In normal
    /// recognition all such errors fall back to unread OCR evidence.
    pub fn infer(
        &self,
        site: OcrSite,
        crop: Crop<'_>,
    ) -> Result<Option<OcrResult>, OcrUnavailable> {
        let backend = self.backend.as_ref().map_err(Clone::clone)?;
        let key = (site, crop.rect(), crop.content_hash());
        if let Some(cached) = self.cache.borrow_mut().lookup(key) {
            return Ok(cached);
        }
        let mut backend = backend
            .try_borrow_mut()
            .map_err(|_| OcrUnavailable::Inference("recursive OCR request".into()))?;
        let result = catch_unwind(AssertUnwindSafe(|| backend.recognize(site, crop)))
            .unwrap_or_else(|_| {
                Err(OcrUnavailable::Inference(
                    "ONNX Runtime aborted inference".into(),
                ))
            })?;
        self.cache.borrow_mut().insert(key, result.clone());
        Ok(result)
    }
}

impl OcrProvider for LocalOcr {
    fn available(&self) -> bool {
        self.backend.is_ok()
    }

    fn recognize(&self, site: OcrSite, crop: Crop<'_>) -> Option<OcrResult> {
        self.infer(site, crop).ok().flatten()
    }

    fn clear_cache(&self) {
        self.cache.borrow_mut().clear();
    }
}

struct RuntimeIdentity {
    path: PathBuf,
    sha256: [u8; 32],
    _library: libloading::Library,
}
// The selected runtime library is process-global in ort. Serialize installation
// only, so two simultaneously requested bundles cannot silently mix libraries.
static RUNTIME: Mutex<Option<RuntimeIdentity>> = Mutex::new(None);

fn initialize_runtime(path: PathBuf, sha256: [u8; 32]) -> Result<(), OcrUnavailable> {
    let mut configured = RUNTIME
        .lock()
        .map_err(|_| OcrUnavailable::Runtime("prior initialization failed".into()))?;
    if let Some(active) = configured.as_ref() {
        return if active.sha256 == sha256 {
            Ok(())
        } else {
            Err(OcrUnavailable::RuntimeConflict(active.path.clone()))
        };
    }
    // Bootstrap without ort's dynamic loader. An error opening the DLL or
    // resolving its version must not call any uninitialized ORT function.
    // SAFETY: the explicitly configured DLL was verified against its SHA-256.
    #[cfg(windows)]
    let library = unsafe {
        use libloading::os::windows::{
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
        };
        Library::load_with_flags(
            &path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
        .map(libloading::Library::from)
    };
    #[cfg(not(windows))]
    let library = unsafe { libloading::Library::new(&path) };
    let library = library.map_err(|error| OcrUnavailable::Runtime(error.to_string()))?;
    // SAFETY: the export and members use the ONNX Runtime C ABI. Keep the
    // library in RUNTIME for the process lifetime after publishing its table.
    let api = unsafe {
        let entry = library
            .get::<unsafe extern "system" fn() -> *const ort::sys::OrtApiBase>(b"OrtGetApiBase")
            .map_err(|error| OcrUnavailable::Runtime(error.to_string()))?;
        let base = entry()
            .as_ref()
            .ok_or_else(|| OcrUnavailable::Runtime("missing C API base".into()))?;
        (base.GetApi)(ort::MINOR_VERSION).as_ref().ok_or_else(|| {
            OcrUnavailable::Runtime(format!(
                "ONNX Runtime C API {} is unavailable",
                ort::MINOR_VERSION,
            ))
        })?
    };
    if !ort::set_api(api.clone()) {
        return Err(OcrUnavailable::RuntimeConflict(path));
    }
    *configured = Some(RuntimeIdentity {
        path,
        sha256,
        _library: library,
    });
    ort::init().with_name("sugar-local-ocr").commit();
    Ok(())
}

struct Pipeline {
    detector: Session,
    recognizer: Session,
    detector_dims: ImageShape,
    recognizer_dims: ImageShape,
    dictionary: Vec<String>,
    directml: bool,
}

#[derive(Clone, Copy)]
struct ImageShape {
    width: Option<u32>,
    height: Option<u32>,
}

impl ImageShape {
    fn read(session: &Session, model: &'static str) -> Result<Self, OcrUnavailable> {
        let [input] = session.inputs() else {
            return Err(OcrUnavailable::ModelContract(model));
        };
        if session.outputs().len() != 1 {
            return Err(OcrUnavailable::ModelContract(model));
        }
        let ValueType::Tensor {
            ty: TensorElementType::Float32,
            shape,
            ..
        } = input.dtype()
        else {
            return Err(OcrUnavailable::ModelContract(model));
        };
        let [1 | -1, 3, height, width] = **shape else {
            return Err(OcrUnavailable::ModelContract(model));
        };
        let dimension = |value| match value {
            -1 => Ok(None),
            1..=2048 => Ok(Some(value as u32)),
            _ => Err(OcrUnavailable::ModelContract(model)),
        };
        Ok(Self {
            width: dimension(width)?,
            height: dimension(height)?,
        })
    }
}

impl Pipeline {
    fn load(config: &ModelConfig) -> Result<Self, OcrUnavailable> {
        let VerifiedModels {
            detector,
            recognizer,
            dictionary,
            runtime_path,
        } = config.checked_models()?;
        #[cfg(windows)]
        let prefer_gpu = config.directml_runtime().is_some_and(|runtime| {
            runtime
                .path
                .canonicalize()
                .is_ok_and(|path| initialize_runtime(path, runtime.sha256).is_ok())
        });
        #[cfg(not(windows))]
        let prefer_gpu = false;
        if !prefer_gpu {
            initialize_runtime(runtime_path, config.runtime.sha256)?;
        }
        let sessions = |directml| -> Result<_, OcrUnavailable> {
            Ok((
                Self::session(&detector, directml)?,
                Self::session(&recognizer, directml)?,
                directml,
            ))
        };
        // The DirectML runtime also contains the CPU provider, so a failed GPU
        // setup does not attempt to replace the process-global runtime.
        let (detector, recognizer, directml) = sessions(prefer_gpu).or_else(|error| {
            if prefer_gpu {
                sessions(false)
            } else {
                Err(error)
            }
        })?;
        let detector_dims = ImageShape::read(&detector, "detector")?;
        let recognizer_dims = ImageShape::read(&recognizer, "recognizer")?;
        Ok(Self {
            detector,
            recognizer,
            detector_dims,
            recognizer_dims,
            dictionary,
            directml,
        })
    }

    fn session(bytes: &[u8], directml: bool) -> Result<Session, OcrUnavailable> {
        (|| {
            let mut session = Session::builder()?
                .with_no_environment_execution_providers()?
                .with_intra_threads(2)?;
            if directml {
                let provider = ort::ep::DirectML::default().with_performance_preference(
                    ort::ep::directml::PerformancePreference::HighPerformance,
                );
                session = session
                    .with_memory_pattern(false)?
                    .with_parallel_execution(false)?
                    .with_execution_providers([provider.build().error_on_failure()])?;
            }
            session.commit_from_memory(bytes)
        })()
        .map_err(|error: ort::Error| OcrUnavailable::Runtime(error.to_string()))
    }

    fn decode<T>(
        session: &mut Session,
        image: ImageTensor,
        model: &'static str,
        read: impl FnOnce(&[i64], &[f32]) -> T,
    ) -> Result<T, OcrUnavailable> {
        let input = Tensor::from_array((image.shape, image.data))
            .map_err(|error| OcrUnavailable::Inference(error.to_string()))?;
        let output = session
            .run(ort::inputs![input])
            .map_err(|error| OcrUnavailable::Inference(error.to_string()))?;
        let values = output
            .values()
            .next()
            .ok_or(OcrUnavailable::ModelContract(model))?;
        let (shape, tensor) = values
            .try_extract_tensor::<f32>()
            .map_err(|_| OcrUnavailable::ModelContract(model))?;
        Ok(read(shape, tensor))
    }

    fn recognize(
        &mut self,
        site: OcrSite,
        crop: Crop<'_>,
    ) -> Result<Option<OcrResult>, OcrUnavailable> {
        let prepared = site_image(site, crop);
        let single_line = matches!(
            site,
            OcrSite::AffixTag
                | OcrSite::CodexStorage
                | OcrSite::EntryTitle
                | OcrSite::Difficulty
                | OcrSite::DestinyTitle
                | OcrSite::ItemTitle
        );
        let boxes = if single_line {
            vec![TextBox {
                left: 0,
                top: 0,
                right: prepared.width(),
                bottom: prepared.height(),
            }]
        } else {
            let input = detector_tensor(
                &prepared,
                self.detector_dims.width,
                self.detector_dims.height,
            );
            Self::decode(&mut self.detector, input, "detector", |shape, data| {
                detector_boxes(shape, data, prepared.dimensions())
            })?
            .ok_or(OcrUnavailable::ModelContract("detector heatmap"))?
        };
        let mut lines = Vec::new();
        for region in boxes {
            let input = recognizer_tensor(
                &prepared,
                region,
                self.recognizer_dims.width,
                self.recognizer_dims.height.unwrap_or(48),
            );
            let line = Self::decode(&mut self.recognizer, input, "recognizer", |shape, data| {
                decode_ctc(shape, data, &self.dictionary)
            })?;

            if let Some((text, score)) = line
                && score >= MIN_CONFIDENCE
                && !text.trim().is_empty()
            {
                lines.push(OcrLine {
                    text,
                    rect: (!single_line).then(|| region.crop_local(&prepared, crop)),
                });
            }
        }
        Ok(site_result(site, lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        path::Path,
        time::{SystemTime, UNIX_EPOCH},
    };
    use sugar_vision::{Rect, RgbaFrame, Rotation};

    #[test]
    fn unavailable_model_is_safe_for_all_provider_calls() {
        fn is_send<T: Send>() {}
        is_send::<LocalOcr>();
        let provider = LocalOcr::default();
        assert!(!provider.available());
        assert_eq!(
            provider.unavailable_reason(),
            Some(&OcrUnavailable::NotConfigured)
        );

        let frame = RgbaFrame::new(vec![0; 1280 * 720 * 4]).unwrap();
        let crop = frame
            .view(Rotation::Normal, None)
            .crop(Rect {
                x: 5,
                y: 7,
                w: 24,
                h: 18,
            })
            .unwrap();
        assert!(provider.recognize(OcrSite::ShopCredits, crop).is_none());
        assert!(provider.recognize(OcrSite::S1TabooTitle, crop).is_none());
        assert_eq!(
            provider.infer(OcrSite::EventTitle, crop),
            Err(OcrUnavailable::NotConfigured)
        );
    }

    struct ModelFixture(PathBuf);
    impl ModelFixture {
        fn new() -> Self {
            let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!(
                    "ocr-test-{}-{}",
                    std::process::id(),
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
            fs::create_dir_all(&directory).unwrap();
            Self(directory)
        }
    }
    impl Drop for ModelFixture {
        fn drop(&mut self) {
            for file in [
                DETECTOR_FILE,
                RECOGNIZER_FILE,
                DICTIONARY_FILE,
                RUNTIME_FILE,
            ] {
                let _ = fs::remove_file(self.0.join(file));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn bundle_hashes_are_checked_before_any_runtime_is_loaded() {
        let fixture = ModelFixture::new();
        let hash = |data: &[u8]| Sha256::digest(data).into();
        let hashes = ModelHashes {
            detector: hash(b"det-model-fixture"),
            recognizer: hash(b"rec-model-fixture"),
            dictionary: hash("閻犲洤纭祅闁稿繒鐝昻".as_bytes()),
            runtime: hash(b"not a DLL"),
        };
        let cfg = ModelConfig::from_directory(&fixture.0, hashes);
        assert_eq!(
            cfg.verify(),
            Err(OcrUnavailable::MissingFile(cfg.detector.path.clone()))
        );
        fs::write(&cfg.detector.path, b"det-model-fixture").unwrap();
        fs::write(&cfg.recognizer.path, b"incorrect").unwrap();
        assert_eq!(
            cfg.verify(),
            Err(OcrUnavailable::HashMismatch {
                path: cfg.recognizer.path.clone(),
                expected: hashes.recognizer,
                actual: hash(b"incorrect"),
            })
        );
        fs::write(&cfg.recognizer.path, b"rec-model-fixture").unwrap();
        fs::write(&cfg.dictionary.path, "閻犲洤纭祅闁稿繒鐝昻").unwrap();
        fs::write(&cfg.runtime.path, b"not a DLL").unwrap();
        assert_eq!(cfg.verify(), Ok(()));
        // A verified hash identifies the local bytes. It cannot make a fake DLL loadable.
        assert!(matches!(
            LocalOcr::load(&cfg).unavailable_reason(),
            Some(OcrUnavailable::Runtime(_))
        ));
    }

    #[test]
    #[ignore = "requires the four verified offline PP-OCR files in SUGAR_TEST_OCR_MODELS"]
    fn reopens_an_identical_verified_runtime_from_a_second_model_directory() {
        let first = PathBuf::from(std::env::var_os("SUGAR_TEST_OCR_MODELS").unwrap());
        let second = ModelFixture::new();
        let copy_hash = |name: &str| {
            let bytes = fs::read(first.join(name)).unwrap();
            fs::write(second.0.join(name), &bytes).unwrap();
            Sha256::digest(bytes).into()
        };
        let hashes = ModelHashes {
            detector: copy_hash(DETECTOR_FILE),
            recognizer: copy_hash(RECOGNIZER_FILE),
            dictionary: copy_hash(DICTIONARY_FILE),
            runtime: copy_hash(RUNTIME_FILE),
        };
        assert_ne!(first, second.0);
        for root in [&first, &second.0] {
            let provider = LocalOcr::load(&ModelConfig::from_directory(root, hashes));
            assert!(provider.available(), "{:?}", provider.unavailable_reason());
            let frame = RgbaFrame::new(vec![0; 1280 * 720 * 4]).unwrap();
            let crop = frame
                .view(Rotation::Normal, None)
                .crop(Rect {
                    x: 5,
                    y: 7,
                    w: 24,
                    h: 18,
                })
                .unwrap();
            assert!(provider.infer(OcrSite::ShopCredits, crop).is_ok());
        }
    }
}
