//! Check GitHub Releases for a newer version and replace the running binary.

use std::io::Read;
use std::path::PathBuf;

const REPO: &str = "mahi-vea/borderless";
const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Release {
    pub tag: String,
    pub version: String,
    pub url: String,
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
}

fn asset_name() -> &'static str {
    if cfg!(target_os = "linux") {
        "borderless-linux-x86_64"
    } else if cfg!(windows) {
        "borderless-windows-x86_64.exe"
    } else {
        "borderless"
    }
}

pub fn check() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body: String = ureq::get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "borderless-updater")
        .call()
        .and_then(|r| r.into_body().read_to_string())
        .map_err(|e| format!("couldn't check for updates: {e}"))?;

    let tag = json_str(&body, "tag_name").unwrap_or_default();
    let version = tag.strip_prefix('v').unwrap_or(&tag).to_string();
    if version == CURRENT || version.is_empty() {
        return Ok(None);
    }
    if !is_newer(&version, CURRENT) {
        return Ok(None);
    }

    let want = asset_name();
    let (asset_url, asset_name) = find_asset(&body, want);

    Ok(Some(Release {
        tag: tag.to_string(),
        version,
        url: json_str(&body, "html_url").unwrap_or_default().to_string(),
        asset_url: asset_url.map(String::from),
        asset_name: asset_name.map(String::from),
    }))
}

pub fn download_and_replace(release: &Release) -> Result<(), String> {
    let asset_url = release.asset_url.as_deref().ok_or("no binary available for this platform")?;

    let bytes = ureq::get(asset_url)
        .header("Accept", "application/octet-stream")
        .header("User-Agent", "borderless-updater")
        .call()
        .map_err(|e| format!("download failed: {e}"))
        .and_then(|r| {
            let mut buf = Vec::new();
            r.into_body()
                .into_reader()
                .take(100 * 1024 * 1024)
                .read_to_end(&mut buf)
                .map_err(|e| format!("download failed: {e}"))?;
            Ok(buf)
        })?;

    if bytes.len() < 1024 {
        return Err("downloaded file is too small to be a valid binary".into());
    }

    let exe = std::env::current_exe().map_err(|e| format!("couldn't find the running binary: {e}"))?;
    replace_binary(&exe, &bytes)
}

fn replace_binary(exe: &PathBuf, bytes: &[u8]) -> Result<(), String> {
    let backup = exe.with_extension("old");
    // Move current binary aside, write new one, then remove backup.
    std::fs::rename(exe, &backup).map_err(|e| format!("couldn't back up the current binary: {e}"))?;
    match std::fs::write(exe, bytes) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755));
            }
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => {
            // Restore the backup on failure.
            let _ = std::fs::rename(&backup, exe);
            Err(format!("couldn't write the new binary: {e}"))
        }
    }
}

fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> (u32, u32, u32) {
        let mut parts = s.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
    };
    parse(candidate) > parse(current)
}

fn json_str<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)? + needle.len();
    let rest = &json[pos..];
    let start = rest.find('"')? + 1;
    let end = start + rest[start..].find('"')?;
    Some(&rest[start..end])
}

fn find_asset<'a>(json: &'a str, target: &str) -> (Option<&'a str>, Option<&'a str>) {
    let Some(assets_start) = json.find("\"assets\"") else { return (None, None) };
    let assets = &json[assets_start..];
    let mut pos = 0;
    while pos < assets.len() {
        let Some(name_off) = assets[pos..].find("\"name\"") else { break };
        let abs = pos + name_off;
        let after_key = &assets[abs + 6..];
        let Some(aname) = json_str_at(after_key) else {
            pos = abs + 7;
            continue;
        };
        if aname != target {
            pos = abs + 7;
            continue;
        }
        // Found the matching asset. Look for browser_download_url nearby (within this object).
        let search_end = (abs + 500).min(assets.len());
        let block = &assets[abs..search_end];
        let url_key = "\"browser_download_url\"";
        if let Some(url_off) = block.find(url_key) {
            let after_url_key = &block[url_off + url_key.len()..];
            if let Some(url) = json_str_at(after_url_key) {
                // Compute the slice into the original `json` string.
                let url_ptr = url.as_ptr() as usize;
                let json_ptr = json.as_ptr() as usize;
                let start = url_ptr - json_ptr;
                return (Some(&json[start..start + url.len()]), Some(aname));
            }
        }
        return (None, Some(aname));
    }
    (None, None)
}

fn json_str_at(s: &str) -> Option<&str> {
    let start = s.find('"')? + 1;
    let end = start + s[start..].find('"')?;
    Some(&s[start..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn json_parsing() {
        let json = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/mahi-vea/borderless/releases/tag/v0.2.0"}"#;
        assert_eq!(json_str(json, "tag_name"), Some("v0.2.0"));
        assert_eq!(json_str(json, "html_url"), Some("https://github.com/mahi-vea/borderless/releases/tag/v0.2.0"));
    }

    #[test]
    fn asset_matching() {
        let json = r#"{"assets":[{"name":"borderless-linux-x86_64","browser_download_url":"https://example.com/dl"},{"name":"other","browser_download_url":"https://example.com/other"}]}"#;
        let (url, name) = find_asset(json, "borderless-linux-x86_64");
        assert_eq!(url, Some("https://example.com/dl"));
        assert_eq!(name, Some("borderless-linux-x86_64"));
    }
}
