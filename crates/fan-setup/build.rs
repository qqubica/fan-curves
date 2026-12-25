//! Embeds the app mark and a manifest, and puts every file of the folder
//! FAN_SETUP_PAYLOAD into the program. Only windows/package.ps1 sets it: that
//! folder has the release programs, install.ps1 and the licenses. Without it
//! the program still builds, and says at its start that it is empty.
#[path = "../fan-core/src/icon.rs"]
#[allow(dead_code)]
mod icon;

use std::path::PathBuf;

/// Common Controls 6 is what has the task dialog. "asInvoker" also keeps
/// Windows from asking for administrator rights only because of the name
/// "Setup"; the program asks itself, and only when they are needed.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency><dependentAssembly>
    <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
      processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
  </dependentAssembly></dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
    <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
  </application></compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
  </windowsSettings></application>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../fan-core/src/icon.rs");
    println!("cargo:rerun-if-env-changed=FAN_SETUP_PAYLOAD");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    let mut files = Vec::new();
    if let Some(folder) = std::env::var_os("FAN_SETUP_PAYLOAD") {
        println!("cargo:rerun-if-changed={}", PathBuf::from(&folder).display());
        for entry in std::fs::read_dir(&folder).expect("read FAN_SETUP_PAYLOAD") {
            let path = entry.expect("read FAN_SETUP_PAYLOAD").path();
            println!("cargo:rerun-if-changed={}", path.display());
            files.push((path.file_name().unwrap().to_str().unwrap().to_string(), path));
        }
        files.sort();
    }
    let list: String = files.iter().map(|(name, path)| format!("    ({name:?}, include_bytes!({path:?})),\n")).collect();
    std::fs::write(out.join("payload.rs"), format!("pub const FILES: &[(&str, &[u8])] = &[\n{list}];\n"))
        .expect("write payload.rs");

    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !(windows && msvc) {
        return; // only MSVC's linker takes a .res as input
    }
    let res = out.join("setup.res");
    std::fs::write(&res, icon::windows_res_with(Some(MANIFEST))).expect("write setup.res");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
