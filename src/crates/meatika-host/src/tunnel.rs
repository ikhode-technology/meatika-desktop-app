// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Meatika contributors

//! A way in from the internet to one port of this computer, for an AI that
//! runs on a website and cannot reach "localhost": Cloudflare's own
//! `cloudflared`, opening one of its free quick tunnels. It needs no
//! account, and gives an https address of its own that is new every time
//! and gone the moment the tunnel is closed.
//!
//! The program is the one installed on the computer where there is one;
//! otherwise it is fetched once from Cloudflare's releases, one version
//! only, and run only when its bytes are the ones named here.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use meatika_core::halt::Halt;

/// The release fetched.
const VERSION: &str = "2026.12.2";
/// How long an address may take to come.
const PATIENCE: Duration = Duration::from_secs(45);
/// How long a new address takes to be known to the world, once it works.
const SETTLING: Duration = Duration::from_secs(3);

/// What is fetched for this computer: the file, its size and its digest.
/// None where Cloudflare has no plain program for it.
fn package() -> Option<(&'static str, u64, &'static str)> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some((
            "cloudflared-linux-amd64",
            40_733_367,
            "758796d8fdea3c095a6899865e50a7a80b99d12d63a6e0e881ac14dcb1da51c2",
        ))
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some((
            "cloudflared-linux-arm64",
            38_129_246,
            "4dcab96c353485a9b7f3919c2762f2875560553469460c821a696b6f16e2d947",
        ))
    } else if cfg!(all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))) {
        Some((
            "cloudflared-windows-amd64.exe",
            56_006_800,
            "6957105acaf646bd45a85f651057bde93738a7124dc41d6324f8abfe530a7264",
        ))
    } else {
        None
    }
}

/// The program named `name` among the folders commands are found in.
pub(crate) fn on_path(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(&file))
        .find(|path| path.is_file())
}

/// Where the program is, fetched if it is nowhere yet.
fn program(data: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f32)) -> Result<PathBuf, Halt> {
    if let Some(found) = on_path("cloudflared") {
        return Ok(found);
    }
    let Some((name, bytes, sha256)) = package() else {
        return Err(Halt::Failed(
            "Install cloudflared first, then try again: it makes the secure link.".to_owned(),
        ));
    };
    let folder = data.join("tools");
    let ending = if cfg!(windows) { ".exe" } else { "" };
    let file = folder.join(format!("cloudflared-{VERSION}{ending}"));
    if file.is_file() {
        return Ok(file);
    }
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
    let partial = folder.join(format!("cloudflared-{VERSION}.part"));
    let address = format!("https://github.com/cloudflare/cloudflared/releases/download/{VERSION}/{name}");
    crate::models::fetch(name, &address, &partial, bytes, sha256, cancel, &mut |got, of| {
        progress(got as f32 / of.max(1) as f32);
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("could not make {} a program: {error}", partial.display()))?;
    }
    std::fs::rename(&partial, &file)
        .map_err(|error| format!("could not finish {}: {error}", file.display()))?;
    Ok(file)
}

/// An open tunnel, closed when this is dropped.
pub struct Tunnel {
    child: Child,
    address: String,
}

impl Tunnel {
    /// Opens a tunnel to `port` of this computer. `data` is where the
    /// program is kept; `progress` is told how much of it has come, 0 to 1.
    pub fn open(
        data: &Path,
        port: u16,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Tunnel, Halt> {
        let program = program(data, cancel, progress)?;
        // A settings file of the person's own tunnels would be read, and
        // stops a quick one: it is given an empty one.
        let settings = data.join("tools").join("quick-tunnel.yml");
        std::fs::create_dir_all(data.join("tools"))
            .and_then(|()| std::fs::write(&settings, "{}\n"))
            .map_err(|error| format!("could not write {}: {error}", settings.display()))?;
        let mut command = Command::new(&program);
        command
            .arg("tunnel")
            .arg("--config")
            .arg(&settings)
            .arg("--no-autoupdate")
            .arg("--url")
            .arg(format!("http://127.0.0.1:{port}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // A tunnel of the person's own, named in the environment, is not
        // this one.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("TUNNEL_") {
                command.env_remove(name);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("could not start {}: {error}", program.display()))?;
        let lines = child.stderr.take();
        let mut tunnel = Tunnel {
            child,
            address: String::new(),
        };
        let (said, hear) = mpsc::channel::<String>();
        if let Some(lines) = lines {
            // Read to the end, or the program would stop at a full pipe.
            std::thread::Builder::new()
                .name("meatika tunnel".to_owned())
                .spawn(move || {
                    for line in std::io::BufReader::new(lines).lines().map_while(Result::ok) {
                        let _ = said.send(line);
                    }
                })
                .map_err(|error| format!("could not listen to the tunnel: {error}"))?;
        }
        let began = Instant::now();
        let mut trouble = String::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Halt::Cancelled);
            }
            match hear.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => {
                    if let Some(address) = address_in(&line) {
                        tunnel.address = address;
                    }
                    if line.contains(" ERR ") || line.contains("failed to") {
                        trouble = line.clone();
                    }
                    if !tunnel.address.is_empty() && line.contains("Registered tunnel connection") {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) if began.elapsed() < PATIENCE => {}
                Err(_) => {
                    log::warn!("link: the tunnel gave no address: {trouble}");
                    return Err(Halt::Failed(
                        "The secure link could not be made. Check the internet connection and try again."
                            .to_owned(),
                    ));
                }
            }
        }
        let working = Instant::now();
        while working.elapsed() < SETTLING {
            if cancel.load(Ordering::Relaxed) {
                return Err(Halt::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(tunnel)
    }

    /// Its https address, without a slash at the end.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Whether it is still open.
    pub fn is_open(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The quick tunnel's address in a line the program wrote, if it is there.
/// The service's own address, `api.trycloudflare.com`, is in its errors.
fn address_in(line: &str) -> Option<String> {
    let from = line.find("https://")?;
    let rest = &line[from..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '|' || c == '"')
        .unwrap_or(rest.len());
    let address = rest[..end].trim_end_matches('/');
    let name = address.strip_prefix("https://")?.strip_suffix(".trycloudflare.com")?;
    (name != "api" && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| address.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_read_out_of_the_box_it_is_printed_in() {
        assert_eq!(
            address_in("2026-12-20T00:00:00Z INF |  https://quiet-blue-river-nine.trycloudflare.com    |"),
            Some("https://quiet-blue-river-nine.trycloudflare.com".to_owned())
        );
        assert_eq!(address_in("INF Requesting new quick Tunnel on trycloudflare.com..."), None);
        assert_eq!(
            address_in("ERR failed: Post \"https://api.trycloudflare.com/tunnel\": timeout"),
            None
        );
        assert_eq!(address_in("see https://developers.cloudflare.com/x.trycloudflare.com"), None);
    }
}
