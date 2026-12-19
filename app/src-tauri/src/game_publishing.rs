use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use base64::{engine::general_purpose, Engine as _};
use growl_core::Manifest;
use growl_payments::parse_usd;
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const MAX_COVER_BYTES: u64 = 512 * 1024;
const MAX_GAME_FILES: usize = 20_000;
const MAX_GAME_BYTES: u64 = 128 * 1024 * 1024 * 1024;
const MAX_PRICE_USD_MICROS: u64 = 1_000_000_000_000;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePublicationInput {
    pub title: String,
    pub price_usd: String,
    pub cover_path: String,
    pub directory_path: Option<String>,
    pub file_paths: Vec<String>,
    pub entry_path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFileInfo {
    pub path: String,
    pub size: u64,
}

struct SourceFile {
    path: String,
    source: PathBuf,
    size: u64,
}

pub struct PreparedGame {
    pub manifest: Manifest,
    pub archive_path: PathBuf,
}

pub fn inspect(
    directory_path: Option<&str>,
    file_paths: &[String],
) -> Result<Vec<SourceFileInfo>, String> {
    let (_, files) = collect_sources(directory_path, file_paths)?;
    Ok(files
        .into_iter()
        .map(|file| SourceFileInfo { path: file.path, size: file.size })
        .collect())
}

pub fn prepare(data_dir: &Path, input: GamePublicationInput) -> Result<PreparedGame, String> {
    let title = input.title.trim();
    if title.is_empty() || title.len() > 128 || title.chars().any(char::is_control) {
        return Err("Game title must contain 1–128 printable characters".into());
    }
    let price_usd_micros = parse_usd(&input.price_usd).map_err(|error| error.to_string())?;
    if price_usd_micros > MAX_PRICE_USD_MICROS {
        return Err("Game price is too large".into());
    }
    let cover = read_cover(Path::new(&input.cover_path))?;
    let (_, files) = collect_sources(input.directory_path.as_deref(), &input.file_paths)?;
    let entry_path = input.entry_path.replace('\\', "/");
    if !files.iter().any(|file| file.path == entry_path) {
        return Err("The selected launch file does not belong to the game package".into());
    }

    let games_dir = data_dir.join("games");
    fs::create_dir_all(&games_dir).map_err(|error| error.to_string())?;
    let temporary_path = games_dir.join(format!(".publishing-{}.zip", random_hex()));
    let result = build_package(
        &temporary_path,
        &games_dir,
        title,
        price_usd_micros,
        cover,
        entry_path,
        &files,
    );
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

fn collect_sources(
    directory_path: Option<&str>,
    file_paths: &[String],
) -> Result<(PathBuf, Vec<SourceFile>), String> {
    let (root, mut files) = if let Some(directory) = directory_path {
        if !file_paths.is_empty() {
            return Err("Choose either a game directory or individual files".into());
        }
        let root = fs::canonicalize(directory).map_err(|error| error.to_string())?;
        if !root.is_dir() {
            return Err("Selected game source is not a directory".into());
        }
        let mut files = Vec::new();
        collect_directory(&root, &root, &mut files)?;
        (root, files)
    } else {
        if file_paths.is_empty() {
            return Err("Select a game directory or one or more game files".into());
        }
        let mut paths = Vec::with_capacity(file_paths.len());
        for value in file_paths {
            let path = fs::canonicalize(value).map_err(|error| error.to_string())?;
            if !path.is_file() {
                return Err(format!("Game file is not available: {}", path.display()));
            }
            paths.push(path);
        }
        let mut root = paths[0]
            .parent()
            .ok_or_else(|| "Game file has no parent directory".to_owned())?
            .to_path_buf();
        for path in paths.iter().skip(1) {
            while !path.starts_with(&root) {
                root = root
                    .parent()
                    .ok_or_else(|| "Game files have no common parent directory".to_owned())?
                    .to_path_buf();
            }
        }
        let mut files = Vec::with_capacity(paths.len());
        for source in paths {
            files.push(source_file(&root, &source)?);
        }
        (root, files)
    };

    files.sort_by(|left, right| left.path.cmp(&right.path));
    let mut names = HashSet::new();
    let mut total_size = 0_u64;
    for file in &files {
        if !names.insert(file.path.clone()) {
            return Err(format!("Duplicate game file path: {}", file.path));
        }
        total_size = total_size.checked_add(file.size).ok_or_else(|| "Game is too large".to_owned())?;
    }
    if files.is_empty() || files.len() > MAX_GAME_FILES || total_size > MAX_GAME_BYTES {
        return Err(format!(
            "Game must contain 1–{MAX_GAME_FILES} files and no more than 128 GiB"
        ));
    }
    Ok((root, files))
}

fn collect_directory(root: &Path, directory: &Path, files: &mut Vec<SourceFile>) -> Result<(), String> {
    if files.len() > MAX_GAME_FILES {
        return Err("Game contains too many files".into());
    }
    let mut entries = fs::read_dir(directory)
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_directory(root, &entry.path(), files)?;
        } else if file_type.is_file() {
            files.push(source_file(root, &entry.path())?);
        }
    }
    Ok(())
}

fn source_file(root: &Path, source: &Path) -> Result<SourceFile, String> {
    let relative = source
        .strip_prefix(root)
        .map_err(|_| "Game file escapes its source directory".to_owned())?;
    let mut components = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(value) => components.push(value.to_string_lossy().into_owned()),
            _ => return Err("Game file path contains unsupported components".into()),
        }
    }
    let path = components.join("/");
    if path.is_empty() {
        return Err("Game contains an empty file path".into());
    }
    let size = fs::metadata(source).map_err(|error| error.to_string())?.len();
    Ok(SourceFile { path, source: source.to_path_buf(), size })
}

