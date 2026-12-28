//! Cargo only warns when a patched crate goes unused.

#[test]
fn the_patched_windows_layer_is_the_one_in_use() {
    let lock = include_str!("../../../Cargo.lock").replace("\r\n", "\n");
    let packages: Vec<_> = lock
        .split("[[package]]")
        .filter(|package| package.contains("name = \"gpui_platform_windows\"\n"))
        .collect();
    assert_eq!(packages.len(), 1);
    // A package from crates.io says so; one from a folder has no source.
    assert!(
        !packages[0].contains("source = "),
        "update vendor/gpui_platform_windows: see its CARRYON.md"
    );
}
