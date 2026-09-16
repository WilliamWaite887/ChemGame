use std::env;
use std::fs;
use std::path::PathBuf;

/// Copies the target platform's Steam library from the SDK next to the built
/// executable, so `steamworks-sys`'s dynamically-loaded API can actually be
/// found at runtime (see `crates/bevy_replicon_renet2_patched/PATCH_NOTES.md`
/// for why the Steam transport needs the real SDK at all).
///
/// Reads `STEAM_SDK_LOCATION` from the build environment and no-ops
/// quietly if it isn't set, so this stays harmless on a machine without the
/// SDK — only the Steam transport needs it; the LAN/dev path does not.
fn main() {
    // The Steam asset key is compiled into packed builds. Cargo must rebuild
    // the executable when a release operator intentionally rotates it.
    println!("cargo:rerun-if-env-changed=CHEMGAME_ASSET_KEY");

    println!("cargo:rerun-if-env-changed=STEAM_SDK_LOCATION");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if os == "linux" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
    }
    let (folder, library) = match (os.as_str(), arch.as_str()) {
        ("windows", "x86_64") => ("win64", "steam_api64.dll"),
        ("linux", "x86_64") => ("linux64", "libsteam_api.so"),
        _ => return,
    };
    let Ok(sdk) = env::var("STEAM_SDK_LOCATION") else {
        return;
    };

    let dll = PathBuf::from(&sdk)
        .join("redistributable_bin")
        .join(folder)
        .join(library);
    println!("cargo:rerun-if-changed={}", dll.display());
    if !dll.exists() {
        println!(
            "cargo:warning=STEAM_SDK_LOCATION is set but {} was not found \
             — Steam transport builds will fail to run until it exists",
            dll.display()
        );
        return;
    }

    // OUT_DIR is target/<profile>/build/<crate>-<hash>/out; the built
    // executable lives three directories up, at target/<profile>/.
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is always set by cargo"));
    let target_dir = out_dir
        .ancestors()
        .nth(3)
        .expect("OUT_DIR should be nested three levels under target/<profile>/")
        .to_path_buf();

    let dest = target_dir.join(library);
    if let Err(e) = fs::copy(&dll, &dest) {
        println!(
            "cargo:warning=failed to copy Steam library to {}: {e}",
            dest.display()
        );
    }

    // Cargo test executables are placed in deps/ on Linux as well.
    let deps = target_dir.join("deps");
    if deps.is_dir() {
        if let Err(error) = fs::copy(&dll, deps.join(library)) {
            println!("cargo:warning=failed to stage Steam library for tests: {error}");
        }
    }
}
