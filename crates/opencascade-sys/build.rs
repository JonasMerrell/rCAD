/// Minimum compatible version of OpenCASCADE library (major, minor)
///
/// Pre-installed OpenCASCADE library will be checked for compatibility using semver rules.
const OCCT_VERSION: (u8, u8) = (7, 8);

/// The list of used OpenCASCADE libraries which needs to be linked with.
const OCCT_LIBS: &[&str] = &[
    "TKHLR",
    "TKMath",
    "TKernel",
    "TKDE",
    "TKFeat",
    "TKGeomBase",
    "TKG2d",
    "TKG3d",
    "TKTopAlgo",
    "TKGeomAlgo",
    "TKBRep",
    "TKPrim",
    "TKDESTEP",
    "TKDEIGES",
    "TKDESTL",
    "TKMesh",
    "TKShHealing",
    "TKFillet",
    "TKBool",
    "TKBO",
    "TKOffset",
    "TKXSBase",
    "TKCAF",
    "TKLCAF",
    "TKXCAF",
    "TKVCAF",
    "TKV3d",
    "TKService",
    "TKCDF",
];

fn main() {
    let target = std::env::var("TARGET").expect("No TARGET environment variable defined");
    let is_windows = target.to_lowercase().contains("windows");
    let is_windows_gnu = target.to_lowercase().contains("windows-gnu");

    let occt_config = OcctConfig::detect();

    let lib_type = if occt_config.is_dynamic { "dylib" } else { "static" };
    for lib in OCCT_LIBS {
        println!("cargo:rustc-link-lib={lib_type}={lib}");
    }

    if is_windows {
        println!("cargo:rustc-link-lib=dylib=user32");
    }

    // TODO(bschwind) - Iterate over the src/ directory to populate this.
    let rust_bridges = [
        "src/b_rep.rs",
        "src/b_rep_adaptor.rs",
        "src/b_rep_algo_api.rs",
        "src/b_rep_bnd_lib.rs",
        "src/b_rep_builder_api.rs",
        "src/b_rep_feat.rs",
        "src/b_rep_fillet_api.rs",
        "src/b_rep_g_prop.rs",
        "src/b_rep_int_curve_surface.rs",
        "src/b_rep_lib.rs",
        "src/b_rep_mesh.rs",
        "src/b_rep_offset_api.rs",
        "src/b_rep_prim_api.rs",
        "src/b_rep_tools.rs",
        "src/bin_tools.rs",
        "src/bnd.rs",
        "src/bop_algo.rs",
        "src/geom.rs",
        "src/geom2d.rs",
        "src/geom_abs.rs",
        "src/geom_api.rs",
        "src/g_prop.rs",
        "src/gc.rs",
        "src/gc_pnts.rs",
        "src/gp.rs",
        "src/if_select.rs",
        "src/iges_control.rs",
        "src/law.rs",
        "src/message.rs",
        "src/poly.rs",
        "src/shape_analysis.rs",
        "src/shape_upgrade.rs",
        "src/standard.rs",
        "src/step_control.rs",
        "src/stl_api.rs",
        "src/t_col_gp.rs",
        "src/top_abs.rs",
        "src/top_exp.rs",
        "src/top_loc.rs",
        "src/top_tools.rs",
        "src/topo_ds.rs",
        "src/extra.rs",
    ];

    let mut build = cxx_build::bridges(rust_bridges);

    // OCCT itself is built with OCC_CONVERT_SIGNALS everywhere but MSVC: match it, so
    // OCC_CATCH_SIGNALS turns a crash inside OCCT into an exception (see ex_catch_signals)
    if is_windows_gnu || !target.to_lowercase().contains("msvc") {
        build.define("OCC_CONVERT_SIGNALS", "TRUE");
    }

    // OCCT's list of open try blocks, per thread instead of behind one lock (see include/error_handler.hxx)
    if !is_windows && !occt_config.is_dynamic {
        match without_error_handler(&occt_config, || build.get_archiver()) {
            Ok(dir) => {
                // searched before OCCT's own folder, which is only added below
                println!("cargo:rustc-link-search=native={}", dir.display());
                build.define("RCAD_ERROR_HANDLER", "TRUE");
            }
            Err(e) => println!("cargo:warning=OCCT's own Standard_ErrorHandler is used, booleans are slower on many cores: {e}"),
        }
    }
    println!("cargo:rustc-link-search=native={}", occt_config.library_dir.to_str().unwrap());

    if let "windows" = std::env::consts::OS {
        let current = std::env::current_dir().unwrap();
        build.include(current.parent().unwrap());
    }

    // With MSVC, OCCT declares `Handle_X` as a class derived from `opencascade::handle<X>`
    // instead of a typedef, which breaks the bindings that treat the two as one type.
    // OCCT's own API only uses `opencascade::handle<X>`, so the bindings can see the
    // typedef form: put a patched Standard_Handle.hxx ahead of OCCT's headers.
    if target.contains("msvc") {
        let src = std::fs::read_to_string(occt_config.include_dir.join("Standard_Handle.hxx")).expect("Standard_Handle.hxx");
        let patched = src.replace("#if (defined(_MSC_VER) && _MSC_VER >= 1800)", "#if 0");
        assert!(patched != src, "Standard_Handle.hxx changed: update the MSVC handle patch");
        let dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("occt-override");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Standard_Handle.hxx"), patched).unwrap();
        build.include(dir);
    }

    build
        .cpp(true)
        .flag_if_supported("-std=c++11")
        .define("_USE_MATH_DEFINES", "TRUE")
        .include(occt_config.include_dir)
        .include("include")
        .compile("rust-occt");

    println!("cargo:rustc-link-lib=static=rust-occt");

    for bridge in rust_bridges {
        println!("cargo:rerun-if-changed={bridge}");
    }
    for header in ["include/extra.hxx", "include/error_handler.hxx"] {
        println!("cargo:rerun-if-changed={header}");
    }
}

