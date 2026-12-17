use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, absolute};
use std::{env, fs, io};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_EMBEDDED_WEB").is_none() {
        return Ok(());
    }
    println!("cargo:rerun-if-env-changed=COLLAB_WEB_PACKAGE");
    let package = env::var_os("COLLAB_WEB_PACKAGE").ok_or_else(|| io::Error::other("Set COLLAB_WEB_PACKAGE to the directory produced by web/build.sh."))?;
    let package = absolute(package)?;
    let manifest = package.join("SHA256SUMS");
    let mut source = format!("const MANIFEST: &[u8] = {};\nconst FILES: &[(&str, &[u8])] = &[\n", include(&manifest)?);
    for line in fs::read_to_string(manifest)?.lines() {
        let path = line.split_once("  ").map_or("", |(_, path)| path);
        let asset = path.strip_prefix("assets/").is_some_and(|file| {
            !file.is_empty() && !file.starts_with('.') && file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
        if !asset && !matches!(path, "live.html" | "licenses.txt") {
            return Err(io::Error::other("Invalid path in the web package manifest.").into());
        }
        writeln!(source, "    ({path:?}, {}),", include(&package.join(path))?)?;
    }
    source.push_str("];\n");
    fs::write(Path::new(&env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR.")?).join("web_assets.rs"), source)?;
    Ok(())
}

fn include(path: &Path) -> io::Result<String> {
    let path = path.to_str().ok_or_else(|| io::Error::other("Web package path must be UTF-8."))?;
    println!("cargo:rerun-if-changed={path}");
    Ok(format!("include_bytes!({path:?})"))
}
