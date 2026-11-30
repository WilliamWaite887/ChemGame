//! OS paths and copy/validate/rename imports. No process environment mutation in tests.
use super::*;
use std::ffi::OsString;

#[derive(Default)]
pub(super) struct PathEnvironment {
    pub override_root: Option<OsString>,
    pub local_app_data: Option<OsString>,
    pub xdg: Option<OsString>,
    pub home: Option<OsString>,
}

pub(super) fn resolve(windows: bool, env: PathEnvironment) -> Result<PathBuf, String> {
    fn absolute(value: Option<OsString>) -> Option<PathBuf> {
        value.map(PathBuf::from).filter(|p| p.is_absolute())
    }
    if let Some(value) = env.override_root {
        return absolute(Some(value))
            .ok_or_else(|| "CHEMGAME_DATA_ROOT must be an absolute path".into());
    }
    let base = if windows {
        absolute(env.local_app_data)
    } else {
        absolute(env.xdg).or_else(|| absolute(env.home).map(|p| p.join(".local/share")))
    };
    base.map(|p| p.join(APP_DATA_DIR)).ok_or_else(|| {
        "No absolute user data directory is available. Set CHEMGAME_DATA_ROOT to a writable absolute directory.".into()
    })
}

pub fn data_root() -> PathBuf {
    // A test app must never touch the player's real files. It opens the same
    // logs, settings and saves the game does, and a test run right after a
    // session truncated that session's ailog.txt (2026-11-29).
    #[cfg(test)]
    if std::env::var_os("CHEMGAME_DATA_ROOT").is_none() {
        return std::env::temp_dir().join("chemgame-tests");
    }
    resolve(
        cfg!(target_os = "windows"),
        PathEnvironment {
            override_root: std::env::var_os("CHEMGAME_DATA_ROOT"),
            local_app_data: std::env::var_os("LOCALAPPDATA"),
            xdg: std::env::var_os("XDG_DATA_HOME"),
            home: std::env::var_os("HOME"),
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
}

fn files(root: &Path) -> Result<Vec<PathBuf>, String> {
    fn linked(path: &Path) -> Result<bool, String> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            Ok(metadata.file_attributes() & 0x400 != 0) // includes junctions
        }
        #[cfg(not(windows))]
        {
            Ok(metadata.file_type().is_symlink())
        }
    }
    if linked(root)? {
        return Err(format!("refusing linked save root {}", root.display()));
    }
    fn walk(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        for entry in std::fs::read_dir(root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if linked(&entry.path())? {
                return Err(format!(
                    "refusing linked save path {}",
                    entry.path().display()
                ));
            }
            if kind.is_dir() {
                walk(&entry.path(), out)?;
            } else if kind.is_file() {
                out.push(entry.path());
            } else {
                return Err(format!("unsupported save entry {}", entry.path().display()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, &mut out)?;
    out.sort();
    Ok(out)
}

pub(super) fn has_signed_files(root: &Path) -> Result<bool, String> {
    if !root.exists() {
        return Ok(false);
    }
    for path in files(root)? {
        if std::fs::read(path)
            .map_err(|e| e.to_string())?
            .starts_with(ENVELOPE_MAGIC)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate(root: &Path) -> Result<(), String> {
    let key = std::fs::read(root.join(INTEGRITY_KEY_FILE)).ok();
    for path in files(root)? {
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        if bytes.starts_with(ENVELOPE_MAGIC) {
            let key: &[u8; TAG_BYTES] = key.as_deref().and_then(|k| k.try_into().ok())
                .ok_or("signed saves have no valid .integrity-key; preserve the source and restore its key")?;
            if let Err(error) = decode_envelope(&bytes, key) {
                let recovery = if path.extension().is_some_and(|e| e == "bak") {
                    path.with_extension("")
                } else {
                    backup_path(&path)
                };
                let valid_recovery = std::fs::read(&recovery).ok().is_some_and(|bytes| {
                    bytes.starts_with(ENVELOPE_MAGIC) && decode_envelope(&bytes, key).is_ok()
                });
                if !valid_recovery {
                    return Err(format!(
                        "{}: {error}; no valid recovery copy",
                        path.display()
                    ));
                }
                eprintln!(
                    "Preserving damaged save {} with valid recovery copy {}",
                    path.display(),
                    recovery.display()
                );
            }
        }
    }
    Ok(())
}

/// Import never writes to a populated destination, and never removes the source.
/// An abandoned staging directory is not a completed import: a retry uses a new one.
pub(super) fn import_tree(source: &Path, destination: &Path) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or("save destination has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let _lock = lock(&destination.with_extension("import.lock"))?;
    if destination.exists() {
        return Err(format!(
            "save destination {} already exists; legacy source {} was preserved",
            destination.display(),
            source.display()
        ));
    }
    validate(source)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let stage = parent.join(format!(".save-import-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&stage).map_err(|e| e.to_string())?;
    let originals = files(source)?;
    for path in &originals {
        let relative = path.strip_prefix(source).map_err(|e| e.to_string())?;
        let target = stage.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let before = std::fs::read(path).map_err(|e| e.to_string())?;
        std::fs::write(&target, &before).map_err(|e| e.to_string())?;
        if std::fs::read(path).map_err(|e| e.to_string())? != before
            || std::fs::read(&target).map_err(|e| e.to_string())? != before
        {
            return Err(
                "legacy saves changed while importing; source and staging preserved".into(),
            );
        }
    }
    if originals != files(source)? {
        return Err("legacy file list changed during import; source and staging preserved".into());
    }
    // Recheck the entire capture, including a file changed after its individual copy.
    for path in &originals {
        let relative = path.strip_prefix(source).map_err(|e| e.to_string())?;
        if std::fs::read(path).map_err(|e| e.to_string())?
            != std::fs::read(stage.join(relative)).map_err(|e| e.to_string())?
        {
            return Err("legacy saves changed during import; source and staging preserved".into());
        }
    }
    validate(&stage)?;
    if destination.exists() {
        return Err("save destination appeared during migration; staging preserved".into());
    }
    std::fs::rename(&stage, destination).map_err(|e| e.to_string())
}

/// Import local preferences once; the Cloud copy is left intact for recovery.
fn import_local_file(from: &Path, to: &Path) -> Result<(), String> {
    if to.exists() {
        return Ok(());
    }
    if !from.is_file() {
        return Ok(());
    }
    let bytes = std::fs::read(from).map_err(|e| e.to_string())?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let temporary = to.with_extension(format!("import-{}-{nonce}", std::process::id()));
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    output
        .write_all(&bytes)
        .and_then(|()| output.sync_all())
        .map_err(|e| e.to_string())?;
    drop(output);
    if std::fs::read(from).map_err(|e| e.to_string())? != bytes {
        return Err("local preferences changed during import; retry on next launch".into());
    }
    // A hard link publishes a complete file without ever replacing an existing
    // destination. An interrupted temporary is harmless and retained for recovery.
    match std::fs::hard_link(&temporary, to) {
        Ok(()) => std::fs::remove_file(temporary).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("cannot finalize local preference import: {e}")),
    }
}

fn lock(path: &Path) -> Result<std::fs::File, String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("cannot write user data at {}: {e}", path.display()))?;
    file.lock().map_err(|e| e.to_string())?;
    Ok(file)
}

pub fn prepare_user_data() -> Result<(), String> {
    let root = data_root();
    std::fs::create_dir_all(&root)
        .map_err(|e| format!("cannot create user data at {}: {e}", root.display()))?;
    let _lock = lock(&root.join(".startup.lock"))?;
    let destination = saves_root();
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut legacy_roots = vec![cwd.clone()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            if parent != cwd {
                legacy_roots.push(parent.to_path_buf());
            }
        }
    }
    for legacy_root in &legacy_roots {
        let legacy = legacy_root.join(SAVES_DIR);
        let marker = root.join(format!(
            ".legacy-import-{:x}",
            Sha256::digest(legacy.as_os_str().as_encoded_bytes())
        ));
        if legacy.is_dir() && legacy != destination && !marker.exists() {
            if destination.exists() {
                eprintln!("Legacy saves at {} were preserved. Existing saves at {} take precedence; import conflicts require manual recovery.", legacy.display(), destination.display());
            } else {
                import_tree(&legacy, &destination)?;
                std::fs::write(&marker, b"Imported legacy saves; original retained.\n")
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    // Flat pre-slot saves retain originals and their signing key/backups too.
    if !destination.exists() {
        import_flat(&cwd, &destination)?;
    }
    for name in ["settings.ron", "last_host.txt"] {
        import_local_file(&destination.join(name), &root.join(name))?;
    }
    Ok(())
}

fn import_flat(source: &Path, destination: &Path) -> Result<(), String> {
    let mut paths = Vec::new();
    for name in [KNOWLEDGE_FILE, PROGRESS_FILE, WORLD_FILE] {
        for path in [source.join(name), backup_path(&source.join(name))] {
            if path.is_file() {
                paths.push(path);
            }
        }
    }
    if paths.is_empty() {
        return Ok(());
    }
    if destination.exists() {
        return Err("flat import destination already exists".into());
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let stage = destination
        .parent()
        .ok_or("missing import parent")?
        .join(format!(".flat-save-import-{nonce}"));
    std::fs::create_dir_all(stage.join(DEFAULT_SLOT)).map_err(|e| e.to_string())?;
    let key = source.join(INTEGRITY_KEY_FILE);
    if key.is_file() {
        paths.push(key);
    }
    let mut captures = Vec::new();
    for path in &paths {
        let name = path.file_name().ok_or("invalid legacy file name")?;
        let target = if name == INTEGRITY_KEY_FILE {
            stage.join(name)
        } else {
            stage.join(DEFAULT_SLOT).join(name)
        };
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        std::fs::write(&target, &bytes).map_err(|e| e.to_string())?;
        captures.push((path, bytes));
    }
    for (path, bytes) in captures {
        if std::fs::read(path).map_err(|e| e.to_string())? != bytes {
            return Err(
                "flat legacy saves changed during import; retry with originals preserved".into(),
            );
        }
    }
    import_tree(&stage, destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flat_signed_import_preserves_key_and_backup_only_recovery() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("chemgame-flat-{nonce}"));
        let source = root.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let key = [7; TAG_BYTES];
        let backup = encode_envelope(b"(old: true)", &key);
        std::fs::write(source.join(INTEGRITY_KEY_FILE), key).unwrap();
        std::fs::write(source.join("save.ron.bak"), &backup).unwrap();
        let destination = root.join("saves");
        import_flat(&source, &destination).unwrap();
        assert_eq!(
            std::fs::read(destination.join(INTEGRITY_KEY_FILE)).unwrap(),
            key
        );
        assert_eq!(
            std::fs::read(destination.join("Chemist/save.ron.bak")).unwrap(),
            backup
        );
        assert!(source.join("save.ron.bak").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }
    fn absolute() -> PathBuf {
        std::env::temp_dir().join("chemgame-path-test")
    }
    #[test]
    fn linux_ignores_windows_environment_and_rejects_relative_xdg() {
        let home = absolute();
        let env = PathEnvironment {
            home: Some(home.clone().into()),
            xdg: Some("relative".into()),
            local_app_data: Some("wrong".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve(false, env).unwrap(),
            home.join(".local/share/ChemGame")
        );
    }
    #[test]
    fn explicit_override_is_exact_and_must_be_absolute() {
        let root = absolute();
        assert_eq!(
            resolve(
                false,
                PathEnvironment {
                    override_root: Some(root.clone().into()),
                    ..Default::default()
                }
            )
            .unwrap(),
            root
        );
        assert!(resolve(
            false,
            PathEnvironment {
                override_root: Some("relative".into()),
                ..Default::default()
            }
        )
        .is_err());
        assert!(resolve(false, PathEnvironment::default()).is_err());
    }
    #[test]
    fn windows_retains_local_app_data_and_xdg_takes_precedence_on_linux() {
        let root = absolute();
        let env = PathEnvironment {
            local_app_data: Some(root.clone().into()),
            ..Default::default()
        };
        assert_eq!(resolve(true, env).unwrap(), root.join("ChemGame"));
        let env = PathEnvironment {
            xdg: Some(root.clone().into()),
            home: Some("unused".into()),
            ..Default::default()
        };
        assert_eq!(resolve(false, env).unwrap(), root.join("ChemGame"));
    }
    #[test]
    fn migration_validates_signatures_and_preserves_sources_and_destinations() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("chemgame-import-{}-{nonce}", std::process::id()));
        let source = root.join("source");
        let dest = root.join("saves");
        std::fs::create_dir_all(source.join("Chemist")).unwrap();
        let key = [9u8; TAG_BYTES];
        let bytes = encode_envelope(b"(value: 1)", &key);
        std::fs::write(source.join("Chemist/save.ron"), &bytes).unwrap();
        assert!(import_tree(&source, &dest).is_err());
        assert!(!dest.exists());
        std::fs::write(source.join(INTEGRITY_KEY_FILE), key).unwrap();
        std::fs::create_dir(root.join(".save-import-interrupted")).unwrap();
        import_tree(&source, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("Chemist/save.ron")).unwrap(), bytes);
        assert!(source.join("Chemist/save.ron").exists());
        std::fs::write(dest.join("sentinel"), b"keep").unwrap();
        assert!(import_tree(&source, &dest).is_err());
        assert_eq!(std::fs::read(dest.join("sentinel")).unwrap(), b"keep");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn migration_keeps_valid_backup_for_damaged_signed_primary() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("chemgame-backup-import-{nonce}"));
        let source = root.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let key = [5u8; TAG_BYTES];
        let valid = encode_envelope(b"(old: true)", &key);
        let mut corrupt = valid.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        std::fs::write(source.join(INTEGRITY_KEY_FILE), key).unwrap();
        std::fs::write(source.join("save.ron"), &corrupt).unwrap();
        std::fs::write(source.join("save.ron.bak"), &valid).unwrap();
        let destination = root.join("destination");
        import_tree(&source, &destination).unwrap();
        assert_eq!(
            std::fs::read(destination.join("save.ron.bak")).unwrap(),
            valid
        );
        assert_eq!(std::fs::read(source.join("save.ron")).unwrap(), corrupt);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn local_preference_import_retries_abandoned_staging_and_preserves_destination() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("chemgame-local-import-{nonce}"));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("legacy.ron");
        let destination = root.join("settings.ron");
        std::fs::write(&source, b"(mouse_sensitivity: 0.5)").unwrap();
        std::fs::write(root.join("settings.import-interrupted"), b"partial").unwrap();
        import_local_file(&source, &destination).unwrap();
        assert_eq!(
            std::fs::read(&source).unwrap(),
            std::fs::read(&destination).unwrap()
        );
        std::fs::write(&destination, b"existing preference").unwrap();
        import_local_file(&source, &destination).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"existing preference");
        std::fs::remove_dir_all(root).unwrap();
    }
}
