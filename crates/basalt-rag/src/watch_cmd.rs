//! `basalt-rag watch`: one watcher thread per registered collection, each printing its
//! updates. A collection another watcher covers is retried every minute.

use basalt_rag_core::registry::{self, Registry};
use basalt_rag_core::service;
use basalt_rag_core::watch;
use basalt_rag_core::{Error, Result};

/// Installs the user's service that runs `watch` at logon, and starts it.
pub fn cmd_install() -> Result<()> {
    let exe = std::env::current_exe()
        .map_err(|err| Error::Internal(format!("the program's path is not known: {err}")))?;
    println!("{}", service::install(&exe)?);
    Ok(())
}

/// Stops the service installed with `--install` and removes it.
pub fn cmd_uninstall() -> Result<()> {
    println!("{}", service::uninstall()?);
    Ok(())
}

/// Watches the named collections, or every registered one, until the process ends. The
/// registry is followed while it runs: collections added to it are watched, removed ones stop.
pub fn cmd_watch(names: &[String], env: Option<&str>) -> Result<()> {
    let registry = Registry::load(&registry::default_path()?)?;
    if names.is_empty() {
        if watch::registered_targets(&registry).is_empty() {
            return Err(Error::Internal(
                "no collection is registered to watch".to_owned(),
            ));
        }
    } else {
        for name in names {
            registry.resolve(name)?;
        }
    }
    watch::run_fleet(names, env, print_line);
    Ok(())
}

fn print_line(line: String) {
    println!("{line}");
}
