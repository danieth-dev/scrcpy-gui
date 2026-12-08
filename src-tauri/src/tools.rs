use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolsStatus {
    pub scrcpy: bool,
    pub adb: bool,
    #[serde(rename = "scrcpyPath")]
    pub scrcpy_path: Option<String>,
    #[serde(rename = "adbPath")]
    pub adb_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub version: String,
    pub name: String,
    pub author: String,
    pub homepage: String,
    pub platform: String,
    pub repository: Option<RepoInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoInfo {
    pub owner: String,
    pub repo: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub ok: bool,
    pub current: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    #[serde(rename = "updateAvailable", skip_serializing_if = "Option::is_none")]
    pub update_available: Option<bool>,
    #[serde(rename = "releaseName", skip_serializing_if = "Option::is_none")]
    pub release_name: Option<String>,
    #[serde(rename = "releaseNotes", skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    #[serde(rename = "htmlUrl", skip_serializing_if = "Option::is_none")]
    pub html_url: Option<String>,
    #[serde(rename = "releasesUrl", skip_serializing_if = "Option::is_none")]
    pub releases_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn resolve_tool(subdir: &str, exe_name: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();

    // 1. Relativo al ejecutable actual y sus directorios superiores (ancestros)
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for ancestor in dir.ancestors().take(6) {
            candidates.push(ancestor.join("vendor").join(subdir).join(exe_name));
            candidates.push(ancestor.join("gui").join("vendor").join(subdir).join(exe_name));
            candidates.push(ancestor.join("resources").join(subdir).join(exe_name));
            candidates.push(ancestor.join("resources").join("vendor").join(subdir).join(exe_name));
            candidates.push(ancestor.join(subdir).join(exe_name));
            candidates.push(ancestor.join(exe_name));
        }
    }

    // 2. Relativo al directorio de trabajo actual y sus directorios superiores
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors().take(6) {
            candidates.push(ancestor.join("vendor").join(subdir).join(exe_name));
            candidates.push(ancestor.join("gui").join("vendor").join(subdir).join(exe_name));
            candidates.push(ancestor.join("resources").join(subdir).join(exe_name));
            candidates.push(ancestor.join("resources").join("vendor").join(subdir).join(exe_name));
            candidates.push(ancestor.join(subdir).join(exe_name));
            candidates.push(ancestor.join(exe_name));
        }
    }

    for path in &candidates {
        if path.is_file() {
            return Some(path.clone());
        }
    }

    // 3. Buscar en el PATH del sistema
    if let Ok(path_var) = std::env::var("PATH") {
        for p in std::env::split_paths(&path_var) {
            let candidate = p.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

#[cfg(target_os = "windows")]
const SCRCPY_BIN: &str = "scrcpy.exe";
#[cfg(not(target_os = "windows"))]
const SCRCPY_BIN: &str = "scrcpy";

#[cfg(target_os = "windows")]
const ADB_BIN: &str = "adb.exe";
#[cfg(not(target_os = "windows"))]
const ADB_BIN: &str = "adb";

pub fn find_scrcpy() -> Option<PathBuf> {
    resolve_tool("scrcpy", SCRCPY_BIN)
}

pub fn find_adb() -> Option<PathBuf> {
    resolve_tool("scrcpy", ADB_BIN)
}

/// Localiza `scrcpy-server` junto al binario `scrcpy`, por variable de entorno
/// `SCRCPY_SERVER_PATH` o en las rutas estándar de Linux (`share/scrcpy/`).
pub fn find_scrcpy_server(scrcpy: &Path) -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("SCRCPY_SERVER_PATH") {
        let p = PathBuf::from(env_path.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(dir) = scrcpy.parent() {
        let same_dir = dir.join("scrcpy-server");
        if same_dir.is_file() {
            return Some(same_dir);
        }
        if let Some(prefix) = dir.parent() {
            let share = prefix.join("share").join("scrcpy").join("scrcpy-server");
            if share.is_file() {
                return Some(share);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        for p in [
            "/usr/local/share/scrcpy/scrcpy-server",
            "/usr/share/scrcpy/scrcpy-server",
            "/app/share/scrcpy/scrcpy-server",
        ] {
            let path = PathBuf::from(p);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

pub fn get_tools_status() -> ToolsStatus {
    let scrcpy_path = find_scrcpy();
    let adb_path = find_adb();

    ToolsStatus {
        scrcpy: scrcpy_path.is_some(),
        adb: adb_path.is_some(),
        scrcpy_path: scrcpy_path.map(|p| p.to_string_lossy().to_string()),
        adb_path: adb_path.map(|p| p.to_string_lossy().to_string()),
    }
}



pub fn get_app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        name: "scrcpy GUI".to_string(),
        author: "danieth-dev".to_string(),
        homepage: "https://github.com/danieth-dev/scrcpy-gui".to_string(),
        platform: std::env::consts::OS.to_string(),
        repository: Some(RepoInfo {
            owner: "danieth-dev".to_string(),
            repo: "scrcpy-gui".to_string(),
        }),
    }
}

fn cmp_semver(a: &str, b: &str) -> i32 {
    let parse = |s: &str| -> Vec<i32> {
        s.trim_start_matches('v')
            .split('.')
            .map(|p| p.parse::<i32>().unwrap_or(0))
            .collect()
    };
    let va = parse(a);
    let vb = parse(b);
    for i in 0..3 {
        let da = *va.get(i).unwrap_or(&0);
        let db = *vb.get(i).unwrap_or(&0);
        if da != db {
            return da - db;
        }
    }
    0
}

pub async fn check_updates() -> UpdateCheckResult {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let owner = "danieth-dev";
    let repo = "scrcpy-gui";
    let url = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
    let releases_url = format!("https://github.com/{owner}/{repo}/releases");

    let client = match reqwest::Client::builder()
        .user_agent(format!("scrcpy-gui/{current}"))
        .build() {
            Ok(c) => c,
            Err(e) => return UpdateCheckResult {
                ok: false,
                current,
                latest: None,
                update_available: None,
                release_name: None,
                release_notes: None,
                html_url: None,
                releases_url: Some(releases_url),
                message: None,
                error: Some(e.to_string()),
            },
        };

    let resp = match client.get(&url).header("Accept", "application/vnd.github+json").send().await {
        Ok(r) => r,
        Err(e) => return UpdateCheckResult {
            ok: false,
            current,
            latest: None,
            update_available: None,
            release_name: None,
            release_notes: None,
            html_url: None,
            releases_url: Some(releases_url),
            message: None,
            error: Some(format!("Error de conexión: {e}")),
        },
    };

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return UpdateCheckResult {
            ok: true,
            current,
            latest: None,
            update_available: Some(false),
            release_name: None,
            release_notes: None,
            html_url: None,
            releases_url: Some(releases_url),
            message: Some("Aún no hay releases en GitHub.".to_string()),
            error: None,
        };
    }

    if !resp.status().is_success() {
        return UpdateCheckResult {
            ok: false,
            current,
            latest: None,
            update_available: None,
            release_name: None,
            release_notes: None,
            html_url: None,
            releases_url: Some(releases_url),
            message: None,
            error: Some(format!("GitHub API error: {}", resp.status())),
        };
    }

    #[derive(Deserialize)]
    struct GhRelease {
        tag_name: Option<String>,
        name: Option<String>,
        body: Option<String>,
        html_url: Option<String>,
    }

    match resp.json::<GhRelease>().await {
        Ok(data) => {
            let raw_tag = data.tag_name.or(data.name.clone()).unwrap_or_default();
            let latest = raw_tag.trim_start_matches('v').to_string();
            let update_available = !latest.is_empty() && cmp_semver(&latest, &current) > 0;
            let message = if update_available {
                format!("Hay una nueva versión: v{latest} (tienes v{current})")
            } else {
                format!("Estás al día (v{current})")
            };

            UpdateCheckResult {
                ok: true,
                current,
                latest: Some(latest),
                update_available: Some(update_available),
                release_name: data.name,
                release_notes: data.body,
                html_url: data.html_url,
                releases_url: Some(releases_url),
                message: Some(message),
                error: None,
            }
        }
        Err(e) => UpdateCheckResult {
            ok: false,
            current,
            latest: None,
            update_available: None,
            release_name: None,
            release_notes: None,
            html_url: None,
            releases_url: Some(releases_url),
            message: None,
            error: Some(e.to_string()),
        },
    }
}

// ── Limpieza de entorno AppImage al lanzar binarios del host (Linux) ──────

/// Filtra de una variable tipo `PATH` (separada por `:`) los segmentos que
/// pertenecen al punto de montaje temporal de un AppImage (`$APPDIR`).
#[cfg_attr(target_os = "windows", allow(dead_code))]
fn filter_appdir_colon_list(value: &str, appdir: &str) -> Option<String> {
    let prefix = appdir.trim_end_matches('/');
    if prefix.is_empty() {
        return Some(value.to_string());
    }
    let kept: Vec<&str> = value
        .split(':')
        .filter(|seg| {
            let s = seg.trim();
            !s.is_empty() && s != prefix && !s.starts_with(&format!("{prefix}/"))
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(":"))
    }
}

/// Limpia variables inyectadas por el runtime de AppImage (`LD_LIBRARY_PATH`,
/// `GTK_PATH`, `QT_PLUGIN_PATH`, `APPDIR`, etc.) antes de lanzar un binario del
/// sistema anfitrión (`/usr/bin/scrcpy`, `/usr/bin/adb`, `avahi-browse`, etc.)
/// para evitar choques de librerías entre el AppImage y la distro del usuario.
#[cfg(not(target_os = "windows"))]
fn appimage_env_cleanup() -> (Vec<&'static str>, Vec<(&'static str, String)>) {
    let Ok(appdir) = std::env::var("APPDIR") else {
        return (Vec::new(), Vec::new());
    };
    let prefix = appdir.trim().trim_end_matches('/');
    if prefix.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut remove: Vec<&'static str> = vec!["APPDIR", "APPIMAGE", "OWD"];
    let mut set: Vec<(&'static str, String)> = Vec::new();

    const COLON_VARS: &[&str] = &[
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "XDG_DATA_DIRS",
        "GTK_PATH",
        "QT_PLUGIN_PATH",
        "QML2_IMPORT_PATH",
        "GST_PLUGIN_SYSTEM_PATH",
        "GST_PLUGIN_PATH",
        "GIO_EXTRA_MODULES",
        "GI_TYPELIB_PATH",
        "GDK_PIXBUF_MODULEDIR",
    ];
    for &var in COLON_VARS {
        if let Ok(val) = std::env::var(var)
            && val.contains(prefix)
        {
            match filter_appdir_colon_list(&val, prefix) {
                Some(clean) => set.push((var, clean)),
                None => remove.push(var),
            }
        }
    }

    const SINGLE_VARS: &[&str] = &[
        "GDK_PIXBUF_MODULE_FILE",
        "GSETTINGS_SCHEMA_DIR",
        "GTK_EXE_PREFIX",
        "GTK_DATA_PREFIX",
        "FONTCONFIG_FILE",
        "SDL_DYNAMIC_API",
    ];
    for &var in SINGLE_VARS {
        if let Ok(val) = std::env::var(var)
            && (val == prefix || val.starts_with(&format!("{prefix}/")))
        {
            remove.push(var);
        }
    }

    (remove, set)
}

#[cfg(not(target_os = "windows"))]
pub fn sanitize_host_cmd(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    let (remove, set) = appimage_env_cleanup();
    for k in remove {
        cmd.env_remove(k);
    }
    for (k, v) in set {
        cmd.env(k, v);
    }
    cmd
}

#[cfg(target_os = "windows")]
pub fn sanitize_host_cmd(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    cmd
}

#[cfg(not(target_os = "windows"))]
pub fn sanitize_host_std_cmd(cmd: &mut std::process::Command) -> &mut std::process::Command {
    let (remove, set) = appimage_env_cleanup();
    for k in remove {
        cmd.env_remove(k);
    }
    for (k, v) in set {
        cmd.env(k, v);
    }
    cmd
}

#[cfg(target_os = "windows")]
#[allow(dead_code)]
pub fn sanitize_host_std_cmd(cmd: &mut std::process::Command) -> &mut std::process::Command {
    cmd
}

// ── Inicio automático con el sistema ──────────────────────────────────────

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn autostart_command(exe: &Path) -> String {
    format!("\"{}\" --autostart", exe.to_string_lossy())
}

#[cfg(target_os = "windows")]
const AUTOSTART_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "windows")]
const AUTOSTART_VALUE: &str = "scrcpy GUI";

#[cfg(target_os = "windows")]
fn reg_cmd() -> std::process::Command {
    let mut cmd = std::process::Command::new("reg.exe");
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000);
    cmd
}

#[cfg(target_os = "windows")]
pub fn get_autostart() -> bool {
    reg_cmd()
        .args(["query", AUTOSTART_KEY, "/v", AUTOSTART_VALUE])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
pub fn set_autostart(enabled: bool) -> Result<bool, String> {
    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("No se pudo localizar el ejecutable: {e}"))?;
        let val = autostart_command(&exe);
        let out = reg_cmd()
            .args([
                "add",
                AUTOSTART_KEY,
                "/v",
                AUTOSTART_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &val,
                "/f",
            ])
            .output()
            .map_err(|e| format!("No se pudo configurar el inicio con Windows: {e}"))?;
        if out.status.success() {
            Ok(true)
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if err.is_empty() {
                "Windows no permitió registrar el inicio automático".into()
            } else {
                err
            })
        }
    } else {
        let _ = reg_cmd()
            .args(["delete", AUTOSTART_KEY, "/v", AUTOSTART_VALUE, "/f"])
            .output();
        Ok(false)
    }
}

#[cfg(not(target_os = "windows"))]
fn xdg_autostart_file() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return Some(PathBuf::from(xdg).join("autostart").join("scrcpy-gui.desktop"));
    }
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join(".config").join("autostart").join("scrcpy-gui.desktop"))
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn format_desktop_entry(exe: &Path) -> String {
    let escaped = exe.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=scrcpy GUI\n\
         Comment=Control de Android y cámara virtual\n\
         Exec=\"{escaped}\" --autostart\n\
         Icon=scrcpy-gui\n\
         Terminal=false\n\
         Categories=Utility;AudioVideo;\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(not(target_os = "windows"))]
pub fn get_autostart() -> bool {
    xdg_autostart_file().is_some_and(|p| p.is_file())
}

#[cfg(not(target_os = "windows"))]
pub fn set_autostart(enabled: bool) -> Result<bool, String> {
    let desktop = xdg_autostart_file()
        .ok_or_else(|| "No se pudo localizar el directorio de inicio automático (~/.config/autostart)".to_string())?;
    if enabled {
        // En AppImage, current_exe apunta a /tmp/.mount_* (temporal); APPIMAGE es la ruta estable.
        let exe = std::env::var("APPIMAGE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok())
            .ok_or_else(|| "No se pudo localizar el ejecutable".to_string())?;
        if let Some(parent) = desktop.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("No se pudo crear {}: {e}", parent.display()))?;
        }
        std::fs::write(&desktop, format_desktop_entry(&exe))
            .map_err(|e| format!("No se pudo guardar el inicio automático: {e}"))?;
        Ok(true)
    } else {
        if desktop.is_file() {
            std::fs::remove_file(&desktop)
                .map_err(|e| format!("No se pudo quitar el inicio automático: {e}"))?;
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tools_status_when_vendored() {
        let vendored = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("vendor")
            .join("scrcpy")
            .join(SCRCPY_BIN);
        if !vendored.is_file() {
            // En CI o clones limpios vendor/scrcpy está vacío por .gitignore.
            return;
        }
        let status = get_tools_status();
        assert!(status.scrcpy, "scrcpy must be found: {:?}", status.scrcpy_path);
        assert!(status.adb, "adb must be found: {:?}", status.adb_path);
    }

    #[test]
    fn compares_semver_versions() {
        assert!(cmp_semver("2.0.1", "2.0.0") > 0);
        assert!(cmp_semver("v2.1.0", "2.0.9") > 0);
        assert_eq!(cmp_semver("v2.0.0", "2.0.0"), 0);
        assert!(cmp_semver("1.9.9", "2.0.0") < 0);
    }

    #[test]
    fn formats_autostart_command_with_quotes() {
        let p = PathBuf::from(r"C:\Program Files\scrcpy GUI\scrcpy-gui.exe");
        assert_eq!(
            autostart_command(&p),
            r#""C:\Program Files\scrcpy GUI\scrcpy-gui.exe" --autostart"#
        );
    }

    #[test]
    fn formats_linux_desktop_entry() {
        let entry = format_desktop_entry(Path::new("/opt/scrcpy GUI/scrcpy-gui.AppImage"));
        assert!(entry.contains("[Desktop Entry]"));
        assert!(entry.contains("Exec=\"/opt/scrcpy GUI/scrcpy-gui.AppImage\" --autostart"));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
    }

    #[test]
    fn filters_appdir_segments_from_ld_library_path() {
        let appdir = "/tmp/.mount_scrcpyAbCd";
        assert_eq!(
            filter_appdir_colon_list(
                "/tmp/.mount_scrcpyAbCd/usr/lib:/usr/local/lib:/tmp/.mount_scrcpyAbCd/usr/lib/x86_64-linux-gnu",
                appdir
            ),
            Some("/usr/local/lib".to_string())
        );
        assert_eq!(
            filter_appdir_colon_list("/tmp/.mount_scrcpyAbCd/usr/lib", appdir),
            None
        );
    }
}

