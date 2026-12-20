use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sugar_assets::Assets;
use sugar_ocr_onnx::{
    DETECTOR_FILE, DICTIONARY_FILE, LocalOcr, ModelConfig, ModelHashes, OcrUnavailable,
    RECOGNIZER_FILE, RUNTIME_FILE,
};

use crate::settings::write_json_atomic;

const DEFAULT_DIAGNOSTICS_DIRECTORY: &str = r"D:\友纪战力巡查终端\diagnostics";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopWatchdog {
    Pause,
    #[default]
    RestartRound,
    AdbRestart,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopBasis {
    #[default]
    Consecutive,
    QualifiedSaves,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunLimit {
    pub basis: StopBasis,
    pub count: u16,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OcrHashes {
    detector: String,
    recognizer: String,
    dictionary: String,
    runtime: String,
}

impl OcrHashes {
    fn portable_default() -> Self {
        // V5 Mobile detector, CN Tiny round-3 recognizer, and its paired dictionary.
        // The 6,904 lines become 6,906 CTC classes after inserting blank and space.
        Self {
            detector: "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d".into(),
            recognizer: sugar_ocr_onnx::CN_TINY_R3_SHA256.into(),
            dictionary: "c5cbe34ef40c29c4df07ed012bf96569cb69a2d2a01a07027e9f13cb832bd9cd".into(),
            runtime: "c0926f3b9a7f166e13630f600d78c155562d808936ca3c3a9e0449c755ec7e39".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopPreferences {
    pub assets_path: Option<PathBuf>,
    pub adb_path: String,
    pub mumu_home: Option<PathBuf>,
    pub ld_home: Option<PathBuf>,
    pub diagnostics_directory: Option<PathBuf>,
    pub ocr_directory: Option<PathBuf>,
    pub ocr_hashes: OcrHashes,
    pub watchdog: DesktopWatchdog,
    pub protect_qualified_on_stall: bool,
    pub stop_basis: StopBasis,
    pub complete_rounds: u16,
}

impl Default for DesktopPreferences {
    fn default() -> Self {
        Self {
            assets_path: None,
            adb_path: "adb".into(),
            mumu_home: None,
            ld_home: None,
            diagnostics_directory: None,
            ocr_directory: None,
            ocr_hashes: OcrHashes::default(),
            watchdog: DesktopWatchdog::default(),
            protect_qualified_on_stall: true,
            stop_basis: StopBasis::default(),
            complete_rounds: 0,
        }
    }
}

impl DesktopPreferences {
    pub(crate) fn set_run_limit(&mut self, limit: RunLimit) {
        self.complete_rounds = limit.count;
        self.stop_basis = limit.basis;
    }

    pub fn run_limit(&self) -> RunLimit {
        RunLimit {
            basis: self.stop_basis,
            count: self.complete_rounds,
        }
    }

    fn validate(mut self) -> Result<Self, String> {
        self.adb_path = self.adb_path.trim().to_owned();
        if self.adb_path.is_empty() {
            self.adb_path = "adb".into();
        }
        if self.adb_path.chars().any(char::is_control) {
            return Err("ADB 路径包含无效字符".into());
        }
        self.assets_path = nonempty_path(self.assets_path);
        self.ocr_directory = nonempty_path(self.ocr_directory);
        self.diagnostics_directory = nonempty_path(self.diagnostics_directory);
        if self.diagnostics_directory.as_deref() == Some(Path::new(DEFAULT_DIAGNOSTICS_DIRECTORY)) {
            self.diagnostics_directory = None;
        }
        if self
            .diagnostics_directory
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err("截图诊断目录须为绝对路径，例如 D:\\友纪战力巡查终端\\diagnostics".into());
        }
        for (label, hash) in [
            ("det.onnx", &mut self.ocr_hashes.detector),
            ("rec.onnx", &mut self.ocr_hashes.recognizer),
            ("ppocr_keys_v1.txt", &mut self.ocr_hashes.dictionary),
            ("onnxruntime.dll", &mut self.ocr_hashes.runtime),
        ] {
            *hash = hash.trim().to_ascii_lowercase();
            if !hash.is_empty() && hex_sha256(hash).is_none() {
                return Err(format!("{label} 的 SHA-256 必须为 64 位十六进制"));
            }
        }
        Ok(self)
    }

    pub fn diagnostic_path(&self) -> PathBuf {
        self.diagnostics_directory.clone().unwrap_or_else(|| {
            std::env::current_exe().ok().map_or_else(
                || PathBuf::from("diagnostics"),
                |exe| exe.with_file_name("diagnostics"),
            )
        })
    }

    pub fn models(&self) -> Result<Option<ModelConfig>, String> {
        let Some(directory) = &self.ocr_directory else {
            return Ok(None);
        };
        let parse =
            |hash: &str, name| hex_sha256(hash).ok_or_else(|| format!("{name} 缺少 SHA-256"));
        Ok(Some(
            ModelConfig::from_directory(
                directory,
                ModelHashes {
                    detector: parse(&self.ocr_hashes.detector, DETECTOR_FILE)?,
                    recognizer: parse(&self.ocr_hashes.recognizer, RECOGNIZER_FILE)?,
                    dictionary: parse(&self.ocr_hashes.dictionary, DICTIONARY_FILE)?,
                    runtime: parse(&self.ocr_hashes.runtime, RUNTIME_FILE)?,
                },
            )
            .prefer_directml(),
        ))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PreferencesView {
    pub(crate) preferences: DesktopPreferences,
    effective_assets: Option<PathBuf>,
    asset_error: Option<String>,
    data_directory: PathBuf,
    effective_diagnostics: PathBuf,
    ocr: OcrView,
    acceptance_read_only: bool,
}

#[derive(Clone, Debug, Serialize)]
struct OcrView {
    state: &'static str,
    detail: String,
    files: [OcrFileView; 4],
}

#[derive(Clone, Debug, Serialize)]
struct OcrFileView {
    key: &'static str,
    name: &'static str,
    path: Option<PathBuf>,
    status: &'static str,
    sha256: Option<String>,
}

pub struct PlatformStore {
    path: PathBuf,
    root: PathBuf,
    defaults: Vec<PathBuf>,
    portable_ocr: Option<PathBuf>,
    acceptance_read_only: bool,
    prefs: Mutex<DesktopPreferences>,
    assets: Mutex<Option<CachedAssets>>,
}

struct CachedAssets {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
    assets: Arc<Assets>,
}

impl PlatformStore {
    pub(crate) fn for_executable(
        root: PathBuf,
        executable: &Path,
        resources: Option<PathBuf>,
        acceptance_read_only: bool,
    ) -> Result<Self, String> {
        Self::open(
            root,
            default_asset_paths(executable, resources),
            executable.parent().map(|dir| dir.join("models/ppocr")),
            acceptance_read_only,
        )
    }

    pub fn open(
        root: PathBuf,
        defaults: Vec<PathBuf>,
        portable_ocr: Option<PathBuf>,
        acceptance_read_only: bool,
    ) -> Result<Self, String> {
        fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        let path = root.join("desktop.json");
        let prefs = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<DesktopPreferences>(&bytes)
                .map_err(|error| format!("无法读取 {}，文件保持原样。{error}", path.display()))?
                .validate()?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => DesktopPreferences::default(),
            Err(error) => return Err(format!("无法读取 {}。{error}", path.display())),
        };
        Ok(Self {
            path,
            root,
            defaults,
            portable_ocr,
            acceptance_read_only,
            prefs: Mutex::new(prefs),
            assets: Mutex::new(None),
        })
    }

    pub fn preferences(&self) -> Result<DesktopPreferences, String> {
        let mut prefs = self
            .prefs
            .lock()
            .map(|prefs| prefs.clone())
            .map_err(|_| "无法读取桌面设置")?;
        if prefs.ocr_directory.is_none()
            && let Some(directory) = &self.portable_ocr
            && [
                DETECTOR_FILE,
                RECOGNIZER_FILE,
                DICTIONARY_FILE,
                RUNTIME_FILE,
            ]
            .iter()
            .all(|name| directory.join(name).is_file())
        {
            prefs.ocr_directory = Some(directory.clone());
            prefs.ocr_hashes = OcrHashes::portable_default();
        }
        Ok(prefs)
    }

    pub fn save(&self, prefs: DesktopPreferences) -> Result<PreferencesView, String> {
        let mut prefs = prefs.validate()?;
        // Saving unrelated settings should keep a detected bundle relocatable.
        if prefs.ocr_directory.is_some()
            && prefs.ocr_directory == self.portable_ocr
            && prefs.ocr_hashes == OcrHashes::portable_default()
        {
            prefs.ocr_directory = None;
            prefs.ocr_hashes = OcrHashes::default();
        }
        let mut active = self.prefs.lock().map_err(|_| "无法保存桌面设置")?;
        prefs.mumu_home.clone_from(&active.mumu_home);
        prefs.ld_home.clone_from(&active.ld_home);
        self.write_preferences(&prefs)?;
        *active = prefs;
        drop(active);
        self.view()
    }

    fn write_preferences(&self, prefs: &DesktopPreferences) -> Result<(), String> {
        let encoded = serde_json::to_vec_pretty(prefs).map_err(|error| error.to_string())?;
        write_json_atomic(&self.path, &encoded)
    }

    pub fn set_mumu_home(&self, path: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
        let path = path
            .map(|path| {
                if !path.is_absolute() {
                    return Err("请填写 MuMu 安装目录的完整路径。");
                }
                sugar_driver::MuMuInstallation::discover_at(&path)
                    .map(|installation| installation.root().to_owned())
                    .map_err(|error| match error {
                        sugar_driver::DriverError::BackendUnavailable("mumu-cli.exe") => {
                            "未找到 MuMu 管理工具，请检查安装目录。"
                        }
                        _ => "MuMu 安装目录不存在或无法访问。",
                    })
            })
            .transpose()?;
        self.save_emulator_directory(path, |prefs| &mut prefs.mumu_home)
    }

    pub fn set_ld_home(&self, path: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
        let path = path
            .map(|path| {
                sugar_driver::LdInstallation::discover(Some(&path))
                    .map(|installation| installation.root().to_owned())
                    .map_err(|error| match error {
                        sugar_driver::DriverError::BackendUnavailable("LDPlayer manager") => {
                            "未找到雷电管理工具，请检查安装目录。"
                        }
                        _ => "雷电安装目录无效，请选择包含雷电主程序的完整路径。",
                    })
            })
            .transpose()?;
        self.save_emulator_directory(path, |prefs| &mut prefs.ld_home)
    }

    fn save_emulator_directory(
        &self,
        path: Option<PathBuf>,
        field: impl FnOnce(&mut DesktopPreferences) -> &mut Option<PathBuf>,
    ) -> Result<Option<PathBuf>, String> {
        let mut active = self.prefs.lock().map_err(|_| "无法保存桌面设置")?;
        let mut updated = active.clone();
        field(&mut updated).clone_from(&path);
        self.write_preferences(&updated)?;
        *active = updated;
        Ok(path)
    }

    pub fn asset_path(&self, prefs: &DesktopPreferences) -> Option<PathBuf> {
        prefs
            .assets_path
            .clone()
            .or_else(|| self.defaults.iter().find(|path| path.is_file()).cloned())
    }

    pub fn assets(&self, prefs: &DesktopPreferences) -> Result<(PathBuf, Arc<Assets>), String> {
        let path = self
            .asset_path(prefs)
            .ok_or("找不到 runtime-data.zip，请在桌面设置选择文件")?;
        let metadata =
            fs::metadata(&path).map_err(|error| format!("无法读取 {}。{error}", path.display()))?;
        let modified = metadata.modified().ok();
        let len = metadata.len();
        let mut cache = self.assets.lock().map_err(|_| "无法访问运行资源")?;
        if let Some(item) = cache.as_ref()
            && item.path == path
            && item.len == len
            && item.modified == modified
            && modified.is_some()
        {
            return Ok((path, Arc::clone(&item.assets)));
        }
        let assets = Arc::new(
            Assets::load_runtime(&path).map_err(|error| format!("运行资源校验失败。{error:#}"))?,
        );
        *cache = Some(CachedAssets {
            path: path.clone(),
            modified,
            len,
            assets: Arc::clone(&assets),
        });
        Ok((path, assets))
    }

    pub fn view(&self) -> Result<PreferencesView, String> {
        let preferences = self.preferences()?;
        let effective_assets = self.asset_path(&preferences);
        let asset_error = self.assets(&preferences).err();
        let ocr = probe_ocr(&preferences);
        let effective_diagnostics = preferences.diagnostic_path();
        Ok(PreferencesView {
            preferences,
            effective_assets,
            asset_error,
            data_directory: self.root.clone(),
            effective_diagnostics,
            ocr,
            acceptance_read_only: self.acceptance_read_only,
        })
    }
}

pub fn default_asset_paths(executable: &Path, resource_directory: Option<PathBuf>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(parent) = executable.parent() {
        paths.push(parent.join("resources/runtime-data.zip"));
        if let Some(resources) = resource_directory {
            paths.push(resources.join("runtime-data.zip"));
            paths.push(resources.join("resources/runtime-data.zip"));
        }
    }
    paths
}

fn nonempty_path(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|path| !path.as_os_str().is_empty())
}

fn hex_sha256(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut hash = [0; 32];
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(hash)
}

fn probe_ocr(pref: &DesktopPreferences) -> OcrView {
    let configured = pref.ocr_directory.as_ref();
    let files = [
        ("detector", DETECTOR_FILE, pref.ocr_hashes.detector.as_str()),
        (
            "recognizer",
            RECOGNIZER_FILE,
            pref.ocr_hashes.recognizer.as_str(),
        ),
        (
            "dictionary",
            DICTIONARY_FILE,
            pref.ocr_hashes.dictionary.as_str(),
        ),
        ("runtime", RUNTIME_FILE, pref.ocr_hashes.runtime.as_str()),
    ]
    .map(|(key, name, expected)| {
        let path = configured.map(|dir| dir.join(name));
        let status = match &path {
            None => ("missing", None),
            Some(path) if !path.is_file() => ("missing", None),
            Some(_) if expected.is_empty() => ("hash_missing", None),
            Some(path) => match File::open(path).and_then(|mut source| {
                if source.metadata()?.len() > 256 * 1024 * 1024 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "OCR file exceeds size limit",
                    ));
                }
                let mut digest = Sha256::new();
                io::copy(&mut source, &mut digest)?;
                Ok(format!("{:x}", digest.finalize()))
            }) {
                Ok(digest) if digest == expected => ("verified", Some(digest)),
                Ok(digest) => ("mismatch", Some(digest)),
                Err(_) => ("error", None),
            },
        };
        OcrFileView {
            key,
            name,
            path,
            status: status.0,
            sha256: status.1,
        }
    });
    let (state, detail) = if configured.is_none() {
        ("unconfigured", "未配置本地模型".into())
    } else if files.iter().all(|file| file.status == "verified") {
        match pref.models() {
            Ok(Some(model)) => {
                let provider = LocalOcr::load(&model);
                match provider.unavailable_reason() {
                    None => (
                        "ready",
                        format!(
                            "模型已校验 · OCR 后端 {}",
                            provider.backend_name().unwrap_or("CPU")
                        ),
                    ),
                    Some(OcrUnavailable::RuntimeConflict(_)) => (
                        "restartRequired",
                        "当前软件已使用不同哈希的 ONNX Runtime。请重启软件后重新连接。".into(),
                    ),
                    Some(error) => ("invalid", format!("模型无法加载。{error}")),
                }
            }
            Ok(None) => ("unconfigured", "未配置本地模型".into()),
            Err(error) => ("invalid", error),
        }
    } else {
        ("invalid", "本地模型尚未通过文件和 SHA-256 校验".into())
    };
    OcrView {
        state,
        detail,
        files,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mumu_directory_is_validated_and_kept_separate_from_other_preferences() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("数据");
        let install = temp.path().join("MuMu 中文目录");
        let shell = install.join("nx_main");
        fs::create_dir_all(&shell).unwrap();
        fs::write(shell.join("mumu-cli.exe"), []).unwrap();
        let open = || PlatformStore::open(root.clone(), Vec::new(), None, true).unwrap();
        let store = open();
        let before = store.preferences().unwrap();
        assert_eq!(before.mumu_home, None);
        let saved = store.set_mumu_home(Some(shell)).unwrap();
        assert_eq!(saved, Some(install.canonicalize().unwrap()));
        assert!(store.set_mumu_home(Some(temp.path().to_owned())).is_err());
        assert_eq!(store.preferences().unwrap().mumu_home, saved);
        let ld_install = temp.path().join("雷电 中文目录");
        fs::create_dir(&ld_install).unwrap();
        for name in ["dnplayer.exe", "ldconsole.exe"] {
            fs::write(ld_install.join(name), []).unwrap();
        }
        assert_eq!(before.ld_home, None);
        let ld_saved = store.set_ld_home(Some(ld_install.clone())).unwrap();
        assert_eq!(ld_saved, Some(ld_install.canonicalize().unwrap()));
        assert!(store.set_ld_home(Some(temp.path().to_owned())).is_err());
        store
            .save(DesktopPreferences {
                adb_path: "custom-adb".into(),
                ..before
            })
            .unwrap();
        let reopened = open();
        assert_eq!(reopened.preferences().unwrap().mumu_home, saved);
        assert_eq!(reopened.preferences().unwrap().ld_home, ld_saved);
        assert_eq!(reopened.preferences().unwrap().adb_path, "custom-adb");
        reopened.set_mumu_home(None).unwrap();
        assert_eq!(open().preferences().unwrap().mumu_home, None);
        assert_eq!(open().preferences().unwrap().ld_home, ld_saved);
        reopened.set_ld_home(None).unwrap();
        assert_eq!(open().preferences().unwrap().ld_home, None);
        assert_eq!(open().preferences().unwrap().adb_path, "custom-adb");
    }

    #[test]
    fn default_is_safe_and_preferences_round_trip_atomically() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_owned();
        let store = PlatformStore::open(root.clone(), Vec::new(), None, true).unwrap();
        let initial = store.view().unwrap();
        assert_eq!(initial.preferences.watchdog, DesktopWatchdog::RestartRound);
        assert!(initial.preferences.protect_qualified_on_stall);
        assert_eq!(
            initial.effective_diagnostics,
            std::env::current_exe()
                .unwrap()
                .with_file_name("diagnostics")
        );
        let prior_default = DesktopPreferences {
            diagnostics_directory: Some(PathBuf::from(DEFAULT_DIAGNOSTICS_DIRECTORY)),
            ..DesktopPreferences::default()
        }
        .validate()
        .unwrap();
        assert_eq!(
            prior_default.diagnostic_path(),
            initial.effective_diagnostics
        );
        let old: DesktopPreferences = serde_json::from_str(r#"{"adb_path":"adb"}"#).unwrap();
        assert_eq!(old.diagnostic_path(), initial.effective_diagnostics);
        assert!(old.protect_qualified_on_stall);
        assert!(initial.acceptance_read_only);
        assert_eq!(initial.ocr.state, "unconfigured");
        let saved = DesktopPreferences {
            adb_path: " adb-custom ".into(),
            diagnostics_directory: Some(root.join("custom-diagnostics")),
            watchdog: DesktopWatchdog::Pause,
            protect_qualified_on_stall: false,
            ..DesktopPreferences::default()
        };
        store.save(saved).unwrap();
        let again = PlatformStore::open(root.clone(), Vec::new(), None, true).unwrap();
        assert_eq!(again.preferences().unwrap().adb_path, "adb-custom");
        assert!(!again.preferences().unwrap().protect_qualified_on_stall);
        assert_eq!(
            again.preferences().unwrap().diagnostic_path(),
            root.join("custom-diagnostics")
        );
        let relative = DesktopPreferences {
            diagnostics_directory: Some(PathBuf::from("relative")),
            ..DesktopPreferences::default()
        };
        assert!(again.save(relative).is_err());
        assert_eq!(
            again.preferences().unwrap().watchdog,
            DesktopWatchdog::Pause
        );
    }

    #[test]
    fn hash_view_distinguishes_missing_manifest_and_mismatch() {
        let directory = tempfile::tempdir().unwrap();
        let mut pref = DesktopPreferences {
            ocr_directory: Some(directory.path().to_owned()),
            ..DesktopPreferences::default()
        };
        fs::write(directory.path().join(DETECTOR_FILE), b"mock model").unwrap();
        assert_eq!(probe_ocr(&pref).files[0].status, "hash_missing");
        pref.ocr_hashes.detector = "00".repeat(32);
        let view = probe_ocr(&pref);
        assert_eq!(view.files[0].status, "mismatch");
        assert_eq!(view.files[1].status, "missing");
        assert_eq!(view.state, "invalid");
    }

    #[test]
    fn auto_detect_prefers_portable_bundle_and_explicit_override_is_preserved() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sugar-desktop.exe");
        let candidates = default_asset_paths(&path, None);
        fs::create_dir_all(candidates[0].parent().unwrap()).unwrap();
        fs::write(&candidates[0], b"exists").unwrap();
        let app = PlatformStore::open(
            directory.path().join("data"),
            candidates.clone(),
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            app.asset_path(&DesktopPreferences::default()),
            Some(candidates[0].clone())
        );
        let preferred = directory.path().join("custom/missing.zip");
        assert_eq!(
            app.asset_path(&DesktopPreferences {
                assets_path: Some(preferred.clone()),
                ..DesktopPreferences::default()
            }),
            Some(preferred)
        );
    }

    #[test]
    fn portable_ocr_requires_a_complete_bundle_and_checks_the_pinned_hashes() {
        let temp = tempfile::tempdir().unwrap();
        let bundled = temp.path().join("models/ppocr");
        fs::create_dir_all(&bundled).unwrap();
        let root = temp.path().join("data");
        let store =
            PlatformStore::open(root.clone(), Vec::new(), Some(bundled.clone()), true).unwrap();
        for file in [DETECTOR_FILE, RECOGNIZER_FILE, DICTIONARY_FILE] {
            fs::write(bundled.join(file), b"altered").unwrap();
        }
        assert_eq!(store.view().unwrap().ocr.state, "unconfigured");
        fs::write(bundled.join(RUNTIME_FILE), b"altered").unwrap();

        let detected = store.view().unwrap();
        assert_eq!(detected.preferences.ocr_directory.as_ref(), Some(&bundled));
        assert_eq!(
            detected.preferences.ocr_hashes,
            OcrHashes::portable_default()
        );
        assert_eq!(detected.ocr.state, "invalid");
        assert!(
            detected
                .ocr
                .files
                .iter()
                .all(|file| file.status == "mismatch")
        );
        store.save(detected.preferences).unwrap();
        let saved: DesktopPreferences =
            serde_json::from_slice(&fs::read(root.join("desktop.json")).unwrap()).unwrap();
        assert!(saved.ocr_directory.is_none());

        let custom = temp.path().join("custom");
        let view = store
            .save(DesktopPreferences {
                ocr_directory: Some(custom.clone()),
                ocr_hashes: OcrHashes {
                    recognizer: "11".repeat(32),
                    dictionary: "22".repeat(32),
                    ..OcrHashes::portable_default()
                },
                ..DesktopPreferences::default()
            })
            .unwrap();
        assert_eq!(view.preferences.ocr_directory, Some(custom));
        assert_eq!(view.preferences.ocr_hashes.recognizer, "11".repeat(32));
        assert_eq!(view.preferences.ocr_hashes.dictionary, "22".repeat(32));
    }

    #[test]
    #[ignore = "requires the extracted portable bundle"]
    fn extracted_bundle_loads_the_pinned_ocr_without_manual_preferences() {
        let executable = PathBuf::from(
            std::env::var_os("SUGAR_TEST_PORTABLE_EXE")
                .expect("set SUGAR_TEST_PORTABLE_EXE to the extracted executable"),
        )
        .canonicalize()
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let bundled = executable.parent().unwrap().join("models/ppocr");
        let store = PlatformStore::open(
            temp.path().to_owned(),
            default_asset_paths(&executable, None),
            Some(bundled.clone()),
            true,
        )
        .unwrap();
        let view = store.view().unwrap();
        assert_eq!(view.asset_error, None);
        assert_eq!(view.preferences.ocr_directory, Some(bundled));
        assert_eq!(view.ocr.state, "ready", "{}", view.ocr.detail);
        assert!(view.ocr.files.iter().all(|file| file.status == "verified"));
        assert!(!temp.path().join("desktop.json").exists());
    }
}
