use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tt_domain::errors::DomainError;
use tt_domain::models::extension::{
    GuinevereThemeCatalog, GuinevereThemeEntry, GuinevereThemeInstallResult,
};
use zip::ZipArchive;

use super::FileExtensionRepository;
use super::directory_ops::{cleanup_temp_directory, create_temp_directory};

const GUINEVERE_EXTENSION_NAME: &str = "Guinevere-UI-Extension";
const THEMES_SUBDIR: &str = "themes";
const MAX_COMPRESSED_BYTES: usize = 20 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 80 * 1024 * 1024;
const MAX_SINGLE_FILE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 1000;
const MAX_PATH_LEN: usize = 240;
const MAX_METADATA_LEN: usize = 200;
const MAX_THEME_ID_LEN: usize = 80;

const RESERVED_THEME_IDS: &[&str] = &["google-messages", "google-messages-legacy", "template"];
const CANNOT_IMPORT_REASON: &str = "ZIP import requires Guinevere installed for the current user, rather than only globally or through a filesystem link.";

struct StageGuard(Option<PathBuf>);

impl StageGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn path(&self) -> &Path {
        self.0.as_deref().expect("staging directory still active")
    }

    fn commit(&mut self) -> PathBuf {
        self.0.take().expect("staging directory already committed")
    }
}

impl Drop for StageGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            cleanup_temp_directory(&path);
        }
    }
}

struct ValidatedThemePack {
    id: String,
    name: String,
    files: HashMap<String, Vec<u8>>,
}

pub(super) async fn list_guinevere_themes(
    repository: &FileExtensionRepository,
) -> Result<GuinevereThemeCatalog, DomainError> {
    let local_ext = repository.user_extensions_dir.join(GUINEVERE_EXTENSION_NAME);
    let global_themes = repository
        .global_extensions_dir
        .join(GUINEVERE_EXTENSION_NAME)
        .join(THEMES_SUBDIR);

    tokio::task::spawn_blocking(move || list_themes_blocking(&local_ext, &global_themes))
        .await
        .map_err(|error| {
            DomainError::InternalError(format!("Guinevere theme discovery failed: {error}"))
        })?
}

pub(super) async fn install_guinevere_theme(
    repository: &FileExtensionRepository,
    file_name: &str,
    zip_bytes: Vec<u8>,
) -> Result<GuinevereThemeInstallResult, DomainError> {
    let local_ext = repository.user_extensions_dir.join(GUINEVERE_EXTENSION_NAME);
    let global_themes = repository
        .global_extensions_dir
        .join(GUINEVERE_EXTENSION_NAME)
        .join(THEMES_SUBDIR);
    let file_name = file_name.to_string();

    tokio::task::spawn_blocking(move || {
        install_theme_blocking(&local_ext, &global_themes, &file_name, zip_bytes)
    })
    .await
    .map_err(|error| DomainError::InternalError(format!("Guinevere theme import failed: {error}")))?
}

fn can_import_themes(local_ext: &Path) -> bool {
    let Ok(ext_meta) = fs::symlink_metadata(local_ext) else {
        return false;
    };
    if !ext_meta.file_type().is_dir() {
        return false;
    }

    let Ok(manifest_meta) = fs::symlink_metadata(local_ext.join("manifest.json")) else {
        return false;
    };
    if !manifest_meta.file_type().is_file() {
        return false;
    }

    match fs::symlink_metadata(local_ext.join(THEMES_SUBDIR)) {
        Ok(themes_meta) => themes_meta.file_type().is_dir(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn list_themes_blocking(
    local_ext: &Path,
    global_themes: &Path,
) -> Result<GuinevereThemeCatalog, DomainError> {
    let local_themes = local_ext.join(THEMES_SUBDIR);
    let mut themes = BTreeMap::<String, GuinevereThemeEntry>::new();

    for root in [global_themes, local_themes.as_path()] {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(DomainError::InternalError(format!(
                    "Failed to list Guinevere themes in '{}': {error}",
                    root.display()
                )));
            }
        };

        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.starts_with('.') {
                continue;
            }

            let manifest_path = entry.path().join("manifest.json");
            let Ok(raw) = fs::read_to_string(manifest_path) else {
                continue;
            };
            let trimmed = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
            let Ok(manifest) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let name = manifest
                .get("name")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(&id)
                .to_string();

            themes.insert(id.clone(), GuinevereThemeEntry { id, name });
        }
    }

    let can_import = can_import_themes(local_ext);
    Ok(GuinevereThemeCatalog {
        themes: themes.into_values().collect(),
        can_import,
        reason: if can_import {
            String::new()
        } else {
            CANNOT_IMPORT_REASON.to_string()
        },
    })
}

