//! Builds the deliberately small Steam asset tree from `release/assets.ron`.

#[path = "../asset_pack_format.rs"]
mod asset_pack_format;

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
};

use asset_pack_format::{decode_key, write_pack, PackFile};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const RUNTIME_EXTENSIONS: &[&str] = &["glb", "map", "ogg", "png", "ron", "ttf"];
const PUBLIC_NOTEBOOK_FILES: &[&str] = &[
    "ui/fonts/AtkinsonHyperlegible-Regular.ttf",
    "ui/fonts/AtkinsonHyperlegible-Bold.ttf",
    "ui/fonts/OFL.txt",
];

#[derive(Debug, Deserialize)]
struct Manifest {
    packs: Vec<PackSpec>,
    public: Vec<Rule>,
    #[serde(default)]
    required_files: Vec<String>,
    #[serde(default)]
    required_public_files: Vec<String>,
    ignored: Vec<Rule>,
    ignored_files: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct PackSpec {
    file: String,
    include: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
struct Rule {
    root: String,
    extensions: Vec<String>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("asset packaging failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    let mut manifest_path = PathBuf::from("release/assets.ron");
    let mut output = None;
    let mut verify_only = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--verify-only") => verify_only = true,
            Some("--manifest") => {
                manifest_path = PathBuf::from(args.next().ok_or("--manifest needs a path")?);
            }
            Some("--output") => {
                output = Some(PathBuf::from(args.next().ok_or("--output needs a path")?));
            }
            Some("--help" | "-h") => {
                println!(
                    "Usage: cargo run --release --bin pack-assets -- --output <directory> [--manifest <file>]"
                );
                return Ok(());
            }
            Some(other) => return Err(format!("unknown argument: {other}")),
            None => return Err("arguments must be valid UTF-8".to_string()),
        }
    }
    let output = output.ok_or("missing required --output directory")?;
    let repo_root = env::current_dir().map_err(|error| error.to_string())?;
    let asset_root = repo_root.join("assets");
    if !asset_root.is_dir() {
        return Err(format!(
            "{} is not an assets directory; run the packer from the repository root",
            asset_root.display()
        ));
    }

    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("could not read {}: {error}", manifest_path.display()))?;
    let manifest: Manifest = ron::from_str(&manifest_text)
        .map_err(|error| format!("invalid {}: {error}", manifest_path.display()))?;
    let key = decode_key(
        &env::var("CHEMGAME_ASSET_KEY").map_err(|_| "CHEMGAME_ASSET_KEY is not set".to_string())?,
    )
    .map_err(|error| error.to_string())?;

    // Preview/authoring files can be absent from a clean checkout. Their
    // classification applies if present; only required_files must exist.
    let ignored_files: HashSet<_> = manifest
        .ignored_files
        .iter()
        .map(|path| normalize_manifest_path(path))
        .collect::<Result<_, _>>()?;
    let ignored_by_rule = collect_rules(&asset_root, &manifest.ignored)?;
    let mut ignored = ignored_files;
    ignored.extend(ignored_by_rule);

    let mut classification: HashMap<String, String> = HashMap::new();
    for path in &ignored {
        classification.insert(path.clone(), "ignored".to_string());
    }

    let mut public = collect_rules(&asset_root, &manifest.public)?;
    public.retain(|path| !ignored.contains(path));
    let mut public_audio_count = 0;
    for path in &public {
        classify(&mut classification, path, "public")?;
        if Path::new(path).extension().and_then(|ext| ext.to_str()) == Some("ogg") {
            public_audio_count += 1;
        } else if !PUBLIC_NOTEBOOK_FILES.contains(&path.as_str()) {
            return Err(format!("public asset is not on the credits list: {path}"));
        }
    }

    let mut pack_entries = Vec::with_capacity(manifest.packs.len());
    for pack in &manifest.packs {
        if Path::new(&pack.file)
            .file_name()
            .and_then(|name| name.to_str())
            != Some(pack.file.as_str())
            || !pack.file.ends_with(".cgp")
        {
            return Err(format!("unsafe pack filename: {}", pack.file));
        }
        let mut paths = collect_rules(&asset_root, &pack.include)?;
        paths.retain(|path| !ignored.contains(path));
        for path in &paths {
            classify(&mut classification, path, &pack.file)?;
        }
        pack_entries.push((pack, paths));
    }

    check_required_files(&asset_root, &manifest.required_files, &classification)?;
    check_required_public_files(
        &asset_root,
        &manifest.required_public_files,
        &classification,
    )?;

    let all_files = walk_files(&asset_root)?;
    let unclassified: Vec<_> = all_files
        .iter()
        .filter(|path| {
            let extension = Path::new(path)
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            RUNTIME_EXTENSIONS.contains(&extension.as_str())
                && !classification.contains_key(path.as_str())
        })
        .cloned()
        .collect();
    if !unclassified.is_empty() {
        return Err(format!(
            "runtime-shaped assets are not classified in {}:\n  {}",
            manifest_path.display(),
            unclassified.join("\n  ")
        ));
    }

