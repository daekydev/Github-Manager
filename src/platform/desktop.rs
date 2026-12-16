//! Desktop implementation used for development and testing of the same native Rust code.

use std::fs;
use std::path::PathBuf;

fn state_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(|dir| PathBuf::from(dir).join("GitHubManager").join("state.json"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|dir| {
            PathBuf::from(dir)
                .join("Library")
                .join("Application Support")
                .join("GitHubManager")
                .join("state.json")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(".local").join("share"))
            });
        base.map(|dir| dir.join("github-manager").join("state.json"))
    }
}

pub fn load_state() -> Option<String> {
    let path = state_path()?;
    fs::read_to_string(path).ok()
}

pub fn save_state(value: &str) -> Result<(), String> {
    let path = state_path().ok_or_else(|| "Veri klasörü bulunamadı.".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Veri klasörü oluşturulamadı: {err}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, value).map_err(|err| format!("Durum yazılamadı: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|err| format!("Durum kaydedilemedi: {err}"))?;
    Ok(())
}

pub fn clipboard_get_text() -> Option<String> {
    // Desktop text fields get paste from egui/winit; the paste button is Android-only.
    None
}

pub fn clipboard_set_text(_text: &str) -> Result<(), String> {
    Ok(())
}

pub fn start_background_sync(_text: &str) -> Result<(), String> {
    Ok(())
}

pub fn update_sync_notification(_title: &str, _text: &str) {}

pub fn finish_sync_notification(_ok: bool, _title: &str, _text: &str) {}

pub fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let result: Result<std::process::Child, std::io::Error> =
        Err(std::io::Error::other("desteklenmeyen platform"));

    result
        .map(|_| ())
        .map_err(|err| format!("Tarayıcı açılamadı: {err}"))
}
