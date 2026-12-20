use super::*;

#[derive(Clone, Copy, Deserialize)]
pub(crate) struct Cleanup {
    pub logs: bool,
    pub automatic: bool,
    pub manual: bool,
    pub collection: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CleanupResult {
    pub removed_files: usize,
    pub failures: Vec<String>,
    pub logs_cleared: bool,
    #[serde(skip)]
    pub(crate) unfinished: Vec<String>,
}

// Check every component, including junctions on the configured parent directory.
pub(crate) fn managed_directory(dir: &Path) -> io::Result<bool> {
    for path in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if path.as_os_str().is_empty() {
            continue;
        }
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && !redirected(&meta) => (),
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "不是普通目录，未清理 {}",
                    path.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

pub(crate) fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn regular(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || redirected(&meta) {
        bail!("不是普通文件，未清理 {}", path.display());
    }
    Ok(())
}

impl Store {
    pub(crate) fn clean(&self, scope: Cleanup) -> CleanupResult {
        let mut result = CleanupResult::default();
        if scope.automatic || scope.collection {
            let attempt = (|| -> Result<()> {
                if !managed_directory(&self.directory)? {
                    return Ok(());
                }
                let lock = self.directory.join(".lock");
                if fs::symlink_metadata(&lock).is_ok() {
                    regular(&lock)?;
                }
                let _guard = self.lock()?;
                for entry in fs::read_dir(&self.directory)? {
                    let entry = entry?;
                    let id = entry.file_name();
                    if let Some(id) = id.to_str().filter(|id| valid_id(id))
                        && let Err(e) = self.clean_record(id, scope, &mut result)
                    {
                        result.failures.push(format!("诊断 {id} · {e}"));
                    }
                }
                Ok(())
            })();
            if let Err(e) = attempt {
                result.failures.push(e.to_string());
            }
        }
        if scope.manual
            && let Err(e) = self.clean_manual(&mut result)
        {
            result.failures.push(e.to_string());
        }
        result
    }

    fn clean_record(&self, id: &str, scope: Cleanup, result: &mut CleanupResult) -> Result<()> {
        let dir = self.directory.join(id);
        if !managed_directory(&dir)? {
            return Ok(());
        }
        let manifest = dir.join(MANIFEST);
        regular(&manifest)?;
        let record = self.read(id)?;
        let selected = if record.is_collection() {
            scope.collection
        } else {
            scope.automatic
        };
        if !selected {
            return Ok(());
        }
        let mut files = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == MANIFEST {
                continue;
            }
            let name = name.to_string_lossy();
            if name != "timeline.json"
                && !(0..12).any(|i| name == image_name(i) || name == frame_name(i))
            {
                bail!("包含非诊断文件，已保留 {name}");
            }
            regular(&entry.path())?;
            files.push(entry.path());
        }
        // Keep the manifest readable if any associated file cannot be removed.
        for file in files.into_iter().chain([manifest]) {
            fs::remove_file(file)?;
            result.removed_files += 1;
        }
        if record.last_details["recoveryEpisode"] == true
            && !record.last_details["finishedMs"].is_u64()
        {
            result.unfinished.push(record.id);
        }
        fs::remove_dir(dir)?;
        Ok(())
    }

    fn clean_manual(&self, result: &mut CleanupResult) -> Result<()> {
        let root = self.directory.parent().unwrap();
        if !managed_directory(root)? {
            return Ok(());
        }
        for entry in fs::read_dir(root)? {
            let path = entry?.path();
            let Some((time, index)) = path.file_name().and_then(|s| s.to_str()).and_then(|s| {
                s.strip_prefix("frame-")?
                    .strip_suffix(".json")?
                    .split_once('-')
            }) else {
                continue;
            };
            let (Ok(time), Ok(_)) = (time.parse::<u64>(), index.parse::<u64>()) else {
                continue;
            };
            let attempt = (|| -> Result<()> {
                regular(&path)?;
                let meta: Value = serde_json::from_reader(File::open(&path)?)?;
                if meta["savedAtUnixMs"] != time || !meta["imageSha256"].is_string() {
                    return Ok(());
                }
                let image = path.with_extension("png");
                if !matches!(fs::symlink_metadata(&image), Err(e) if e.kind() == io::ErrorKind::NotFound)
                {
                    regular(&image)?;
                    if format!("{:x}", Sha256::digest(fs::read(&image)?)) != meta["imageSha256"] {
                        bail!("截图内容已变化，已保留");
                    }
                    fs::remove_file(image)?;
                    result.removed_files += 1;
                }
                fs::remove_file(&path)?;
                result.removed_files += 1;
                Ok(())
            })();
            if let Err(e) = attempt {
                result.failures.push(format!("{} · {e}", path.display()));
            }
        }
        Ok(())
    }
}

#[test]
#[cfg(windows)]
fn clear_records_rejects_junctions_above_or_inside_the_archive() {
    use std::os::windows::process::CommandExt;
    let root = tempfile::tempdir().unwrap();
    let external = root.path().join("preserve");
    let link = root.path().join("redirect");
    fs::create_dir(&external).unwrap();
    fs::write(external.join("runtime.jsonl"), b"keep").unwrap();
    let created = std::process::Command::new("powershell.exe")
        .creation_flags(0x08000000)
        .env("TEST_LINK", &link).env("TEST_TARGET", &external)
        .args(["-NoProfile","-Command","New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_TARGET -ErrorAction Stop | Out-Null"])
        .status().unwrap();
    assert!(created.success());
    assert!(managed_directory(&link.join("automatic")).is_err());
    let scope = Cleanup {
        logs: false,
        automatic: true,
        manual: false,
        collection: false,
    };
    assert_eq!(Store::new(link.clone()).clean(scope).failures.len(), 1);
    assert_eq!(fs::read(external.join("runtime.jsonl")).unwrap(), b"keep");
    fs::remove_dir(link).unwrap();
}
