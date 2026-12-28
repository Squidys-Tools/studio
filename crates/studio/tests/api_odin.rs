//! The UI's Odin types are the API's: `ui/api/api.odin` is what `studio api odin` prints.

use std::path::Path;
use std::process::Command;

#[test]
fn the_uis_types_are_current() {
    let out = Command::new(env!("CARGO_BIN_EXE_studio")).args(["api", "odin"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/api/api.odin");
    let have = std::fs::read_to_string(file).unwrap();
    assert!(
        have == String::from_utf8(out.stdout).unwrap(),
        "ui/api/api.odin is stale; run `studio api odin > ui/api/api.odin`"
    );
}
