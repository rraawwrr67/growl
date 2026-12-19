use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path};

use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::error::VerificationError;
use crate::model::{
    status_from_findings, FindingSeverity, ScanStatus, ScannedFile, VerificationFinding, VerifiedFile,
};
use growl_core::Manifest;

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct StructuralLimits {
    pub max_files: usize,
    pub max_total_unpacked_bytes: u64,
    pub max_file_unpacked_bytes: u64,
    pub max_compression_ratio: u64,
    pub max_static_prefix_bytes: usize,
    pub max_findings: usize,
}

impl Default for StructuralLimits {
    fn default() -> Self {
        Self {
            max_files: 100_000,
            max_total_unpacked_bytes: 128 * GIB,
            max_file_unpacked_bytes: 128 * GIB,
            max_compression_ratio: 1_000,
            max_static_prefix_bytes: 2 * 1024 * 1024,
            max_findings: 2_048,
        }
    }
}

#[derive(Debug)]
pub struct StructuralScan {
    pub status: ScanStatus,
    pub findings: Vec<VerificationFinding>,
    pub files: Vec<ScannedFile>,
    pub payload_verified: bool,
}

pub fn scan_archive(
    manifest: &Manifest,
    archive_path: &Path,
    limits: &StructuralLimits,
) -> StructuralScan {
    if let Err(error) = verify_payload(manifest, archive_path) {
        return StructuralScan {
            status: ScanStatus::ScanFailed,
            findings: vec![VerificationFinding::new(
                "PAYLOAD_INTEGRITY",
                FindingSeverity::Suspicious,
                "Archive does not match the signed manifest",
                None,
            )
            .with_evidence(error.to_string())],
            files: vec![],
            payload_verified: false,
        };
    }

    let mut findings = Vec::new();
    let mut files = Vec::new();
    let archive = match fs::File::open(archive_path) {
        Ok(archive) => archive,
        Err(error) => {
            return failed_scan(format!("Could not open game archive: {error}"));
        }
    };
    let mut zip = match ZipArchive::new(archive) {
        Ok(zip) => zip,
        Err(error) => {
            return StructuralScan {
                status: ScanStatus::Suspicious,
                findings: vec![VerificationFinding::new(
                    "ARCHIVE_CORRUPT",
                    FindingSeverity::Suspicious,
                    "Game package is not a readable ZIP archive",
                    None,
                )
                .with_evidence(error.to_string())],
                files: vec![],
                payload_verified: true,
            };
        }
    };
    if zip.len() > limits.max_files {
        return StructuralScan {
            status: ScanStatus::Suspicious,
            findings: vec![VerificationFinding::new(
                "TOO_MANY_FILES",
                FindingSeverity::Suspicious,
                format!("Archive contains {} entries; limit is {}", zip.len(), limits.max_files),
                None,
            )],
            files: vec![],
            payload_verified: true,
        };
    }

    let platforms = if manifest.platforms.is_empty() {
        vec![current_platform().to_owned()]
    } else {
        manifest.platforms.clone()
    };
    if manifest.product_type.as_deref().unwrap_or("game") != "game" {
        findings.push(finding(
            "PRODUCT_TYPE_MISMATCH",
            FindingSeverity::Suspicious,
            "Package is declared as a non-game product",
            None,
        ));
    }

    let mut total_size = 0_u64;
    let mut entry_found = false;
    for index in 0..zip.len() {
        if findings.len() >= limits.max_findings {
            findings.push(finding(
                "FINDING_LIMIT",
                FindingSeverity::Suspicious,
                "Structural scan stopped at the finding limit",
                None,
            ));
            break;
        }
        let mut entry = match zip.by_index(index) {
            Ok(entry) => entry,
            Err(error) => {
                findings.push(finding(
                    "ARCHIVE_CORRUPT",
                    FindingSeverity::Suspicious,
                    format!("Could not read ZIP entry {index}: {error}"),
                    None,
                ));
                continue;
            }
        };
        let raw_path = entry.name().to_owned();
        if let Err(message) = safe_archive_path(&raw_path) {
            findings.push(finding(
                "UNSAFE_PATH",
                FindingSeverity::Malicious,
                message,
                Some(raw_path),
            ));
            continue;
        }
        let Some(relative) = raw_path.strip_prefix("game/") else {
            findings.push(finding(
                "OUTSIDE_GAME_DIRECTORY",
                FindingSeverity::Malicious,
                "Archive entry is outside the game/ directory",
                Some(raw_path),
            ));
            continue;
        };
        if relative.is_empty() || entry.is_dir() {
            continue;
        }
        if relative.len() > 1024 {
            findings.push(finding(
                "PATH_TOO_LONG",
                FindingSeverity::Suspicious,
                "Archive entry path exceeds 1024 bytes",
                Some(relative.to_owned()),
            ));
            continue;
        }
        if entry.encrypted() {
            findings.push(finding(
                "ENCRYPTED_ENTRY",
                FindingSeverity::Suspicious,
                "Encrypted entry cannot be inspected",
                Some(relative.to_owned()),
            ));
            continue;
        }
        if entry.unix_mode().is_some_and(|mode| mode & 0o170000 == 0o120000) {
            findings.push(finding(
                "SYMBOLIC_LINK",
                FindingSeverity::Malicious,
                "Symbolic links are not allowed in game packages",
                Some(relative.to_owned()),
            ));
            continue;
        }
        let compressed = entry.compressed_size().max(1);
        if entry.size() / compressed > limits.max_compression_ratio {
            findings.push(finding(
                "COMPRESSION_RATIO",
                FindingSeverity::Suspicious,
                format!(
                    "Entry compression ratio exceeds {}",
                    limits.max_compression_ratio
                ),
                Some(relative.to_owned()),
            ));
        }
        if entry.size() > limits.max_file_unpacked_bytes
            || total_size.saturating_add(entry.size()) > limits.max_total_unpacked_bytes
        {
            findings.push(finding(
                "UNPACKED_SIZE_LIMIT",
                FindingSeverity::Suspicious,
                "Archive exceeds the configured unpacked size limit",
                Some(relative.to_owned()),
            ));
            continue;
        }
        if is_nested_archive(relative) {
            findings.push(finding(
                "NESTED_ARCHIVE",
                FindingSeverity::Warning,
                "Nested archive was not recursively unpacked",
                Some(relative.to_owned()),
            ));
        }
        if is_installer(relative) {
            findings.push(finding(
                "INSTALLER",
                FindingSeverity::Warning,
                "Installer component requires separate review",
                Some(relative.to_owned()),
            ));
        }

        let mut hasher = Sha256::new();
        let mut prefix = Vec::new();
        let mut size = 0_u64;
        let mut buffer = [0_u8; 64 * 1024];
        let mut complete = true;
        loop {
            match entry.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    size = size.saturating_add(count as u64);
                    if size > limits.max_file_unpacked_bytes
                        || total_size.saturating_add(size) > limits.max_total_unpacked_bytes
                    {
                        findings.push(finding(
                            "UNPACKED_SIZE_LIMIT",
                            FindingSeverity::Suspicious,
                            "Actual unpacked content exceeds the configured limit",
                            Some(relative.to_owned()),
                        ));
                        complete = false;
                        break;
                    }
                    hasher.update(&buffer[..count]);
                    if prefix.len() < limits.max_static_prefix_bytes {
                        let remaining = limits.max_static_prefix_bytes - prefix.len();
                        prefix.extend_from_slice(&buffer[..count.min(remaining)]);
                    }
                }
                Err(error) => {
                    findings.push(finding(
                        "ARCHIVE_CORRUPT",
                        FindingSeverity::Suspicious,
                        format!("Could not verify ZIP entry: {error}"),
                        Some(relative.to_owned()),
                    ));
                    complete = false;
                    break;
                }
            }
        }
        if !complete {
            continue;
        }
        if size != entry.size() {
            findings.push(finding(
                "ENTRY_SIZE_MISMATCH",
                FindingSeverity::Suspicious,
                format!("Entry declares {} bytes but contains {size}", entry.size()),
                Some(relative.to_owned()),
            ));
            continue;
        }
        total_size = total_size.saturating_add(size);
        let kind = file_kind(relative, &prefix);
        let executable = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0)
            || !matches!(kind, "data" | "text" | "image" | "archive");
        if let Some(message) = platform_mismatch(kind, relative, executable, &platforms) {
            findings.push(finding(
                "PLATFORM_MISMATCH",
                FindingSeverity::Suspicious,
                message,
                Some(relative.to_owned()),
            ));
        }
        if manifest.entry_path.as_deref() == Some(relative) {
            entry_found = true;
            if !executable {
                findings.push(finding(
                    "ENTRY_NOT_EXECUTABLE",
                    FindingSeverity::Suspicious,
                    "Declared launch file is not an executable or recognized script",
                    Some(relative.to_owned()),
                ));
            }
        }
        files.push(ScannedFile {
            info: VerifiedFile {
                path: relative.to_owned(),
                size,
                sha256: hex::encode(hasher.finalize()),
                kind: kind.into(),
                executable,
            },
            truncated: size as usize > prefix.len(),
            content_prefix: prefix,
        });
    }
    if manifest.entry_path.is_some() && !entry_found {
        findings.push(finding(
            "ENTRY_MISSING",
            FindingSeverity::Suspicious,
            "Declared launch file is missing from the archive",
            manifest.entry_path.clone(),
        ));
    }
    let status = status_from_findings(&findings);
    StructuralScan {
        status,
        findings,
        files,
        payload_verified: true,
    }
}

