//! Where the npm package this binary was installed with lives: the files it
//! reads at run time (package.json's `version`, `locales/`, `updates.mjs`)
//! ship there beside it.
use std::path::PathBuf;

/// Environment variable the npm launcher sets to the package directory when
/// the binary runs from the platform package: `rustify.rootEnv` in
/// package.json. Specific to the project, so one tool starting another does
/// not inherit it.
pub const ROOT_ENV: &str = "SLACK_HUB_PACKAGE_ROOT";

/// Directory of the npm package this binary was installed with, if any.
pub fn package_root() -> Option<PathBuf> {
    // Installed and linked: the binary is <package>/rustify/<command>, and the
    // packer puts a package.json marker next to it.
    if let Ok(exe) = std::env::current_exe() {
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
