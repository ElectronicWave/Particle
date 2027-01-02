use std::{
    path::Path,
    process::{Command, Stdio},
};

pub fn open_url(url: &str) -> Result<(), String> {
    open_target(url)
}

pub fn open_path(path: &Path) -> Result<(), String> {
    open_target(&path.to_string_lossy())
}

fn open_target(target: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer.exe");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = Command::new("xdg-open");

    let mut child = command
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to open {target}: {error}"))?;

    #[cfg(unix)]
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    #[cfg(not(unix))]
    let _ = &mut child;

    Ok(())
}