fn install_theme_blocking(
    local_ext: &Path,
    global_themes: &Path,
    file_name: &str,
    zip_bytes: Vec<u8>,
) -> Result<GuinevereThemeInstallResult, DomainError> {
    if !can_import_themes(local_ext) {
        return Err(DomainError::Conflict(
            "Install Guinevere for the current user before importing theme ZIPs.".to_string(),
        ));
    }

    if !Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        return Err(DomainError::InvalidData(
            "Upload a theme ZIP file.".to_string(),
        ));
    }

    let archive_files = read_theme_zip(zip_bytes)?;
    let pack = validate_theme_pack(archive_files, file_name)?;

    let local_themes = local_ext.join(THEMES_SUBDIR);
    for root in [local_themes.as_path(), global_themes] {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(DomainError::InternalError(format!(
                    "Failed to inspect Guinevere themes in '{}': {error}",
                    root.display()
                )));
            }
        };
        for entry in entries.flatten() {
            let existing = entry.file_name().to_string_lossy().into_owned();
            if existing.eq_ignore_ascii_case(&pack.id) {
                return Err(DomainError::Conflict(
                    "A theme with that ID already exists. Existing themes are not overwritten."
                        .to_string(),
                ));
            }
        }
    }

    let stage_path = create_temp_directory(local_ext, "guinevere-import")?;
    let mut stage = StageGuard::new(stage_path);

    for (relative_path, data) in &pack.files {
        let target = stage.path().join(relative_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                DomainError::InternalError(format!(
                    "Failed to create theme directory '{}': {error}",
                    parent.display()
                ))
            })?;
        }
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut file| io::Write::write_all(&mut file, data))
            .map_err(|error| {
                DomainError::InternalError(format!(
                    "Failed to write theme file '{}': {error}",
                    relative_path
                ))
            })?;
    }

    fs::create_dir_all(&local_themes).map_err(|error| {
        DomainError::InternalError(format!(
            "Failed to create Guinevere themes directory '{}': {error}",
            local_themes.display()
        ))
    })?;

    let destination = local_themes.join(&pack.id);
    if destination.exists() {
        return Err(DomainError::Conflict(
            "A theme with that ID already exists. Existing themes are not overwritten.".to_string(),
        ));
    }

    let staged = stage.commit();
    if let Err(error) = fs::rename(&staged, &destination) {
        cleanup_temp_directory(&staged);
        return Err(DomainError::InternalError(format!(
            "Failed to publish Guinevere theme '{}': {error}",
            pack.id
        )));
    }

    Ok(GuinevereThemeInstallResult {
        id: pack.id,
        name: pack.name,
    })
}

