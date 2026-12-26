//! ONNX Runtime for Linux, downloaded once and loaded at run time.
//!
//! On Linux `ort` is built in `load-dynamic` mode: the binary carries no ONNX Runtime
//! and `libonnxruntime.so` is opened from `~/.basamento/ort` when the first embedding is
//! needed. Version 1.24.2 matches what `ort-sys` 2.0.0-rc.12 expects.
//!
//! Adapted from Canopy's `src/rag/ort_runtime.rs`, with `anyhow` replaced by [`Error`].

#[cfg(target_os = "linux")]
use std::fs;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

use super::fetch::Fetcher;
#[cfg(target_os = "linux")]
use super::fetch::{self, Asset};
use crate::error::Result;
use crate::Progress;

// One official build per processor: a library of the wrong one cannot be loaded.
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const ARCHIVE: Asset = Asset {
    name: "onnxruntime-linux-x64-1.24.2.tgz",
    url: "https://github.com/microsoft/onnxruntime/releases/download/v1.24.2/onnxruntime-linux-x64-1.24.2.tgz",
    file: "onnxruntime-linux-x64-1.24.2.tgz",
    bytes: 8_123_282,
    sha256: "43725474ba5663642e17684717946693850e2005efbd724ac72da278fead25e6",
};
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const ARCHIVE: Asset = Asset {
    name: "onnxruntime-linux-aarch64-1.24.2.tgz",
    url: "https://github.com/microsoft/onnxruntime/releases/download/v1.24.2/onnxruntime-linux-aarch64-1.24.2.tgz",
    file: "onnxruntime-linux-aarch64-1.24.2.tgz",
    bytes: 7_135_756,
    sha256: "6715b3d19965a2a6981e78ed4ba24f17a8c30d2d26420dbed10aac7ceca0085e",
};
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const SO_SHA256: &str = "ffc84d48e845cf0b562ba4ea5ca32aaafc0d4069019fef4f63095b307d0270ad";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const SO_SHA256: &str = "e18fe095919d8613ead3a31ff78212bde4fad929418a9b48f49d61c829ed5c82";

/// The shared object inside the archive; the other `libonnxruntime.so*` entries are symlinks to it.
#[cfg(target_os = "linux")]
const SO_ENTRY: &str = "libonnxruntime.so.1.24.2";

#[cfg(target_os = "linux")]
const SO: Asset = Asset {
    name: "libonnxruntime.so.1.24.2",
    url: ARCHIVE.url,
    file: "libonnxruntime.so",
    bytes: 0,
    sha256: SO_SHA256,
};

/// Directory for the ONNX Runtime files, under the Basamento home.
#[cfg(target_os = "linux")]
#[must_use]
pub fn ort_dir(home: &Path) -> PathBuf {
    home.join("ort")
}

/// Whether the ONNX Runtime library is on disk under `home`. Off Linux nothing is fetched, so
/// it is always taken as present.
#[must_use]
pub fn installed(home: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        ort_dir(home).join(SO.file).is_file()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = home;
        true
    }
}

/// The archive a first use would download: its name and size, when the shared library is not in
/// `home` yet. Nothing is downloaded outside Linux, where [`prepare`] does nothing.
#[must_use]
pub fn pending_download(home: Option<&Path>) -> Option<(&'static str, u64)> {
    #[cfg(target_os = "linux")]
    {
        let installed = home.is_some_and(|home| ort_dir(home).join(SO.file).is_file());
        (!installed).then_some((ARCHIVE.name, ARCHIVE.bytes))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = home;
        None
    }
}