    let credits_path = repo_root.join("CREDITS.md");
    let credits = fs::read_to_string(&credits_path)
        .map_err(|error| format!("could not read {}: {error}", credits_path.display()))?;
    let count_marker = format!("{public_audio_count} `.ogg` files");
    if !credits.contains(&count_marker) {
        return Err(format!(
            "CREDITS.md does not declare the public audio count ({count_marker})"
        ));
    }
    check_audio_credits(&credits, &manifest.required_public_files)?;

    fs::create_dir_all(&output)
        .map_err(|error| format!("could not create {}: {error}", output.display()))?;
    let mut inventory = std::collections::BTreeMap::<String, String>::new();
    for (pack, paths) in pack_entries {
        let entries = paths
            .iter()
            .map(|path| {
                fs::read(asset_root.join(path))
                    .map(|bytes| (path.clone(), bytes))
                    .map_err(|error| format!("could not read {path}: {error}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let pack_path = output.join(&pack.file);
        if !verify_only && pack_path.exists() {
            fs::remove_file(&pack_path)
                .map_err(|error| format!("could not replace {}: {error}", pack_path.display()))?;
        }
        if !verify_only {
            write_pack(&pack_path, entries.clone(), key).map_err(|error| error.to_string())?;
        }

        // Verify the completed file with the same reader the game uses. This
        // catches truncation, key mismatch and index mistakes before upload.
        let built = PackFile::open(&pack_path, key).map_err(|error| error.to_string())?;
        for (path, expected) in entries {
            let actual = built
                .read(Path::new(&path))
                .map_err(|error| error.to_string())?;
            if actual != expected {
                return Err(format!("post-build verification failed for {path}"));
            }
        }
        inventory.insert(pack.file.clone(), file_hash(&pack_path)?);
        println!("verified {}", pack.file);
    }

    for path in &public {
        let source = asset_root.join(path);
        let destination = output.join("assets").join(path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        if !verify_only {
            fs::copy(&source, &destination).map_err(|error| {
                format!(
                    "could not copy public asset {} to {}: {error}",
                    source.display(),
                    destination.display()
                )
            })?;
        }
        if file_hash(&source)? != file_hash(&destination)? {
            return Err(format!("public asset mismatch: {path}"));
        }
        inventory.insert(format!("assets/{path}"), file_hash(&destination)?);
    }
    if !verify_only {
        fs::copy(&credits_path, output.join("CREDITS.md"))
            .map_err(|error| format!("could not stage CREDITS.md: {error}"))?;
    }
    if file_hash(&credits_path)? != file_hash(&output.join("CREDITS.md"))? {
        return Err("credits mismatch".into());
    }
    inventory.insert("CREDITS.md".into(), file_hash(&output.join("CREDITS.md"))?);
    // Metadata is beside, not inside, the uploadable content directory.
    let inventory_path = output.with_extension("inventory.json");
    if verify_only {
        let expected: std::collections::BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(&inventory_path).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        if expected != inventory {
            return Err("asset inventory changed".into());
        }
    } else {
        fs::write(
            inventory_path,
            serde_json::to_vec_pretty(&inventory).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }

    let source_only = all_files.len().saturating_sub(classification.len());
    println!(
        "staged {} public assets and CREDITS.md; omitted {} authoring/source files",
        public.len(),
        source_only + ignored.len()
    );
    Ok(())
}

fn check_required_files(
    asset_root: &Path,
    required_files: &[String],
    classification: &HashMap<String, String>,
) -> Result<(), String> {
    for path in required_files {
        let path = normalize_manifest_path(path)?;
        if !asset_root.join(&path).is_file() {
            return Err(format!("required runtime asset is missing: {path}"));
        }
        match classification.get(&path).map(String::as_str) {
            Some(pack) if pack.ends_with(".cgp") => {}
            _ => return Err(format!("required runtime asset is not packed: {path}")),
        }
    }
    Ok(())
}

fn file_hash(path: &Path) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)
    ))
}

fn check_required_public_files(
    asset_root: &Path,
    required_files: &[String],
    classification: &HashMap<String, String>,
) -> Result<(), String> {
    for path in required_files {
        let path = normalize_manifest_path(path)?;
        if !asset_root.join(&path).is_file() {
            return Err(format!("required public asset is missing: {path}"));
        }
        if classification.get(&path).map(String::as_str) != Some("public") {
            return Err(format!("required public asset is not public: {path}"));
        }
    }
    Ok(())
}

fn classify(
    classification: &mut HashMap<String, String>,
    path: &str,
    category: &str,
) -> Result<(), String> {
    if let Some(existing) = classification.insert(path.to_string(), category.to_string()) {
        return Err(format!(
            "asset {path} is classified twice ({existing} and {category})"
        ));
    }
    Ok(())
}

fn collect_rules(asset_root: &Path, rules: &[Rule]) -> Result<Vec<String>, String> {
    let mut result = Vec::new();
    for rule in rules {
        let root = normalize_manifest_path(&rule.root)?;
        let full_root = asset_root.join(root);
        if !full_root.is_dir() {
            return Err(format!(
                "manifest root does not exist: {}",
                full_root.display()
            ));
        }
        let extensions: HashSet<_> = rule
            .extensions
            .iter()
            .map(|extension| extension.trim_start_matches('.').to_ascii_lowercase())
            .collect();
        for path in walk_files(&full_root)? {
            let full = full_root.join(path);
            let extension = full
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if extensions.contains(&extension) {
                let relative = full
                    .strip_prefix(asset_root)
                    .map_err(|error| error.to_string())?;
                result.push(path_to_forward_slashes(relative)?);
            }
        }
    }
    result.sort();
    result.dedup();
    Ok(result)
}

fn walk_files(root: &Path) -> Result<Vec<String>, String> {
    fn recurse(root: &Path, current: &Path, out: &mut Vec<String>) -> Result<(), String> {
        let entries = fs::read_dir(current)
            .map_err(|error| format!("could not enumerate {}: {error}", current.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_dir() {
                recurse(root, &path, out)?;
            } else if kind.is_file() {
                out.push(path_to_forward_slashes(
                    path.strip_prefix(root).map_err(|error| error.to_string())?,
                )?);
            }
        }
        Ok(())
    }

    let mut result = Vec::new();
    recurse(root, root, &mut result)?;
    result.sort();
    Ok(result)
}

fn normalize_manifest_path(path: &str) -> Result<String, String> {
    let normalized = path.trim().replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized
            .split('/')
            .any(|part| part.is_empty() || part == "..")
    {
        return Err(format!("unsafe manifest path: {path}"));
    }
    Ok(normalized)
}

fn path_to_forward_slashes(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(|path| path.replace('\\', "/"))
        .ok_or_else(|| format!("path is not valid UTF-8: {}", path.display()))
}

fn check_audio_credits(credits: &str, required: &[String]) -> Result<(), String> {
    for path in required
        .iter()
        .filter(|path| !PUBLIC_NOTEBOOK_FILES.contains(&path.as_str()))
    {
        let name = path
            .strip_prefix("sounds/")
            .ok_or_else(|| format!("public audio is outside sounds/: {path}"))?;
        if !credits
            .lines()
            .any(|row| row.starts_with('|') && row.contains(&format!("`{name}`")))
        {
            return Err(format!(
                "CREDITS.md is missing a required audio credit row: {name}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_audio_stays_public_and_protected_requirements_stay_packed() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let manifest: Manifest = ron::from_str(include_str!("../../release/assets.ron")).unwrap();
        let provenance: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/fulp_audio_sources.json")).unwrap();
        for record in provenance["files"].as_array().unwrap() {
            assert!(manifest
                .required_public_files
                .iter()
                .any(|path| path == record["file"].as_str().unwrap()));
        }
        assert!(check_audio_credits(
            include_str!("../../CREDITS.md"),
            &manifest.required_public_files
        )
        .is_ok());
        let mut classification = HashMap::new();
        for path in &manifest.required_public_files {
            classification.insert(path.clone(), "public".into());
        }
        assert!(check_required_public_files(
            &root,
            &manifest.required_public_files,
            &classification
        )
        .is_ok());
        assert!(
            check_required_files(&root, &manifest.required_public_files, &classification).is_err()
        );
        classification.insert(
            manifest.required_public_files[0].clone(),
            "content_00.cgp".into(),
        );
        assert!(check_required_public_files(
            &root,
            &manifest.required_public_files,
            &classification
        )
        .unwrap_err()
        .contains("not public"));
    }

    #[test]
    fn a_missing_required_public_clip_fails_release_validation() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let missing = vec!["sounds/cult/required-clip-that-does-not-exist.ogg".into()];
        assert!(
            check_required_public_files(&root, &missing, &HashMap::new())
                .unwrap_err()
                .contains("missing")
        );
    }

    #[test]
    fn audio_credit_gate_requires_a_row_even_when_total_count_is_correct() {
        let required = vec!["sounds/sound_test.ogg".into()];
        assert!(check_audio_credits("110 `.ogg` files", &required)
            .unwrap_err()
            .contains("credit row"));
        assert!(check_audio_credits(
            "110 `.ogg` files\n| `sound_test.ogg` | CC BY-SA 3.0 |",
            &required
        )
        .is_ok());
    }
}
