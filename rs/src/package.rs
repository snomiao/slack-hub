//! Where the npm package this binary was installed with lives: the files it
//! reads at run time (package.json's `version`, `locales/` and the updater scripts)
//! ship there beside it.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Environment variable the npm launcher sets to the package directory when
/// the binary runs from the platform package: `rustify.rootEnv` in
/// package.json. Specific to the project, so one tool starting another does
/// not inherit it.
pub const ROOT_ENV: &str = "SLACK_HUB_PACKAGE_ROOT";

/// Where this program's file was when it started, and the path it was
/// started through (a link in a bin directory, say), if that is another one.
static STARTED_AS: OnceLock<(Option<PathBuf>, Option<PathBuf>)> = OnceLock::new();

/// The first thing main() does: `exe()` answers from what is true now. An
/// upgrade replaces the file while a long-running command still runs the old
/// one, and Linux then names a path that no longer exists.
pub fn remember_exe() {
    started_as();
}

fn started_as() -> &'static (Option<PathBuf>, Option<PathBuf>) {
    STARTED_AS.get_or_init(|| {
        let exe = std::env::current_exe().ok();
        let through = std::env::args_os().next().map(PathBuf::from).and_then(|a| {
            if a.components().count() > 1 {
                return std::path::absolute(&a).ok();
            }
            std::env::split_paths(&std::env::var_os("PATH")?).filter(|d| d.is_absolute()).map(|d| d.join(&a)).find(|p| p.is_file())
        });
        let through = through.filter(|t| exe.as_deref() != Some(t) && same_file(t, exe.as_deref()));
        (exe, through)
    })
}

/// Whether `a` is a way to the file `b`.
fn same_file(a: &Path, b: Option<&Path>) -> bool {
    matches!((std::fs::canonicalize(a), b.map(std::fs::canonicalize)), (Ok(a), Some(Ok(b))) if a == b)
}

/// The program to start for a command of its own (`process.execPath` and the
/// script): this one, or what an upgrade has put in its place since.
pub fn exe() -> std::io::Result<PathBuf> {
    let (exe, through) = started_as();
    [exe, through]
        .into_iter()
        .flatten()
        .find(|p| p.is_file())
        .cloned()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "slack-hub's program file is gone (was it uninstalled or moved?)"))
}

/// Directory of the npm package this binary was installed with, if any.
pub fn package_root() -> Option<PathBuf> {
    // Installed and linked: the binary is <package>/rustify/<command>, and the
    // packer puts a package.json marker next to it.
    if let Some(exe) = started_as().0.clone() {
        // macOS reports the path the command was started through, and for an
        // npm install that is a symlink in the package manager's bin directory.
        #[cfg(unix)]
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(bin) = exe.parent() {
            if bin.join("package.json").is_file() {
                if let Some(root) = bin.parent() {
                    if root.join("package.json").is_file() {
                        return Some(root.to_path_buf());
                    }
                }
            }
        }
    }
    // Running from the platform package: the launcher told us.
    let root = PathBuf::from(std::env::var_os(ROOT_ENV)?);
    root.join("package.json").is_file().then_some(root)
}
