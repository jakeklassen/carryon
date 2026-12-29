//! Notices when the helper changed but its build number didn't.

use std::{fmt::Write as _, fs, path::Path};

use sha2::{Digest, Sha256};

/// Of the source the helper is made from, tests left out.
const SOURCE: &str = "4e177c449ab26e2fa38576f06ae72e86e8662c1630b6d92737b052a4c0e71f36";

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