pub fn verify_payload(manifest: &Manifest, archive_path: &Path) -> Result<(), VerificationError> {
    manifest.validate()?;
    let mut archive = fs::File::open(archive_path)?;
    let actual_size = archive.metadata()?.len();
    if actual_size != manifest.size {
        return Err(VerificationError::PayloadMismatch(format!(
            "archive size is {actual_size}, expected {}",
            manifest.size
        )));
    }
    for index in 0..manifest.chunk_count() {
        let length = manifest
            .chunk_len(index)
            .ok_or_else(|| VerificationError::PayloadMismatch("missing chunk length".into()))?
            as usize;
        let offset = manifest
            .chunk_offset(index)
            .ok_or_else(|| VerificationError::PayloadMismatch("missing chunk offset".into()))?;
        let mut data = vec![0_u8; length];
        archive.seek(SeekFrom::Start(offset))?;
        archive.read_exact(&mut data)?;
        let actual = growl_core::hash_to_hex(&growl_core::sha256(&data));
        if actual != manifest.chunk_hashes[index as usize] {
            return Err(VerificationError::PayloadMismatch(format!(
                "chunk {index} hash differs"
            )));
        }
    }
    Ok(())
}

fn safe_archive_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.contains('\\')
        || path.contains('\0')
        || path.chars().any(char::is_control)
        || path.starts_with('/')
        || path.split(':').count() > 1
    {
        return Err("Archive entry has an absolute or unsafe path".into());
    }
    let normalized = path.strip_suffix('/').unwrap_or(path);
    if normalized.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err("Archive entry contains empty or traversal path components".into());
    }
    let mut components = Path::new(path).components();
    if !components.all(|component| matches!(component, Component::Normal(_))) {
        return Err("Archive entry contains path traversal".into());
    }
    Ok(())
}

