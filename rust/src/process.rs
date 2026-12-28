//! What's running on this computer, from `/proc`.

use std::fs;

/// The fields of `/proc/<pid>/stat` after the name, which can have anything in it.
pub fn stat(pid: u32) -> Option<Vec<String>> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(text.rsplit_once(')')?.1.split_whitespace().map(str::to_string).collect())
}

pub fn all_processes() -> Vec<u32> {
    fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|p| p.file_name().to_str()?.parse().ok()).collect()
}

/// If `pid` was started by the bobs instance at `root`, returns the agent name it belongs to.
pub fn bobs_owner(pid: u32, root: &str) -> Option<String> {
    let raw = fs::read(format!("/proc/{pid}/environ")).ok()?;
    parse_owner(&raw, root)
}

pub fn parse_owner(environ: &[u8], root: &str) -> Option<String> {
    let (mut found_root, mut agent) = (false, None);
    for entry in environ.split(|b| *b == 0) {
        let Ok(text) = std::str::from_utf8(entry) else { continue };
        if let Some(val) = text.strip_prefix("BOBS_ROOT=") {
            found_root = val == root;
        } else if let Some(val) = text.strip_prefix("BOBS_AGENT=")
            && !val.is_empty()
        {
            agent = Some(val.to_string());
        }
    }
    if found_root { agent } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bobs_owner_only_for_matching_root() {
        let env = b"PATH=/bin\0BOBS_ROOT=/home/alex/bobs\0BOBS_AGENT=qwen\0";
        assert_eq!(parse_owner(env, "/home/alex/bobs").as_deref(), Some("qwen"));
        assert_eq!(parse_owner(env, "/tmp/other-bobs"), None);
        assert_eq!(parse_owner(b"PATH=/bin\0BOBS_AGENT=qwen\0", "/home/alex/bobs"), None);
    }
}
