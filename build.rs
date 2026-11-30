use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=STEAM_SDK_LOCATION");

    let target = env::var("TARGET").unwrap_or_default();
    let out_dir = match env::var("OUT_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => return,
    };

    let lib_file = if target.contains("windows") {
        if target.contains("i686") {
            "steam_api.dll"
        } else {
            "steam_api64.dll"
        }
    } else if target.contains("darwin") {
        "libsteam_api.dylib"
    } else if target.contains("linux") {
        "libsteam_api.so"
    } else {
        return;
    };

    // Embed relative runtime search paths so the compiled binary and `cargo test` executables
    // automatically locate `libsteam_api.so` / `libsteam_api.dylib` in `target/<profile>/`.
    if target.contains("linux") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/..");
    } else if target.contains("darwin") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/..");
    }

    // Locate `<target-dir>/[<triple>/]<profile>/build` across both classic
    // (`build/<pkg>-<hash>/out`) and newer (`build/<pkg>/<hash>/out`) Cargo layouts.
    let Some(build_dir) = out_dir
        .ancestors()
        .find(|p| p.file_name() == Some(OsStr::new("build")))
    else {
        return;
    };
    let Some(profile_dir) = build_dir.parent() else {
        return;
    };

    let Some(steam_lib_path) = find_steamworks_sys_lib(build_dir, lib_file) else {
        return;
    };

    if target.contains("linux")
        && let Some(parent) = steam_lib_path.parent()
    {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", parent.display());
    }

    // Copy the shared library alongside the final binary so `cargo run`, `cargo test`,
    // and direct execution of `target/<profile>/bevy_aim_trainer` work out of the box.
    copy_if_needed(&steam_lib_path, &profile_dir.join(lib_file));

    if target.contains("windows") {
        let deps_dir = profile_dir.join("deps");
        if deps_dir.is_dir() {
            copy_if_needed(&steam_lib_path, &deps_dir.join(lib_file));
        }
    }
}

fn find_steamworks_sys_lib(build_dir: &Path, lib_file: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(build_dir).ok()?;
    let mut candidates = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let entry_path = entry.path();

        if name_str == "steamworks-sys" && entry_path.is_dir() {
            // Newer Cargo layout: `build/steamworks-sys/<hash>/out/<lib_file>`
            if let Ok(hash_entries) = fs::read_dir(&entry_path) {
                for hash_entry in hash_entries.flatten() {
                    let candidate = hash_entry.path().join("out").join(lib_file);
                    if candidate.is_file() {
                        candidates.push(candidate);
                    }
                }
            }
        } else if name_str.starts_with("steamworks-sys-") && entry_path.is_dir() {
            // Classic Cargo layout: `build/steamworks-sys-<hash>/out/<lib_file>`
            let candidate = entry_path.join("out").join(lib_file);
            if candidate.is_file() {
                candidates.push(candidate);
            }
        }
    }

    candidates.into_iter().max_by_key(|path| {
        fs::metadata(path)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH)
    })
}

fn copy_if_needed(src: &Path, dst: &Path) {
    let should_copy = match (fs::metadata(src), fs::metadata(dst)) {
        (Ok(src_meta), Ok(dst_meta)) => {
            src_meta.len() != dst_meta.len() || src_meta.modified().ok() > dst_meta.modified().ok()
        }
        (Ok(_), Err(_)) => true,
        _ => false,
    };

    if should_copy {
        let _ = fs::copy(src, dst);
    }
}