/// A folder with a copy of OCCT's libTKernel.a without Standard_ErrorHandler, which include/error_handler.hxx
/// defines instead.
fn without_error_handler(occt: &OcctConfig, archiver: impl Fn() -> std::process::Command) -> Result<std::path::PathBuf, String> {
    let dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("tkernel");
    let lib = dir.join("libTKernel.a");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&lib);
    std::fs::copy(occt.library_dir.join("libTKernel.a"), &lib).map_err(|e| format!("libTKernel.a: {e}"))?;
    let member = "Standard_ErrorHandler.cxx.o";
    let ar = |op: &str| {
        let o = archiver().arg(op).arg(&lib).args((op == "d").then_some(member)).output().map_err(|e| format!("ar: {e}"))?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned()).ok_or_else(|| String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let has = |list: &str| list.lines().any(|l| l.trim() == member);
    let ok = has(&ar("t")?) && ar("d").is_ok() && !has(&ar("t")?);
    if !ok {
        let _ = std::fs::remove_file(&lib);
        return Err(format!("no {member} to leave out of libTKernel.a"));
    }
    Ok(dir)
}

struct OcctConfig {
    include_dir: std::path::PathBuf,
    library_dir: std::path::PathBuf,
    is_dynamic: bool,
}

impl OcctConfig {
    /// Find OpenCASCADE library using cmake
    fn detect() -> Self {
        println!("cargo:rerun-if-env-changed=DEP_OCCT_ROOT");

        // Add path to builtin OCCT
        #[cfg(feature = "builtin")]
        std::env::set_var("DEP_OCCT_ROOT", builtin::occt_root().as_os_str());

        let dst =
            std::panic::catch_unwind(|| cmake::Config::new("OCCT").register_dep("occt").build());

        #[cfg(feature = "builtin")]
        let dst = dst.expect("Builtin OpenCASCADE library not found.");

        #[cfg(not(feature = "builtin"))]
        let dst = dst.expect("Pre-installed OpenCASCADE library not found. You can use `builtin` feature if you do not want to install OCCT libraries system-wide.");

        let cfg = std::fs::read_to_string(dst.join("share").join("occ_info.txt"))
            .expect("Something went wrong when detecting OpenCASCADE library.");

        let mut version_major: Option<u8> = None;
        let mut version_minor: Option<u8> = None;
        let mut include_dir: Option<std::path::PathBuf> = None;
        let mut library_dir: Option<std::path::PathBuf> = None;
        let mut is_dynamic: bool = false;

        for line in cfg.lines() {
            if let Some((var, val)) = line.split_once('=') {
                match var {
                    "VERSION_MAJOR" => version_major = val.parse().ok(),
                    "VERSION_MINOR" => version_minor = val.parse().ok(),
                    "INCLUDE_DIR" => include_dir = val.parse().ok(),
                    "LIBRARY_DIR" => library_dir = val.parse().ok(),
                    "BUILD_SHARED_LIBS" => is_dynamic = val == "ON",
                    _ => (),
                }
            }
        }

        if let (Some(version_major), Some(version_minor), Some(include_dir), Some(library_dir)) =
            (version_major, version_minor, include_dir, library_dir)
        {
            if version_major != OCCT_VERSION.0 || version_minor < OCCT_VERSION.1 {
                #[cfg(feature = "builtin")]
                panic!("Builtin OpenCASCADE library found but version is not met (found {}.{} but {}.{} required). Please fix OCCT_VERSION in build script of `opencascade-sys` crate or submodule OCCT in `occt-sys` crate.",
                       version_major, version_minor, OCCT_VERSION.0, OCCT_VERSION.1);

                #[cfg(not(feature = "builtin"))]
                panic!("Pre-installed OpenCASCADE library found but version is not met (found {}.{} but {}.{} required). Please provide required version or use `builtin` feature.",
                       version_major, version_minor, OCCT_VERSION.0, OCCT_VERSION.1);
            }

            Self { include_dir, library_dir, is_dynamic }
        } else {
            panic!("OpenCASCADE library found but something wrong with config.");
        }
    }
}

