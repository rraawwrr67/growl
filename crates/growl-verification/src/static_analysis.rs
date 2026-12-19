use crate::model::{
    status_from_findings, FindingSeverity, ScanStatus, ScannedFile, VerificationFinding,
};

#[derive(Debug)]
pub struct StaticScan {
    pub status: ScanStatus,
    pub findings: Vec<VerificationFinding>,
}

pub fn analyze(files: &[ScannedFile]) -> StaticScan {
    let mut findings = Vec::new();
    for file in files {
        if file.truncated && file.info.executable {
            findings.push(finding(
                "STATIC_PREFIX_ONLY",
                FindingSeverity::Warning,
                "Only the bounded prefix of this file was statically analysed",
                &file.info.path,
            ));
        }
        if !file.info.executable && file.info.kind != "text" {
            continue;
        }
        let text = String::from_utf8_lossy(&file.content_prefix)
            .replace('\0', "")
            .to_ascii_lowercase();
        if text.trim().is_empty() {
            continue;
        }

        let downloader = contains_any(&text, &["curl", "wget", "downloadstring", "invoke-webrequest", "bitsadmin"]);
        let execution = contains_any(&text, &["| sh", "| bash", "|sh", "|bash", "iex", "os.system", "subprocess", "child_process", "start-process", "exec("]);
        if downloader && execution {
            findings.push(finding(
                "DOWNLOAD_AND_EXECUTE",
                FindingSeverity::Suspicious,
                "Script combines downloading additional content with execution",
                &file.info.path,
            ));
        }
        if contains_any(&text, &["powershell -enc", "powershell.exe -enc"])
            || (text.contains("frombase64string") && text.contains("iex"))
        {
            findings.push(finding(
                "ENCODED_SCRIPT_EXECUTION",
                FindingSeverity::Suspicious,
                "Script contains encoded or obfuscated execution",
                &file.info.path,
            ));
        }
        if contains_any(&text, &["rm -rf /", "mkfs.", "format c:", "shutdown /s", "shutdown -s", "diskutil erase"]) {
            findings.push(finding(
                "DESTRUCTIVE_COMMAND",
                FindingSeverity::Suspicious,
                "Script contains a potentially destructive system command",
                &file.info.path,
            ));
        }
        if contains_any(&text, &["currentversion\\run", "launchagents", "crontab", "systemctl enable", "startup\\programs"]) {
            findings.push(finding(
                "AUTOSTART_MECHANISM",
                FindingSeverity::Warning,
                "Script references an autostart mechanism",
                &file.info.path,
            ));
        }
        if contains_any(&text, &["os.system", "subprocess", "child_process", "start-process", "shell_execute"]) {
            findings.push(finding(
                "PROCESS_CREATION",
                FindingSeverity::Warning,
                "Script creates another process; this can be legitimate and needs context",
                &file.info.path,
            ));
        }
        if text.contains("http://") || text.contains("https://") {
            findings.push(finding(
                "NETWORK_REFERENCE",
                FindingSeverity::Info,
                "File contains a network address; no network behaviour was executed",
                &file.info.path,
            ));
        }
    }
    let status = status_from_findings(&findings);
    StaticScan { status, findings }
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn finding(
    code: &str,
    severity: FindingSeverity,
    message: &str,
    path: &str,
) -> VerificationFinding {
    VerificationFinding::new(code, severity, message, Some(path.to_owned()))
}
