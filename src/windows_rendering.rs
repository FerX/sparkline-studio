//! One hardware-first retry of the same executable with a verified Mesa directory.
use std::path::{Path, PathBuf};

const MARKER: &str = "SPARKLINE_SOFTWARE_OPENGL_ATTEMPT";

fn should_retry(graphics_failure: bool, app_created: bool, software_attempt: bool) -> bool {
    graphics_failure && !app_created && !software_attempt
}

fn graphics_directory(
    executable: &Path,
    files: &std::collections::BTreeMap<String, String>,
) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let root = executable
        .parent()
        .ok_or("Missing executable directory")?
        .canonicalize()?;
    let graphics = root.join("runtime/graphics").canonicalize()?;
    if !graphics.starts_with(&root) {
        return Err("Software renderer must stay inside the application directory".into());
    }
    for (name, expected) in files {
        let path = graphics.join(name).canonicalize()?;
        if path.parent() != Some(graphics.as_path()) {
            return Err("Software renderer file must stay inside its packaged directory".into());
        }
        let mut file = std::fs::File::open(path)?;
        if file.metadata()?.len() > 128 * 1024 * 1024 {
            return Err("Software renderer file exceeds the package bound".into());
        }
        let mut hash = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        if format!("{:x}", hash.finalize()) != *expected {
            return Err(format!("Software renderer integrity check failed: {name}").into());
        }
    }
    Ok(graphics)
}

fn software_command(
    executable: &Path,
    graphics: &Path,
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
) -> std::process::Command {
    let mut command = std::process::Command::new(executable);
    command
        .args(arguments)
        .env(MARKER, "1")
        .env("GLUTIN_WGL_OPENGL_DLL", graphics.join("opengl32.dll"))
        .env("GALLIUM_DRIVER", "llvmpipe")
        .env("LIBGL_ALWAYS_SOFTWARE", "true");
    command
}

#[cfg(windows)]
mod loader {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetDllDirectoryW, SetDllDirectoryW};

    pub(super) struct DirectoryGuard(Option<Vec<u16>>);

    impl DirectoryGuard {
        pub(super) fn set(path: &Path) -> std::io::Result<Self> {
            // This runs only after graphics startup failed, before Studio exists.
            // A new process inherits this path for imports loaded before main.
            let required = unsafe { GetDllDirectoryW(0, std::ptr::null_mut()) };
            let previous = if required == 0 {
                None
            } else {
                let mut buffer = vec![0; required as usize + 1];
                let count = unsafe { GetDllDirectoryW(buffer.len() as u32, buffer.as_mut_ptr()) };
                if count == 0 || count as usize >= buffer.len() {
                    return Err(std::io::Error::last_os_error());
                }
                buffer.truncate(count as usize + 1);
                Some(buffer)
            };
            let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            if unsafe { SetDllDirectoryW(path.as_ptr()) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self(previous))
        }

        pub(super) fn restore(&self) -> std::io::Result<()> {
            let path = self
                .0
                .as_ref()
                .map_or(std::ptr::null(), |path| path.as_ptr());
            if unsafe { SetDllDirectoryW(path) } == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }
    impl Drop for DirectoryGuard {
        fn drop(&mut self) {
            let _ = self.restore();
        }
    }

    pub(super) fn clear_inherited() {
        // Static OpenGL imports are already resolved. Do not pass the special
        // directory on to Python or external provider subprocesses.
        if unsafe { SetDllDirectoryW(std::ptr::null()) } == 0 {
            eprintln!(
                "Could not restore the default DLL search directory: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

#[cfg(windows)]
pub fn prepare_process() {
    if std::env::var_os(MARKER).is_some() {
        loader::clear_inherited();
    }
}

#[cfg(windows)]
pub fn finish(result: eframe::Result, app_created: bool) -> eframe::Result {
    let graphics_failure = matches!(
        &result,
        Err(eframe::Error::Glutin(_)
            | eframe::Error::NoGlutinConfigs(..)
            | eframe::Error::OpenGL(_))
    );
    if !should_retry(
        graphics_failure,
        app_created,
        std::env::var_os(MARKER).is_some(),
    ) {
        return result;
    }
    let retry = || -> Result<std::process::ExitStatus, Box<dyn std::error::Error + Send + Sync>> {
        #[derive(serde::Deserialize)]
        struct Renderer {
            files: std::collections::BTreeMap<String, String>,
        }
        let renderer: Renderer =
            serde_json::from_str(include_str!("../assets/windows-renderer.json"))?;
        let executable = std::env::current_exe()?.canonicalize()?;
        let graphics = graphics_directory(&executable, &renderer.files)?;
        let mut command = software_command(&executable, &graphics, std::env::args_os().skip(1));
        eprintln!("Hardware OpenGL startup failed: {result:?}\nRetrying once with software OpenGL (CPU rendering).");
        let guard = loader::DirectoryGuard::set(&graphics)?;
        let child = command.spawn();
        let restored = guard.restore();
        let mut child = child?;
        let status = child.wait();
        restored?;
        Ok(status?)
    };
    match retry() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("Software OpenGL fallback could not start: {error}");
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retries_only_initial_graphics_failure_once() {
        for graphics_failure in [false, true] {
            for app_created in [false, true] {
                for software_attempt in [false, true] {
                    assert_eq!(
                        should_retry(graphics_failure, app_created, software_attempt),
                        (graphics_failure, app_created, software_attempt) == (true, false, false)
                    );
                }
            }
        }
    }
    #[test]
    fn same_executable_keeps_unicode_arguments_without_path_or_binary_copy_472() {
        let executable = Path::new("package with spaces/Studio.exe");
        let graphics = Path::new("package with spaces/runtime/graphics");
        let args = ["Caffè project.slp", "--demo"].map(std::ffi::OsString::from);
        let command = software_command(executable, graphics, args.clone());
        assert_eq!(command.get_program(), executable);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            args.iter().map(|a| a.as_os_str()).collect::<Vec<_>>()
        );
        let env = command
            .get_envs()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            env[std::ffi::OsStr::new(MARKER)],
            Some(std::ffi::OsStr::new("1"))
        );
        assert!(!env.contains_key(std::ffi::OsStr::new("PATH")));
        assert_eq!(
            env[std::ffi::OsStr::new("GLUTIN_WGL_OPENGL_DLL")],
            Some(graphics.join("opengl32.dll").as_os_str())
        );
    }
    #[test]
    fn missing_or_tampered_dlls_are_refused_before_loader_selection_472() {
        use sha2::{Digest, Sha256};
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("Studio.exe");
        std::fs::write(&executable, b"GUI fixture").unwrap();
        let graphics = directory.path().join("runtime/graphics");
        std::fs::create_dir_all(&graphics).unwrap();
        let expected = ["opengl32.dll", "libgallium_wgl.dll"]
            .map(|name| {
                (
                    name.to_owned(),
                    format!("{:x}", Sha256::digest(name.as_bytes())),
                )
            })
            .into_iter()
            .collect();
        assert!(graphics_directory(&executable, &expected).is_err());
        for name in ["opengl32.dll", "libgallium_wgl.dll"] {
            std::fs::write(graphics.join(name), name).unwrap();
        }
        assert_eq!(
            graphics_directory(&executable, &expected).unwrap(),
            graphics.canonicalize().unwrap()
        );
        std::fs::write(graphics.join("opengl32.dll"), b"changed").unwrap();
        assert!(graphics_directory(&executable, &expected).is_err());
    }
}
