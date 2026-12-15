//! Embeds the Windows resources: icon, application manifest and version information.
//! Uses `llvm-rc` when cross-compiling and `rc.exe` on Windows (via `embed-resource`).

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources/app.manifest");
    println!("cargo:rerun-if-changed=../assets/icon/app.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts: Vec<u16> = version
        .split(['.', '-', '+'])
        .take(3)
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    parts.resize(4, 0);
    let commas = parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let esc = |p: PathBuf| p.display().to_string().replace('\\', "\\\\");
    let icon = esc(manifest_dir
        .join("..")
        .join("assets")
        .join("icon")
        .join("app.ico"));
    let manifest = esc(manifest_dir.join("resources").join("app.manifest"));

    // Numeric constants instead of <winres.h> so no SDK headers are needed:
    // 24 = RT_MANIFEST, 1 = CREATEPROCESS_MANIFEST_RESOURCE_ID,
    // 0x40004 = VOS_NT_WINDOWS32, 1 = VFT_APP, 0x0409/1200 = en-US / Unicode.
    let mut rc = String::new();
    let _ = writeln!(rc, "1 ICON \"{icon}\"");
    let _ = writeln!(rc, "1 24 \"{manifest}\"");
    let _ = writeln!(rc, "1 VERSIONINFO");
    let _ = writeln!(rc, "FILEVERSION {commas}");
    let _ = writeln!(rc, "PRODUCTVERSION {commas}");
    let _ = writeln!(rc, "FILEFLAGSMASK 0x3f");
    let _ = writeln!(rc, "FILEFLAGS 0x0");
    let _ = writeln!(rc, "FILEOS 0x40004");
    let _ = writeln!(rc, "FILETYPE 0x1");
    let _ = writeln!(rc, "FILESUBTYPE 0x0");
    let _ = writeln!(rc, "BEGIN");
    let _ = writeln!(rc, "  BLOCK \"StringFileInfo\"");
    let _ = writeln!(rc, "  BEGIN");
    let _ = writeln!(rc, "    BLOCK \"040904B0\"");
    let _ = writeln!(rc, "    BEGIN");
    for (k, v) in [
        ("CompanyName", "Martijn Hoogenbosch"),
        ("FileDescription", "Teams HA Link"),
        ("FileVersion", version.as_str()),
        ("InternalName", "teams-ha-link"),
        (
            "LegalCopyright",
            "Copyright (c) 2026 Martijn Hoogenbosch. MIT licence.",
        ),
        ("OriginalFilename", "teams-ha-link.exe"),
        ("ProductName", "Teams HA Link"),
        ("ProductVersion", version.as_str()),
    ] {
        let _ = writeln!(rc, "      VALUE \"{k}\", \"{v}\"");
    }
    let _ = writeln!(rc, "    END");
    let _ = writeln!(rc, "  END");
    let _ = writeln!(rc, "  BLOCK \"VarFileInfo\"");
    let _ = writeln!(rc, "  BEGIN");
    let _ = writeln!(rc, "    VALUE \"Translation\", 0x0409, 1200");
    let _ = writeln!(rc, "  END");
    let _ = writeln!(rc, "END");

    let rc_path = out_dir.join("app.rc");
    if let Err(e) = fs::write(&rc_path, rc) {
        panic!("cannot write resource script: {e}");
    }
    if let Err(e) = embed_resource::compile(&rc_path, embed_resource::NONE).manifest_required() {
        panic!("resource compilation failed: {e}");
    }
}