#[allow(clippy::too_many_arguments)]
fn build_package(
    temporary_path: &Path,
    games_dir: &Path,
    title: &str,
    price_usd_micros: u64,
    cover: String,
    entry_path: String,
    files: &[SourceFile],
) -> Result<PreparedGame, String> {
    let archive = fs::File::create(temporary_path).map_err(|error| error.to_string())?;
    let mut zip = ZipWriter::new(archive);
    for file in files {
        let options = file_options(&file.source)?;
        zip.start_file(format!("game/{}", file.path), options)
            .map_err(|error| error.to_string())?;
        let mut source = fs::File::open(&file.source).map_err(|error| error.to_string())?;
        io::copy(&mut source, &mut zip).map_err(|error| error.to_string())?;
    }
    let archive = zip.finish().map_err(|error| error.to_string())?;
    archive.sync_all().map_err(|error| error.to_string())?;

    let mut manifest = Manifest::from_file(temporary_path).map_err(|error| error.to_string())?;
    manifest.name = format!("{}.zip", archive_stem(title));
    manifest.product = Some(title.to_owned());
    manifest.content_version = Some(1);
    manifest.price_usd_micros = Some(price_usd_micros);
    manifest.cover = Some(cover);
    manifest.entry_path = Some(entry_path);
    manifest.product_type = Some("game".into());
    manifest.platforms = vec![current_platform().into()];
    manifest.validate().map_err(|error| error.to_string())?;

    let archive_path = games_dir.join(format!("{}.zip", manifest.root_hash));
    if archive_path.exists() {
        fs::remove_file(temporary_path).map_err(|error| error.to_string())?;
    } else {
        fs::rename(temporary_path, &archive_path).map_err(|error| error.to_string())?;
    }
    Ok(PreparedGame { manifest, archive_path })
}

fn file_options(path: &Path) -> Result<SimpleFileOptions, String> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path).map_err(|error| error.to_string())?.permissions().mode();
        return Ok(options.unix_permissions(mode & 0o777));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(options.unix_permissions(0o644))
    }
}

fn read_cover(path: &Path) -> Result<String, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_COVER_BYTES {
        return Err("Cover must be a non-empty PNG, JPEG or WebP image up to 512 KiB".into());
    }
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']) {
        "image/png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return Err("Cover must be a PNG, JPEG or WebP image".into());
    };
    Ok(format!("data:{mime};base64,{}", general_purpose::STANDARD.encode(bytes)))
}

fn current_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn archive_stem(title: &str) -> String {
    let stem = title
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .take(80)
        .collect::<String>();
    let stem = stem.trim_matches('_');
    if stem.is_empty() { "game".to_owned() } else { stem.to_owned() }
}

fn random_hex() -> String {
    let mut bytes = [0_u8; 8];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn fixture() -> PathBuf {
        let directory = std::env::temp_dir().join(format!("growl-game-publish-{}", random_hex()));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn packages_directory_structure_and_marketplace_metadata() {
        let directory = fixture();
        let source = directory.join("source");
        let binary = source.join("bin/start.sh");
        let data = source.join("assets/data.bin");
        let cover = directory.join("cover.png");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::create_dir_all(data.parent().unwrap()).unwrap();
        fs::write(&binary, "#!/bin/sh\nexit 0\n").unwrap();
        fs::write(&data, b"game data").unwrap();
        fs::write(&cover, [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']).unwrap();

        let listed = inspect(Some(source.to_string_lossy().as_ref()), &[]).unwrap();
        assert_eq!(listed.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["assets/data.bin", "bin/start.sh"]);
        let prepared = prepare(
            &directory,
            GamePublicationInput {
                title: "Test Game".into(),
                price_usd: "4.99".into(),
                cover_path: cover.to_string_lossy().into_owned(),
                directory_path: Some(source.to_string_lossy().into_owned()),
                file_paths: vec![],
                entry_path: "bin/start.sh".into(),
            },
        )
        .unwrap();

        assert_eq!(prepared.manifest.product.as_deref(), Some("Test Game"));
        assert_eq!(prepared.manifest.price_usd_micros, Some(4_990_000));
        assert_eq!(prepared.manifest.entry_path.as_deref(), Some("bin/start.sh"));
        assert!(prepared.manifest.cover.as_deref().unwrap().starts_with("data:image/png;base64,"));
        prepared.manifest.validate().unwrap();
        let archive = fs::File::open(&prepared.archive_path).unwrap();
        let mut zip = zip::ZipArchive::new(archive).unwrap();
        assert_eq!(zip.len(), 2);
        let mut contents = String::new();
        zip.by_name("game/bin/start.sh").unwrap().read_to_string(&mut contents).unwrap();
        assert!(contents.starts_with("#!/bin/sh"));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn rejects_duplicate_names_and_invalid_cover() {
        let directory = fixture();
        let first = directory.join("game.bin");
        let other = directory.join("other");
        let second = other.join("game.bin");
        let cover = directory.join("cover.png");
        fs::create_dir(&other).unwrap();
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();
        fs::write(&cover, b"not an image").unwrap();

        let result = prepare(
            &directory,
            GamePublicationInput {
                title: "Test Game".into(),
                price_usd: "1".into(),
                cover_path: cover.to_string_lossy().into_owned(),
                directory_path: None,
                file_paths: vec![
                    first.to_string_lossy().into_owned(),
                    second.to_string_lossy().into_owned(),
                ],
                entry_path: "game.bin".into(),
            },
        );
        assert!(result.is_err());
        fs::remove_dir_all(directory).ok();
    }
}