/// Where the builtin OpenCASCADE comes from. Building it from source takes most of a clean
/// build (half an hour or more), so a build looks, in order, for:
///
/// 1. `RCAD_OCCT_DIR`: an OCCT 7.8 install you point it at (one you built, or a conda env's
///    prefix: `conda install -c conda-forge occt=7.8`; a shared-library install needs its
///    `lib` folder on the loader's path at run time).
/// 2. A copy in the per-user cache (`RCAD_OCCT_CACHE`, or the platform's cache folder), shared
///    by every clone, worktree and `cargo clean`.
/// 3. `target/OCCT` (CI restores it from its cache), copied into the user cache.
/// 4. A prebuilt copy from the project's releases, checked against the SHA-256 pinned below,
///    unpacked into the user cache. `RCAD_OCCT_DOWNLOAD=0` (or `CARGO_NET_OFFLINE`) skips it.
/// 5. A build from source into `target/OCCT`, then copied into the user cache.
#[cfg(feature = "builtin")]
mod builtin {
    use std::{
        env,
        fs,
        path::{Path, PathBuf},
        process::Command,
    };

    const OCCT_VER: &str = "7.8.1";
    const RELEASE_URL: &str = "https://github.com/JonasMerrell/rCAD/releases/download/occt-7.8.1";

    /// The prebuilt archives (`occt-<ver>-<target>.tar.gz`, built by .github/workflows/occt.yml)
    /// and their SHA-256. A target that isn't listed builds from source.
    const PREBUILT: &[(&str, &str)] = &[
        ("aarch64-apple-darwin", "b29744b93a067da5f88255feeb7165042f908311b8dfba9ad7a35dac2def4a43"),
        ("x86_64-pc-windows-msvc", "ae7e1dddd5f7973e809b43c53424e622277b83ab727396b9cf7aa555113f5c5c"),
        ("x86_64-unknown-linux-gnu", "3f3286dfb46f82ddb8a48917ef6d5afde6510bdb4d9002e5a9abcbe9cf7219d5"),
    ];

    pub fn occt_root() -> PathBuf {
        for var in ["RCAD_OCCT_DIR", "RCAD_OCCT_CACHE", "RCAD_OCCT_DOWNLOAD", "RCAD_OCCT_URL", "CARGO_NET_OFFLINE"] {
            println!("cargo:rerun-if-env-changed={var}");
        }
        if let Some(dir) = env::var_os("RCAD_OCCT_DIR").filter(|v| !v.is_empty()) {
            let dir = PathBuf::from(dir);
            assert!(installed(&dir), "RCAD_OCCT_DIR={} has no OCCT install (include/ and lib/)", dir.display());
            return dir;
        }
        let target = env::var("TARGET").unwrap();
        let cache = cache_root().map(|c| c.join(format!("occt-{OCCT_VER}-{target}")));
        if let Some(c) = cache.as_ref().filter(|c| installed(c)) {
            return c.clone();
        }
        let local = occt_sys::occt_path();
        if installed(&local) {
            if let Some(c) = &cache {
                store(&local, c);
            }
            return local;
        }
        if let Some(c) = &cache {
            if let Some(sha) = PREBUILT.iter().find(|(t, _)| *t == target).map(|(_, s)| *s) {
                let off = env::var("RCAD_OCCT_DOWNLOAD").is_ok_and(|v| v == "0")
                    || env::var("CARGO_NET_OFFLINE").is_ok_and(|v| v == "true" || v == "1");
                if !off {
                    match download(&target, sha, c) {
                        Ok(()) => return c.clone(),
                        Err(e) => println!("cargo:warning=prebuilt OpenCASCADE not used ({e}); building it from source"),
                    }
                }
            }
        }
        println!("cargo:warning=building OpenCASCADE {OCCT_VER} from source (once per machine; it is cached afterwards)");
        occt_sys::build_occt();
        if let Some(c) = &cache {
            store(&local, c);
        }
        local
    }

