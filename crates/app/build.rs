//! Gives `cairn.exe` its icon and version details. Nothing to do for other systems: on macOS
//! both belong to the app bundle (`packaging/macos`).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        windows::embed_resources();
    }
}

#[cfg(windows)]
mod windows {
    use std::path::PathBuf;
    use std::{env, fs};

    /// There's no manifest here, because GPUI links its own into every program that uses it, and
    /// a second one fails the link. GPUI's covers DPI. `packaging/windows/package.ps1` adds long
    /// paths to it.
    pub fn embed_resources() {
        let var = |name: &str| env::var(name).expect("cargo sets it for build scripts");
        let app = PathBuf::from(var("CARGO_MANIFEST_DIR"));
        let icon = app.join("../../assets/icon/cairn.ico");
        println!("cargo::rerun-if-changed={}", icon.display());
        let version = var("CARGO_PKG_VERSION");
        let numbers = ["MAJOR", "MINOR", "PATCH"]
            .map(|part| var(&format!("CARGO_PKG_VERSION_{part}")))
            .join(",");
        // Icon 1 is the one GPUI gives its windows. 1033 and 1200 are US English in UTF-16.
        let script = format!(
            r#"#pragma code_page(65001)
1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "The Cairn developers"
      VALUE "FileDescription", "Cairn"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "cairn"
      VALUE "OriginalFilename", "cairn.exe"
      VALUE "ProductName", "Cairn"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
            icon = icon.display().to_string().replace('\\', "/"),
        );
        let rc = PathBuf::from(var("OUT_DIR")).join("cairn.rc");
        fs::write(&rc, script).expect("write the resource script");
        embed_resource::compile_for(&rc, ["cairn"], embed_resource::NONE)
            .manifest_required()
            .expect("compile the icon and version details");
    }
}
