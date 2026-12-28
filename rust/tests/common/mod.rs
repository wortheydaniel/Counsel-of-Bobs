//! What more than one of these test files needs.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Another program writes it: while this one has a file open for writing, any program that a test on another thread starts just then has it
/// open too, and running it fails with "Text file busy".
pub fn write_program(path: &Path, text: &str) {
    let mut writer = Command::new("sh");
    writer.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"]).arg(path).stdin(Stdio::piped());
    let mut child = writer.spawn().unwrap();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
}
