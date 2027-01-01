use std::io;
use std::path::Path;

#[cfg(target_os = "linux")]
mod platform {
    use std::ffi::CString;
    use std::fs;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const EXECUTE: u64 = 1;
    const WRITE: u64 = 1 << 1;
    const READ: u64 = 1 << 2;
    const LIST: u64 = 1 << 3;
    const RESOLVE_UNIX: u64 = 1 << 16;
    const SCOPE_ABSTRACT_UNIX_AND_SIGNAL: u64 = 3;
    const PATH_BENEATH: libc::c_int = 1;

    #[repr(C)]
    struct Rules {
        files: u64,
        network: u64,
        scope: u64,
    }

    #[repr(C, packed)]
    struct PathRule {
        access: u64,
        parent: libc::c_int,
    }

    pub(super) fn available() -> bool {
        // ABI 9 закрывает и файловые сокеты, через которые можно обратиться к службам пользователя.
        unsafe {
            libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<Rules>(), 0usize, 1u32) >= 9
        }
    }

    pub(super) fn restrict(profile: &Path, program: &Path, bridge: &Path) -> io::Result<()> {
        if !available() {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        let rules = Rules {
            files: RESOLVE_UNIX | (RESOLVE_UNIX - 1),
            network: 0,
            scope: SCOPE_ABSTRACT_UNIX_AND_SIGNAL,
        };
        let fd = unsafe {
            fd(libc::syscall(libc::SYS_landlock_create_ruleset, &rules, size_of::<Rules>(), 0u32))?
        };
        for path in ["/usr/bin", "/usr/lib", "/usr/lib64", "/lib", "/lib64", "/bin"] {
            add_if_exists(&fd, Path::new(path), EXECUTE | READ | LIST)?;
        }
        for path in [
            "/etc/ld.so.cache",
            "/etc/hosts",
            "/etc/nsswitch.conf",
            "/etc/resolv.conf",
            "/etc/ssl/certs",
            "/etc/pki",
            "/usr/share/ca-certificates",
            "/usr/share/zoneinfo",
            "/dev/random",
            "/dev/urandom",
        ] {
            add_if_exists(&fd, Path::new(path), READ | LIST)?;
        }
        add(&fd, Path::new("/dev/null"), READ | WRITE)?;
        add(&fd, program, EXECUTE | READ)?;
        add(&fd, bridge, EXECUTE | READ)?;
        add(&fd, profile, (1 << 15) - 1)?;
        unsafe {
            check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
            check(libc::syscall(libc::SYS_landlock_restrict_self, fd.as_raw_fd(), 0u32))
        }
    }

    fn add_if_exists(fd: &OwnedFd, path: &Path, access: u64) -> io::Result<()> {
        match add(fd, path, access) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn add(rules: &OwnedFd, path: &Path, mut access: u64) -> io::Result<()> {
        if !fs::metadata(path)?.is_dir() {
            access &= !LIST;
        }
        let path = CString::new(path.as_os_str().as_bytes())?;
        let parent = unsafe { fd(libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC).into())? };
        let rule = PathRule { access, parent: parent.as_raw_fd() };
        check(unsafe {
            libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), PATH_BENEATH, &rule, 0u32)
        })
    }

    unsafe fn fd(result: libc::c_long) -> io::Result<OwnedFd> {
        check(result)?;
        Ok(unsafe { OwnedFd::from_raw_fd(result as libc::c_int) })
    }

    fn check(result: libc::c_long) -> io::Result<()> {
        if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

pub(super) fn available() -> bool {
    #[cfg(target_os = "linux")]
    return platform::available();
    #[cfg(not(target_os = "linux"))]
    return false;
}

pub(super) fn restrict(profile: &Path, program: &Path, bridge: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return platform::restrict(profile, program, bridge);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (profile, program, bridge);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::fs;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::process::Command;

    #[test]
    fn the_agent_can_read_its_profile_and_cannot_read_the_personal_profile() {
        let exe = std::env::current_exe().unwrap();
        if let Some(root) = std::env::var_os("LASYSMM_TEST_AGENT_ISOLATION") {
            let root = PathBuf::from(root);
            let profile = root.join("profile");
            super::restrict(&profile, &exe, &exe).unwrap();
            assert_eq!(fs::read_to_string(profile.join("settings")).unwrap(), "profile");
            assert!(fs::read_to_string(root.join("personal")).is_err());
            assert!(fs::read_to_string(profile.join("outside-link")).is_err());
            assert!(UnixStream::connect(profile.join("outside.sock")).is_err());
            return;
        }
        if !super::available() {
            return;
        }
        let root = std::env::temp_dir().join(format!("lasysmm-test-agent-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let profile = root.join("profile");
        fs::create_dir(&profile).unwrap();
        fs::write(profile.join("settings"), "profile").unwrap();
        fs::write(root.join("personal"), "personal").unwrap();
        std::os::unix::fs::symlink(root.join("personal"), profile.join("outside-link")).unwrap();
        let socket = UnixListener::bind(profile.join("outside.sock")).unwrap();
        let result = Command::new(exe)
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::the_agent_can_read_its_profile_and_cannot_read_the_personal_profile"
                )
                .trim_start_matches("lasysmm_core::"),
            ])
            .env("LASYSMM_TEST_AGENT_ISOLATION", &root)
            .output()
            .unwrap();
        drop(socket);
        fs::remove_dir_all(&root).unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    }
}