fn read_theme_zip(zip_bytes: Vec<u8>) -> Result<HashMap<String, Vec<u8>>, DomainError> {
    if zip_bytes.is_empty() || zip_bytes.len() > MAX_COMPRESSED_BYTES {
        return Err(DomainError::InvalidData(
            "Theme ZIP files must be between 1 byte and 20 MiB.".to_string(),
        ));
    }

    let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).map_err(|_| {
        DomainError::InvalidData("The file is not a readable ZIP archive.".to_string())
    })?;

    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(DomainError::InvalidData(format!(
            "Theme ZIPs may contain at most {MAX_ARCHIVE_ENTRIES} entries."
        )));
    }

    let mut files = HashMap::new();
    let mut seen_lower = HashSet::new();
    let mut total_bytes = 0u64;

    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|error| {
            DomainError::InvalidData(format!(
                "The ZIP archive is damaged, encrypted, or unsupported: {error}"
            ))
        })?;
        if entry.is_symlink() {
            return Err(DomainError::InvalidData(
                "Encrypted files and filesystem links are not supported in theme ZIPs.".to_string(),
            ));
        }

        let raw_name = entry
            .name()
            .map_err(|_| DomainError::InvalidData("Invalid archive path.".to_string()))?
            .into_owned();
        if entry.enclosed_name().is_none() {
            return Err(DomainError::InvalidData("Invalid archive path.".to_string()));
        }

        let normalized = validate_archive_path(&raw_name)?;
        if !seen_lower.insert(normalized.to_ascii_lowercase()) {
            return Err(DomainError::InvalidData(
                "Theme ZIPs cannot contain duplicate or case-conflicting paths.".to_string(),
            ));
        }

        let declared_size = entry.size();
        total_bytes = total_bytes.checked_add(declared_size).ok_or_else(|| {
            DomainError::InvalidData(
                "The expanded theme exceeds the 20 MiB per-file or 80 MiB total limit.".to_string(),
            )
        })?;
        if declared_size > MAX_SINGLE_FILE_BYTES || total_bytes > MAX_EXPANDED_BYTES {
            return Err(DomainError::InvalidData(
                "The expanded theme exceeds the 20 MiB per-file or 80 MiB total limit.".to_string(),
            ));
        }

        if entry.is_dir()
            || raw_name.ends_with('/')
            || normalized.starts_with("__MACOSX/")
            || normalized.rsplit('/').next() == Some(".DS_Store")
        {
            continue;
        }

        let read_limit = declared_size.min(MAX_SINGLE_FILE_BYTES);
        let mut data = Vec::new();
        entry
            .take(read_limit.saturating_add(1))
            .read_to_end(&mut data)
            .map_err(|_| {
                DomainError::InvalidData("The ZIP archive is damaged or unsupported.".to_string())
            })?;
        if (data.len() as u64) > read_limit {
            return Err(DomainError::InvalidData(
                "A ZIP entry exceeds its declared size.".to_string(),
            ));
        }

        files.insert(normalized, data);
    }

    Ok(files)
}

fn validate_archive_path(raw_name: &str) -> Result<String, DomainError> {
    if raw_name.len() > MAX_PATH_LEN
        || raw_name.starts_with('/')
        || raw_name
            .chars()
            .any(|ch| ch < '\u{0020}' || matches!(ch, '\\' | ':' | '?' | '#'))
    {
        return Err(DomainError::InvalidData("Invalid archive path.".to_string()));
    }

    let trimmed = raw_name.strip_suffix('/').unwrap_or(raw_name);
    let mut parts = Vec::new();
    for part in trimmed.split('/') {
        if !is_safe_archive_segment(part) {
            return Err(DomainError::InvalidData("Invalid archive path.".to_string()));
        }
        parts.push(part);
    }

    Ok(parts.join("/"))
}

fn is_safe_archive_segment(part: &str) -> bool {
    if part.is_empty()
        || part == "."
        || part == ".."
        || part.ends_with('.')
        || part.ends_with(' ')
    {
        return false;
    }

    let lower = part.to_ascii_lowercase();
    if matches!(lower.as_str(), ".git" | ".svn" | ".hg") {
        return false;
    }

    let stem = lower.split('.').next().unwrap_or("");
    if matches!(stem, "con" | "prn" | "aux" | "nul") {
        return false;
    }
    if let Some(rest) = stem.strip_prefix("com").or_else(|| stem.strip_prefix("lpt"))
        && rest.len() == 1
        && rest.bytes().all(|b| (b'1'..=b'9').contains(&b))
    {
        return false;
    }

    true
}

