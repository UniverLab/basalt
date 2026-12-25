//! The `Source` contract suite.

use std::fs;
use std::path::Path;

use basalt_rag::config::Config;
use basalt_rag::contract::Source;
use basalt_rag::scan::LocalFolder;
use tempfile::TempDir;

/// Writes a small folder: two supported files, one unsupported file and one hidden file.
pub fn folder(root: &Path) {
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("a.md"), "# A\n\nalpha\n").unwrap();
    fs::write(root.join("sub/b.txt"), "beta\n").unwrap();
    fs::write(root.join("pic.png"), [0_u8, 1, 2]).unwrap();
    fs::write(root.join(".hidden.md"), "secret\n").unwrap();
}

/// Runs the `Source` contract against `source`, which must list the folder from [`folder`].
pub fn check_source(source: &dyn Source, root: &Path) {
    let listing = source.list().unwrap();
    let rels: Vec<&str> = listing.items.iter().map(|item| item.rel.as_str()).collect();
    assert_eq!(rels, ["a.md", "sub/b.txt"]);
    for item in &listing.items {
        assert!(!item.mark.is_empty(), "every item carries a change mark");
        let bytes = source.read(&item.rel).unwrap();
        assert_eq!(i64::try_from(bytes.len()).unwrap(), item.size);
        assert_eq!(bytes, fs::read(root.join(&item.rel)).unwrap());
    }
    assert_eq!(
        listing.skipped,
        [("pic.png".to_owned(), "unsupported type".to_owned())]
    );
    assert!(source.read("missing.md").is_err());
    // Listing twice gives the same items, so the paths are stable.
    assert_eq!(source.list().unwrap(), listing);
}

#[test]
fn the_local_folder_meets_the_source_contract() {
    let dir = TempDir::new().unwrap();
    folder(dir.path());
    let config = Config::default();
    check_source(&LocalFolder::new(dir.path(), &config.source), dir.path());
}