/// Makes sure ONNX Runtime is downloaded and loaded in this process.
///
/// On Linux this fetches the library when it is missing and loads it once; elsewhere
/// `ort` links its own build, so there is nothing to do.
pub fn prepare(
    home: &Path,
    fetcher: &dyn Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let so = ensure_library(home, fetcher, progress)?;
        load_once(&so)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (home, fetcher, progress);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn ensure_library(
    home: &Path,
    fetcher: &dyn Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<PathBuf> {
    let dir = ort_dir(home);
    let so_path = dir.join(SO.file);
    if so_path.is_file() {
        fetch::verified(&so_path, &SO)?;
        return Ok(so_path);
    }
    let archive = fetch::ensure_file(&dir, &ARCHIVE, fetcher, progress)?;
    let temp = dir.join(format!("libonnxruntime.so.download-{}", std::process::id()));
    let _guard = fetch::RemoveOnDrop::new(temp.clone());
    extract_library(&archive, &temp)?;
    fetch::verified(&temp, &SO)?;
    fs::rename(&temp, &so_path).map_err(|source| crate::Error::Io {
        path: so_path.clone(),
        source,
    })?;
    Ok(so_path)
}

/// Copies the shared object out of the Microsoft tarball into `dest`.
#[cfg(target_os = "linux")]
fn extract_library(archive: &Path, dest: &Path) -> Result<()> {
    let io_error = |path: &Path, source| crate::Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let file = fs::File::open(archive).map_err(|source| io_error(archive, source))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let entries = tar.entries().map_err(|source| io_error(archive, source))?;
    for entry in entries {
        let mut entry = entry.map_err(|source| io_error(archive, source))?;
        let is_target = entry
            .path()
            .ok()
            .and_then(|path| {
                path.file_name()
                    .map(|name| name == std::ffi::OsStr::new(SO_ENTRY))
            })
            .unwrap_or(false);
        if is_target {
            let mut out = fs::File::create(dest).map_err(|source| io_error(dest, source))?;
            std::io::copy(&mut entry, &mut out).map_err(|source| io_error(dest, source))?;
            return Ok(());
        }
    }
    Err(crate::Error::Model(format!(
        "{SO_ENTRY} was not found in {}. Delete the archive and run `basamento sync` again.",
        archive.display()
    )))
}

/// Loads the library once per process. Later calls reuse the outcome.
#[cfg(target_os = "linux")]
fn load_once(so: &Path) -> Result<()> {
    static LOADED: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            ort::init_from(so).map_err(|err| err.to_string())?.commit();
            Ok(())
        })
        .clone()
        .map_err(|reason| {
            crate::Error::Model(format!(
                "ONNX Runtime at {} could not be loaded: {reason}",
                so.display()
            ))
        })
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn library_lives_under_the_basamento_home() {
        let home = std::path::Path::new("/home/someone/.basamento");
        assert_eq!(
            ort_dir(home),
            std::path::Path::new("/home/someone/.basamento/ort")
        );
    }

    /// Writes a gzipped tarball holding one entry named `entry` with `body` as its contents.
    #[cfg(target_os = "linux")]
    fn tarball(path: &std::path::Path, entry: &str, body: &[u8]) {
        let file = std::fs::File::create(path).expect("archive file");
        let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(gzip);
        let mut header = tar::Header::new_gnu();
        header.set_size(u64::try_from(body.len()).expect("a small body"));
        header.set_mode(0o644);
        builder
            .append_data(&mut header, entry, body)
            .expect("entry written");
        builder
            .into_inner()
            .expect("tar finished")
            .finish()
            .expect("gzip finished");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_shared_object_is_copied_out_of_a_nested_entry() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("runtime.tgz");
        let entry = format!("onnxruntime-linux-x64-1.24.2/lib/{SO_ENTRY}");
        tarball(&archive, &entry, b"library bytes");
        let dest = dir.path().join("libonnxruntime.so.download");
        extract_library(&archive, &dest).expect("the library is extracted");
        assert_eq!(
            std::fs::read(&dest).expect("extracted file"),
            b"library bytes"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_archive_without_the_shared_object_is_refused_with_advice() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("runtime.tgz");
        tarball(&archive, "onnxruntime/lib/other.so", b"not it");
        let err =
            extract_library(&archive, &dir.path().join("out")).expect_err("the library is missing");
        assert!(
            matches!(&err, crate::Error::Model(text) if text.contains(SO_ENTRY) && text.contains("sync")),
            "{err}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_that_is_not_a_tarball_is_an_io_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("runtime.tgz");
        std::fs::write(&archive, b"plainly not gzip").expect("fixture");
        let err = extract_library(&archive, &dir.path().join("out")).expect_err("nothing to read");
        assert!(matches!(err, crate::Error::Io { .. }), "{err}");
    }
}