fn validate_theme_pack(
    files: HashMap<String, Vec<u8>>,
    file_name: &str,
) -> Result<ValidatedThemePack, DomainError> {
    let manifest_candidates: Vec<&String> = files
        .keys()
        .filter(|name| {
            *name == "manifest.json"
                || (name.ends_with("/manifest.json") && name.matches('/').count() == 1)
        })
        .collect();
    if manifest_candidates.len() != 1 {
        return Err(DomainError::InvalidData(
            "Include one manifest.json at the ZIP root or inside one theme folder.".to_string(),
        ));
    }

    let manifest_path = manifest_candidates[0].clone();
    let prefix = manifest_path
        .strip_suffix("manifest.json")
        .unwrap_or("")
        .to_string();
    if files.keys().any(|name| !name.starts_with(&prefix)) {
        return Err(DomainError::InvalidData(
            "All theme files must be inside the manifest's theme folder.".to_string(),
        ));
    }

    let contents: HashMap<String, Vec<u8>> = files
        .into_iter()
        .map(|(name, data)| (name[prefix.len()..].to_string(), data))
        .collect();

    let manifest_bytes = contents
        .get("manifest.json")
        .ok_or_else(|| DomainError::InvalidData("Theme manifest is missing.".to_string()))?;
    let manifest_text = std::str::from_utf8(manifest_bytes)
        .map_err(|_| DomainError::InvalidData("The theme manifest is not valid JSON.".to_string()))?;
    let manifest_text = manifest_text.strip_prefix('\u{FEFF}').unwrap_or(manifest_text);
    let manifest: Value = serde_json::from_str(manifest_text)
        .map_err(|_| DomainError::InvalidData("The theme manifest is not valid JSON.".to_string()))?;
    let Some(obj) = manifest.as_object() else {
        return Err(DomainError::InvalidData(
            "The theme manifest has an unsupported type.".to_string(),
        ));
    };

    if let Some(theme_type) = obj.get("type") {
        let Some(value) = theme_type.as_str() else {
            return Err(DomainError::InvalidData(
                "The theme manifest has an unsupported type.".to_string(),
            ));
        };
        if !matches!(value, "css" | "html" | "full") {
            return Err(DomainError::InvalidData(
                "The theme manifest has an unsupported type.".to_string(),
            ));
        }
    }

    for key in ["name", "version", "author"] {
        if let Some(value) = obj.get(key) {
            let Some(text) = value.as_str() else {
                return Err(DomainError::InvalidData(
                    "Theme metadata must use strings of at most 200 characters.".to_string(),
                ));
            };
            if text.chars().count() > MAX_METADATA_LEN {
                return Err(DomainError::InvalidData(
                    "Theme metadata must use strings of at most 200 characters.".to_string(),
                ));
            }
        }
    }

    let mut declared = Vec::new();
    if let Some(files_value) = obj.get("files") {
        let Some(files_obj) = files_value.as_object() else {
            return Err(DomainError::InvalidData(
                "The theme manifest does not declare any files.".to_string(),
            ));
        };
        for kind in ["css", "html"] {
            if let Some(list_value) = files_obj.get(kind) {
                let Some(items) = list_value.as_array() else {
                    return Err(DomainError::InvalidData(
                        "Manifest CSS and HTML files must be arrays.".to_string(),
                    ));
                };
                for item in items {
                    let Some(path) = item.as_str() else {
                        return Err(DomainError::InvalidData(
                            "A file declared in the theme manifest is missing or has an invalid path.".to_string(),
                        ));
                    };
                    declared.push(path);
                }
            }
        }
        if let Some(js_value) = files_obj.get("js") {
            let Some(path) = js_value.as_str() else {
                return Err(DomainError::InvalidData(
                    "A file declared in the theme manifest is missing or has an invalid path.".to_string(),
                ));
            };
            declared.push(path);
        }
    }

    if declared.is_empty() {
        return Err(DomainError::InvalidData(
            "The theme manifest does not declare any files.".to_string(),
        ));
    }

    for path in declared {
        let normalized = validate_archive_path(path)?;
        if normalized != path || !contents.contains_key(path) {
            return Err(DomainError::InvalidData(
                "A file declared in the theme manifest is missing or has an invalid path.".to_string(),
            ));
        }
    }

    if let Some(method_value) = obj.get("injectMethod") {
        let Some(method) = method_value.as_str() else {
            return Err(DomainError::InvalidData(
                "Unsupported theme injection method.".to_string(),
            ));
        };
        if !matches!(method, "before" | "after" | "append" | "prepend") {
            return Err(DomainError::InvalidData(
                "Unsupported theme injection method.".to_string(),
            ));
        }
    }

    let id = match obj.get("id") {
        Some(value) => value
            .as_str()
            .ok_or_else(|| {
                DomainError::InvalidData(
                    "Theme IDs must use 1–80 lowercase letters, digits, hyphens, or underscores."
                        .to_string(),
                )
            })?
            .to_string(),
        None => {
            let fallback = if !prefix.is_empty() {
                prefix.strip_suffix('/').unwrap_or(&prefix).to_string()
            } else {
                file_name
                    .strip_suffix(".zip")
                    .or_else(|| file_name.strip_suffix(".ZIP"))
                    .unwrap_or_else(|| {
                        file_name
                            .rsplit_once('.')
                            .map(|(stem, _)| stem)
                            .unwrap_or(file_name)
                    })
                    .to_string()
            };
            derive_theme_id(&fallback)
        }
    };

    if !is_valid_theme_id(&id) {
        return Err(DomainError::InvalidData(
            "Theme IDs must use 1–80 lowercase letters, digits, hyphens, or underscores.".to_string(),
        ));
    }
    if RESERVED_THEME_IDS.contains(&id.as_str()) {
        return Err(DomainError::Conflict(
            "That theme ID is reserved for a bundled theme.".to_string(),
        ));
    }

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(&id)
        .to_string();

    Ok(ValidatedThemePack {
        id,
        name,
        files: contents,
    })
}

