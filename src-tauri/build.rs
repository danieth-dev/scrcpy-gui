fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_pipewire_headers)");
    #[cfg(target_os = "linux")]
    compile_pipewire_shim();
    tauri_build::build();
}

#[cfg(target_os = "linux")]
fn compile_pipewire_shim() {
    use std::path::PathBuf;
    use std::process::Command;

    println!("cargo:rerun-if-changed=src/vcam/linux_pw_shim.c");

    let mut include_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(out) = Command::new("pkg-config")
        .args(["--cflags-only-I", "libpipewire-0.3"])
        .output()
        && out.status.success()
    {
        for tok in String::from_utf8_lossy(&out.stdout).split_whitespace() {
            if let Some(dir) = tok.strip_prefix("-I") {
                include_dirs.push(PathBuf::from(dir));
            }
        }
    }
    for fallback in ["/usr/include/pipewire-0.3", "/usr/include/spa-0.2"] {
        let p = PathBuf::from(fallback);
        if p.is_dir() && !include_dirs.contains(&p) {
            include_dirs.push(p);
        }
    }

    let has_pw_header = include_dirs
        .iter()
        .any(|d| d.join("pipewire").join("pipewire.h").is_file());
    let has_spa_header = include_dirs
        .iter()
        .any(|d| d.join("spa").join("pod").join("builder.h").is_file());

    if has_pw_header && has_spa_header {
        let mut build = cc::Build::new();
        build
            .file("src/vcam/linux_pw_shim.c")
            .includes(&include_dirs)
            .flag("-O2")
            .flag("-Wall")
            .flag("-Wextra")
            .flag("-Wno-unused-parameter");
        build.compile("scrcpy_pw_shim");
        // Enlazar SOLO libdl (dlopen en tiempo de ejecución; NUNCA -lpipewire-0.3).
        println!("cargo:rustc-link-lib=dl");
        println!("cargo:rustc-cfg=has_pipewire_headers");
    } else {
        println!(
            "cargo:warning=Cabeceras libpipewire-0.3-dev no encontradas; compilando sin soporte PipeWire dinámico (se usará v4l2loopback)."
        );
    }
}
