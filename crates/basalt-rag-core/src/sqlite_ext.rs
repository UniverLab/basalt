//! Registers the `sqlite-vec` extension with SQLite. The one `unsafe` block of the
//! crate lives here, alone, so the exception in `docs/contributing/gate-exceptions.md`
//! covers this module and nothing else. It names SQLite's symbol itself, so the
//! database crate stays out of this module.

use std::ffi::{c_char, c_int, c_void};
use std::sync::Once;

/// SQLite's extension entry point, as `sqlite3_auto_extension` takes it. The database
/// and API-table pointers are opaque here: the extension never looks inside them.
type EntryPoint = unsafe extern "C" fn(*mut c_void, *mut *mut c_char, *const c_void) -> c_int;

extern "C" {
    fn sqlite3_auto_extension(entry: Option<EntryPoint>) -> c_int;
}

/// Makes every connection opened from now on load `sqlite-vec`. Safe to call repeatedly.
pub fn register_extension() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: `sqlite3_vec_init` is the extension's documented entry point with the
        // signature SQLite expects for an auto-extension; the function pointer is only
        // transmuted to the callback type that `sqlite3_auto_extension` takes.
        unsafe {
            let entry: EntryPoint = std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ());
            sqlite3_auto_extension(Some(entry));
        }
    });
}