fn derive_theme_id(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in input.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-' {
            out.push(ch);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').chars().take(MAX_THEME_ID_LEN).collect()
}

fn is_valid_theme_id(id: &str) -> bool {
    let len = id.len();
    if len == 0 || len > MAX_THEME_ID_LEN {
        return false;
    }
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            let options = SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, options).expect("start_file");
                writer.write_all(data).expect("write_all");
            }
            writer.finish().expect("finish");
        }
        buf.into_inner()
    }

    #[test]
    fn installs_valid_theme_zip_and_lists_it() {
        let temp = tempfile::tempdir().expect("tempdir");
        let user_ext = temp.path().join("local");
        let global_ext = temp.path().join("global");
        let guinevere = user_ext.join(GUINEVERE_EXTENSION_NAME);
        fs::create_dir_all(&guinevere).expect("create guinevere");
        fs::write(guinevere.join("manifest.json"), "{}").expect("write manifest");

        let zip = build_zip(&[
            (
                "my-theme/manifest.json",
                br#"{"id":"my-theme","name":"My Theme","type":"css","files":{"css":["style.css"]}}"#,
            ),
            ("my-theme/style.css", b"body { color: red; }"),
        ]);

        let installed =
            install_theme_blocking(&guinevere, &global_ext.join(GUINEVERE_EXTENSION_NAME).join(THEMES_SUBDIR), "my-theme.zip", zip)
                .expect("install theme");
        assert_eq!(installed.id, "my-theme");
        assert_eq!(installed.name, "My Theme");

        let catalog =
            list_themes_blocking(&guinevere, &global_ext.join(GUINEVERE_EXTENSION_NAME).join(THEMES_SUBDIR))
                .expect("list themes");
        assert!(catalog.can_import);
        assert_eq!(catalog.themes.len(), 1);
        assert_eq!(catalog.themes[0].id, "my-theme");
    }

    #[test]
    fn rejects_reserved_id_and_traversal_paths() {
        let reserved = build_zip(&[
            (
                "manifest.json",
                br#"{"id":"google-messages","type":"css","files":{"css":["style.css"]}}"#,
            ),
            ("style.css", b"body{}"),
        ]);
        let files = read_theme_zip(reserved).expect("read zip");
        assert!(matches!(
            validate_theme_pack(files, "gm.zip"),
            Err(DomainError::Conflict(_))
        ));

        let bad_path = build_zip(&[("../evil.css", b"x")]);
        assert!(matches!(
            read_theme_zip(bad_path),
            Err(DomainError::InvalidData(_))
        ));
    }
}