fn file_kind(path: &str, prefix: &[u8]) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let extension = lower.rsplit('.').next().unwrap_or_default();
    if prefix.starts_with(b"MZ") {
        "pe"
    } else if prefix.starts_with(b"\x7fELF") {
        "elf"
    } else if is_macho(prefix) {
        "macho"
    } else if prefix.starts_with(b"#!") || matches!(extension, "sh" | "bash" | "zsh" | "fish") {
        "shell"
    } else if matches!(extension, "exe" | "dll") {
        "pe"
    } else if matches!(extension, "bat" | "cmd" | "ps1" | "vbs" | "js" | "jse" | "wsf") {
        "windows_script"
    } else if matches!(extension, "py" | "pyw" | "pl" | "rb" | "lua" | "php") {
        "script"
    } else if is_nested_archive(path) {
        "archive"
    } else if is_installer(path) {
        "installer"
    } else if matches!(extension, "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp") {
        "image"
    } else if std::str::from_utf8(prefix).is_ok() && !prefix.contains(&0) {
        "text"
    } else {
        "data"
    }
}

fn is_macho(prefix: &[u8]) -> bool {
    prefix.len() >= 4
        && matches!(
            &prefix[..4],
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xbe, 0xba, 0xfe, 0xca]
        )
}

fn platform_mismatch(
    kind: &str,
    path: &str,
    executable: bool,
    platforms: &[String],
) -> Option<String> {
    let supported = |platform: &str| platforms.iter().any(|value| value == platform);
    let required = match kind {
        "pe" | "windows_script" => Some("windows"),
        "elf" => Some("linux"),
        "macho" => Some("macos"),
        "shell" if !supported("linux") && !supported("macos") => Some("linux/macos"),
        _ => None,
    };
    if let Some(required) = required {
        let matches = match required {
            "windows" | "linux" | "macos" => supported(required),
            _ => supported("linux") || supported("macos"),
        };
        if !matches {
            return Some(format!(
                "Executable {path} requires {required}, declared platforms: {}",
                platforms.join(", ")
            ));
        }
    }
    if executable && kind == "data" && platforms.is_empty() {
        return Some("Executable has no declared platform".into());
    }
    None
}

fn is_nested_archive(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".zip", ".7z", ".rar", ".tar", ".tgz", ".tar.gz", ".tar.bz2", ".jar", ".war", ".apk", ".ipa"]
        .iter()
        .any(|extension| lower.ends_with(extension))
}

fn is_installer(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".msi", ".msp", ".pkg", ".dmg", ".appimage", ".deb", ".rpm", ".scr", ".cpl", ".inf"]
        .iter()
        .any(|extension| lower.ends_with(extension))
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

fn failed_scan(message: String) -> StructuralScan {
    StructuralScan {
        status: ScanStatus::ScanFailed,
        findings: vec![VerificationFinding::new(
            "ARCHIVE_READ_FAILED",
            FindingSeverity::Suspicious,
            message,
            None,
        )],
        files: vec![],
        payload_verified: false,
    }
}

fn finding(
    code: &str,
    severity: FindingSeverity,
    message: impl Into<String>,
    path: Option<String>,
) -> VerificationFinding {
    VerificationFinding::new(code, severity, message, path)
}
