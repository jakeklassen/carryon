//! Notices when the helper changed but its build number didn't.

use std::{fmt::Write as _, fs, path::Path};

use sha2::{Digest, Sha256};

/// Of the source the helper is made from, tests left out.
const SOURCE: &str = "ce0c64611d624293028d633b9289c260ef3b52f137c2d0c45cf0b27102ff2e8b";

#[test]
fn a_changed_helper_gets_a_new_build_number() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files: Vec<_> = ["carryon-core/src", "carryon-helper/src"]
        .iter()
        .flat_map(|folder| fs::read_dir(crates.join(folder)).unwrap())
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(
        files.iter().all(|path| path.is_file()),
        "look in folders too"
    );
    files.sort();
    let mut hasher = Sha256::new();
    for file in files {
        let text = fs::read_to_string(file).unwrap().replace("\r\n", "\n");
        let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
        hasher.update(code);
    }
    let mut source = String::new();
    for byte in hasher.finalize() {
        write!(source, "{byte:02x}").unwrap();
    }
    assert_eq!(
        source, SOURCE,
        "the helper's source changed. If it works differently, raise BUILD in \
         protocol.rs, so hosts are offered the update. Then change SOURCE here"
    );
}
