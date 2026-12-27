// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Puts the icon, the version details and the manifest (windows/) into the Windows .exe.
//! Nothing to do for other targets.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=windows");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let env = |name: &str| std::env::var(name).expect(name);
    // The resource compilers take forward slashes, and backslashes only escaped.
    let dir = format!("{}/windows", env("CARGO_MANIFEST_DIR").replace('\\', "/"));
    let version = env("CARGO_PKG_VERSION");
    let numbers = ["MAJOR", "MINOR", "PATCH"]
        .map(|part| env(&format!("CARGO_PKG_VERSION_{part}")))
        .join(",")
        + ",0";
    let license = env("CARGO_PKG_LICENSE");
    // 1 ICON: Explorer and the taskbar show the first icon. 1 24: the manifest of a program.
    // 0x0409, 0x04b0: US English, Unicode strings.
    let script = format!(
        r#"#pragma code_page(65001)
1 ICON "{dir}/harmony.ico"
1 24 "{dir}/app.manifest"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Harmony contributors"
      VALUE "FileDescription", "Harmony"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "harmony-desktop"
      VALUE "LegalCopyright", "2026 Harmony contributors, {license}"
      VALUE "OriginalFilename", "harmony-desktop.exe"
      VALUE "ProductName", "Harmony"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 0x04b0
  END
END
"#
    );
    let path = PathBuf::from(env("OUT_DIR")).join("harmony.rc");
    std::fs::write(&path, script).expect("write the resource script");
    embed_resource::compile(&path, embed_resource::NONE)
        .manifest_required()
        .expect("compile the Windows resources");
}
