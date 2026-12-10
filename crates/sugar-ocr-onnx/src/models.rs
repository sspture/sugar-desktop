use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::OcrUnavailable;

pub const DETECTOR_FILE: &str = "det.onnx";
pub const RECOGNIZER_FILE: &str = "rec.onnx";
pub const DICTIONARY_FILE: &str = "ppocr_keys_v1.txt";
pub const RUNTIME_FILE: &str = "onnxruntime.dll";

const MODEL_LIMIT: u64 = 128 * 1024 * 1024;
const DICTIONARY_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelHashes {
    pub detector: [u8; 32],
    pub recognizer: [u8; 32],
    pub dictionary: [u8; 32],
    pub runtime: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedFile {
    pub path: PathBuf,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelConfig {
    pub detector: CheckedFile,
    pub recognizer: CheckedFile,
    pub dictionary: CheckedFile,
    pub runtime: CheckedFile,
    prefer_directml: bool,
}

impl ModelConfig {
    /// Load an explicitly supplied PP-OCR bundle. Hashes should come from the
    /// trusted model distribution, independently of the files being checked.
    pub fn from_directory(directory: impl AsRef<Path>, hashes: ModelHashes) -> Self {
        let directory = directory.as_ref();
        let file = |name, sha256| CheckedFile {
            path: directory.join(name),
            sha256,
        };
        Self {
            detector: file(DETECTOR_FILE, hashes.detector),
            recognizer: file(RECOGNIZER_FILE, hashes.recognizer),
            dictionary: file(DICTIONARY_FILE, hashes.dictionary),
            runtime: file(RUNTIME_FILE, hashes.runtime),
            prefer_directml: false,
        }
    }

    pub fn prefer_directml(mut self) -> Self {
        self.prefer_directml = true;
        self
    }

    #[cfg(windows)]
    pub(crate) fn directml_runtime(&self) -> Option<CheckedFile> {
        if !self.prefer_directml {
            return None;
        }
        let directory = self.runtime.path.parent()?.join("directml");
        const BINARIES: [(&str, [u8; 32]); 3] = [
            (
                RUNTIME_FILE,
                [
                    0x8b, 0x08, 0xb1, 0x43, 0x01, 0xea, 0xc0, 0xd1, 0x44, 0xe2, 0x41, 0xb9, 0x1b,
                    0xfd, 0x34, 0x20, 0x48, 0xd8, 0x63, 0x06, 0x0b, 0x20, 0x48, 0xa7, 0x28, 0x0b,
                    0xac, 0x48, 0x2f, 0x4e, 0x70, 0x10,
                ],
            ),
            (
                "DirectML.dll",
                [
                    0x7e, 0x64, 0xaa, 0xb3, 0x09, 0x90, 0xe4, 0xb7, 0x72, 0x75, 0x17, 0x19, 0xa4,
                    0x22, 0x90, 0x30, 0x4d, 0x75, 0x02, 0xc9, 0x9e, 0x75, 0xae, 0x81, 0x64, 0x52,
                    0x9d, 0x75, 0xb3, 0x5c, 0x42, 0xf1,
                ],
            ),
            (
                "onnxruntime_providers_shared.dll",
                [
                    0x08, 0x73, 0x5f, 0x44, 0x1f, 0xb1, 0x7d, 0x0d, 0x0c, 0x85, 0x23, 0x24, 0x2d,
                    0x4d, 0x72, 0x34, 0xf3, 0x81, 0xd5, 0xa4, 0x56, 0xa8, 0x4f, 0xd0, 0xce, 0x84,
                    0x30, 0x14, 0xbc, 0xd2, 0x16, 0x5b,
                ],
            ),
        ];
        let checked = BINARIES.map(|(name, sha256)| CheckedFile {
            path: directory.join(name),
            sha256,
        });
        for file in &checked {
            file.check(MODEL_LIMIT).ok()?;
        }
        let [runtime, ..] = checked;
        Some(runtime)
    }

    /// Check availability, all four hashes, and the Paddle dictionary format.
    /// Does not load a DLL or start ONNX inference.
    pub fn verify(&self) -> Result<(), OcrUnavailable> {
        self.checked_models().map(|_| ())
    }

    pub(crate) fn checked_models(&self) -> Result<VerifiedModels, OcrUnavailable> {
        let detector = self.detector.check(MODEL_LIMIT)?;
        let recognizer = self.recognizer.check(MODEL_LIMIT)?;
        let dictionary = dictionary(&self.dictionary.check(DICTIONARY_LIMIT)?)?;
        let runtime_path = self
            .runtime
            .path
            .canonicalize()
            .map_err(|error| io_error(&self.runtime.path, &error))?;
        let mut runtime =
            File::open(&runtime_path).map_err(|error| io_error(&runtime_path, &error))?;
        let mut hasher = Sha256::new();
        io::copy(&mut runtime, &mut hasher).map_err(|error| io_error(&runtime_path, &error))?;
        self.runtime.match_hash(hasher.finalize().into())?;
        Ok(VerifiedModels {
            detector,
            recognizer,
            dictionary,
            runtime_path,
        })
    }
}

impl CheckedFile {
    fn match_hash(&self, digest: [u8; 32]) -> Result<(), OcrUnavailable> {
        if digest == self.sha256 {
            Ok(())
        } else {
            Err(OcrUnavailable::HashMismatch {
                path: self.path.clone(),
                expected: self.sha256,
                actual: digest,
            })
        }
    }

    fn check(&self, limit: u64) -> Result<Vec<u8>, OcrUnavailable> {
        let file = File::open(&self.path).map_err(|error| io_error(&self.path, &error))?;
        let mut data = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|error| io_error(&self.path, &error))?;
        if data.is_empty() || data.len() as u64 > limit {
            return Err(OcrUnavailable::InvalidFileSize(self.path.clone()));
        }
        self.match_hash(Sha256::digest(&data).into())?;
        Ok(data)
    }
}

fn io_error(path: &Path, error: &io::Error) -> OcrUnavailable {
    if error.kind() == io::ErrorKind::NotFound {
        OcrUnavailable::MissingFile(path.to_owned())
    } else {
        OcrUnavailable::ReadFailed {
            path: path.to_owned(),
            kind: error.kind(),
        }
    }
}

fn dictionary(data: &[u8]) -> Result<Vec<String>, OcrUnavailable> {
    let text = std::str::from_utf8(data).map_err(|_| OcrUnavailable::InvalidDictionary)?;
    let mut symbols: Vec<String> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::to_owned)
        .collect();
    // Paddle CTC inserts index 0; the unknown or skipped blank never becomes text.
    if symbols.is_empty()
        || symbols.len() > 65_536
        || symbols
            .iter()
            .any(|symbol| symbol.is_empty() || symbol.chars().any(char::is_control))
    {
        return Err(OcrUnavailable::InvalidDictionary);
    }
    let distinct = symbols.iter().collect::<std::collections::HashSet<_>>();
    if distinct.len() != symbols.len() {
        return Err(OcrUnavailable::InvalidDictionary);
    }
    if !symbols.iter().any(|symbol| symbol == " ") {
        symbols.push(" ".to_owned());
    }
    symbols.insert(0, String::new());
    Ok(symbols)
}

pub(crate) struct VerifiedModels {
    pub detector: Vec<u8>,
    pub recognizer: Vec<u8>,
    pub dictionary: Vec<String>,
    pub runtime_path: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_adds_ctc_blank_and_shared_space() {
        assert_eq!(
            dictionary("\u{feff}识\r\n圖\r\n/\r\n".as_bytes()).unwrap(),
            ["", "识", "圖", "/", " "]
        );
        assert_eq!(dictionary(b"X\n \n").unwrap(), ["", "X", " "]);
        assert!(matches!(
            dictionary(b"x\nx"),
            Err(OcrUnavailable::InvalidDictionary)
        ));
        assert!(matches!(
            dictionary(b"x\n\ny"),
            Err(OcrUnavailable::InvalidDictionary)
        ));
    }
}