    fn installed(dir: &Path) -> bool {
        dir.join("include").join("Standard_Handle.hxx").exists()
            && fs::read_dir(dir.join("lib")).map(|mut d| d.next().is_some()).unwrap_or(false)
    }

    fn cache_root() -> Option<PathBuf> {
        if let Some(v) = env::var_os("RCAD_OCCT_CACHE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(v));
        }
        let home = || env::var_os("HOME").map(PathBuf::from);
        // a build script runs on the host, so cfg! here is the host's: the cache is the builder's
        let base = if cfg!(windows) {
            env::var_os("LOCALAPPDATA").map(PathBuf::from)
        } else if cfg!(target_os = "macos") {
            home().map(|h| h.join("Library").join("Caches"))
        } else {
            env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| home().map(|h| h.join(".cache")))
        };
        base.map(|b| b.join("rcad"))
    }

    /// Copy an install (without its cmake build tree) into the cache, through a temporary
    /// folder and a rename so a second build running at the same time never sees half of it.
    fn store(from: &Path, to: &Path) {
        let tmp = to.with_extension(format!("tmp{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let ok = fs::read_dir(from).map(|rd| {
            rd.flatten().filter(|e| e.file_name() != "build").all(|e| copy_tree(&e.path(), &tmp.join(e.file_name())).is_ok())
        });
        if ok.unwrap_or(false) && fs::rename(&tmp, to).is_ok() {
            return;
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
        if from.is_dir() {
            fs::create_dir_all(to)?;
            for e in fs::read_dir(from)? {
                let e = e?;
                copy_tree(&e.path(), &to.join(e.file_name()))?;
            }
            Ok(())
        } else {
            fs::copy(from, to).map(|_| ())
        }
    }

    fn download(target: &str, sha: &str, to: &Path) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        let name = format!("occt-{OCCT_VER}-{target}.tar.gz");
        let base = env::var("RCAD_OCCT_URL").unwrap_or_else(|_| RELEASE_URL.into());
        let out = PathBuf::from(env::var("OUT_DIR").unwrap());
        let file = out.join(&name);
        println!("cargo:warning=downloading prebuilt OpenCASCADE {OCCT_VER} ({name})");
        let st = Command::new("curl")
            .args(["-fsSL", "--retry", "3", "-o"])
            .arg(&file)
            .arg(format!("{base}/{name}"))
            .status()
            .map_err(|e| format!("curl: {e}"))?;
        if !st.success() {
            return Err(format!("curl exited with {st}"));
        }
        let got = format!("{:x}", Sha256::digest(fs::read(&file).map_err(|e| e.to_string())?));
        if got != sha {
            let _ = fs::remove_file(&file);
            return Err(format!("{name}: SHA-256 {got}, expected {sha}"));
        }
        let tmp = to.with_extension(format!("tmp{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        // Windows: its own bsdtar (System32), not a GNU tar from Git that reads `C:\...` as a host name
        let tar = env::var_os("SystemRoot")
            .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
            .filter(|t| cfg!(windows) && t.exists())
            .unwrap_or_else(|| PathBuf::from("tar"));
        let st = Command::new(tar).arg("-xzf").arg(&file).arg("-C").arg(&tmp).status().map_err(|e| format!("tar: {e}"))?;
        let _ = fs::remove_file(&file);
        if !st.success() || !installed(&tmp) {
            let _ = fs::remove_dir_all(&tmp);
            return Err(format!("{name}: could not unpack it"));
        }
        if fs::rename(&tmp, to).is_err() {
            let _ = fs::remove_dir_all(&tmp);
            if !installed(to) {
                return Err(format!("could not move it into {}", to.display()));
            }
        }
        Ok(())
    }
}
