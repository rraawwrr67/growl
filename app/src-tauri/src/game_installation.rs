use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use zip::ZipArchive;

const MAX_INSTALLED_FILES: usize = 100_000;
const MAX_INSTALLED_BYTES: u64 = 128 * 1024 * 1024 * 1024;

pub fn install(
    archive_path: &Path,
    data_dir: &Path,
    root_hash: &str,
    entry_path: &str,
) -> Result<PathBuf, String> {
    if root_hash.len() != 64 || !root_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Invalid game content identifier".into());
    }
    let library = data_dir.join("library");
    fs::create_dir_all(&library).map_err(|error| error.to_string())?;
    let target = library.join(root_hash);
    if target.exists() {
        resolve_entry(&target, entry_path)?;
        return fs::canonicalize(target).map_err(|error| error.to_string());
    }
    let staging = library.join(format!(".installing-{root_hash}"));
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|error| error.to_string())?;
    }
    fs::create_dir(&staging).map_err(|error| error.to_string())?;
    let result = extract(archive_path, &staging, &target, entry_path);
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn extract(
    archive_path: &Path,
    staging: &Path,
    target: &Path,
    entry_path: &str,
) -> Result<PathBuf, String> {
    let archive = fs::File::open(archive_path).map_err(|error| error.to_string())?;
    let mut zip = ZipArchive::new(archive).map_err(|error| error.to_string())?;
    if zip.len() > MAX_INSTALLED_FILES {
        return Err("Game archive contains too many files".into());
    }
    let mut total_size = 0_u64;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|error| error.to_string())?;
        let archive_path = entry
            .enclosed_name()
            .ok_or_else(|| "Game archive contains an unsafe path".to_owned())?;
        let relative = archive_path
            .strip_prefix("game")
            .map_err(|_| "Game archive contains files outside game/".to_owned())?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        if entry.unix_mode().is_some_and(|mode| mode & 0o170000 == 0o120000) {
            return Err("Game archive contains symbolic links".into());
        }
        let output = staging.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&output).map_err(|error| error.to_string())?;
            continue;
        }
        total_size = total_size
            .checked_add(entry.size())
            .filter(|size| *size <= MAX_INSTALLED_BYTES)
            .ok_or_else(|| "Installed game exceeds the 128 GiB limit".to_owned())?;
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut destination = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)
            .map_err(|error| error.to_string())?;
        io::copy(&mut entry, &mut destination).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&output, fs::Permissions::from_mode(mode & 0o777))
                .map_err(|error| error.to_string())?;
        }
    }
    resolve_entry(staging, entry_path)?;
    if target.exists() {
        let _ = fs::remove_dir_all(staging);
        resolve_entry(target, entry_path)?;
        return fs::canonicalize(target).map_err(|error| error.to_string());
    }
    fs::rename(staging, target).map_err(|error| error.to_string())?;
    fs::canonicalize(target).map_err(|error| error.to_string())
}

pub fn launch(executable: &Path) -> Result<std::process::Child, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(executable).map_err(|error| error.to_string())?.permissions().mode();
        if mode & 0o111 == 0 {
            return Err("Game launch file is not executable".into());
        }
    }
    let mut command = std::process::Command::new(executable);
    command
        .current_dir(executable.parent().ok_or("Game launch file has no parent directory")?)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command.spawn().map_err(|error| format!("Could not launch game: {error}"))
}

pub fn resolve_entry(install_path: &Path, entry_path: &str) -> Result<PathBuf, String> {
    let relative = safe_relative(entry_path)?;
    let root = fs::canonicalize(install_path).map_err(|_| "Game is not installed".to_owned())?;
    let entry = fs::canonicalize(root.join(relative))
        .map_err(|_| "Game launch file is missing".to_owned())?;
    if !entry.starts_with(&root) || !entry.is_file() {
        return Err("Game launch file escapes the installation or is not a file".into());
    }
    Ok(entry)
}

fn safe_relative(entry_path: &str) -> Result<PathBuf, String> {
    if entry_path.is_empty() || entry_path.len() > 512 || entry_path.contains('\\') {
        return Err("Invalid game launch path".into());
    }
    let path = Path::new(entry_path);
    if !path.components().all(|component| matches!(component, Component::Normal(_))) {
        return Err("Invalid game launch path".into());
    }
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use rand::{rngs::OsRng, RngCore};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;

    fn fixture() -> (PathBuf, PathBuf, String) {
        let mut random = [0_u8; 8];
        OsRng.fill_bytes(&mut random);
        let directory = std::env::temp_dir().join(format!("growl-install-{}", hex::encode(random)));
        fs::create_dir_all(&directory).unwrap();
        let archive = directory.join("game.zip");
        (directory, archive, "ab".repeat(32))
    }

    #[test]
    fn installs_structure_and_resolves_entry_inside_library() {
        let (directory, archive, root) = fixture();
        let file = fs::File::create(&archive).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("game/bin/start.sh", SimpleFileOptions::default().unix_permissions(0o755))
            .unwrap();
        io::Write::write_all(&mut zip, b"#!/bin/sh\ntouch launched.txt\nexit 0\n").unwrap();
        zip.finish().unwrap();

        let installed = install(&archive, &directory, &root, "bin/start.sh").unwrap();
        let entry = resolve_entry(&installed, "bin/start.sh").unwrap();
        assert!(entry.starts_with(&installed));
        let mut script = String::new();
        fs::File::open(&entry).unwrap().read_to_string(&mut script).unwrap();
        assert!(script.starts_with("#!/bin/sh"));
        assert!(resolve_entry(&installed, "../outside").is_err());
        #[cfg(unix)]
        {
            let mut child = launch(&entry).unwrap();
            assert!(child.wait().unwrap().success());
            assert!(installed.join("bin/launched.txt").is_file());
        }
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn rejects_zip_slip_without_leaving_an_installation() {
        let (directory, archive, root) = fixture();
        let file = fs::File::create(&archive).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("game/../escape", SimpleFileOptions::default()).unwrap();
        io::Write::write_all(&mut zip, b"bad").unwrap();
        zip.finish().unwrap();

        assert!(install(&archive, &directory, &root, "escape").is_err());
        assert!(!directory.join("library").join(&root).exists());
        assert!(!directory.join("escape").exists());
        fs::remove_dir_all(directory).ok();
    }
}
