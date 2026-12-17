use std::{env, fs, path::PathBuf, process::Command};

// A regular Cargo shell may not have the Windows SDK on PATH.
fn resource_compiler() -> PathBuf {
    let path = env::var_os("PATH").unwrap_or_default();
    if let Some(rc) = env::split_paths(&path)
        .map(|p| p.join("rc.exe"))
        .find(|p| p.is_file())
    {
        return rc;
    }
    let kits =
        PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap()).join(r"Windows Kits\10\bin");
    fs::read_dir(kits)
        .expect("Install the Windows SDK or put rc.exe on PATH")
        .flatten()
        .map(|entry| entry.path().join(r"x64\rc.exe"))
        .filter(|p| p.is_file())
        .max()
        .expect("Windows SDK x64 resource compiler not found")
}

fn main() {
    println!("cargo:rerun-if-changed=RefBoard.ico");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let script = out.join("RefBoard.rc");
    let res = out.join("RefBoard.res");
    fs::write(&script, "101 ICON \"RefBoard.ico\"\r\n").unwrap();
    let status = Command::new(resource_compiler())
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg(&script)
        .status()
        .expect("Could not run rc.exe");
    assert!(status.success(), "Could not compile RefBoard.ico");
    println!("cargo:rustc-link-arg={}", res.display());
}
