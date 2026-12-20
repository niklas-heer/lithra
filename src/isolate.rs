//! Single-threaded launcher. The supervisor owns the scratch mountpoint and
//! the child becomes PID 1 so the proc mount only exposes this build.
use nix::{
    mount::{MntFlags, MsFlags as M, mount, umount2},
    sched::{CloneFlags as Ns, unshare},
    unistd::{getgid, getpid, getuid, pivot_root, sethostname, setsid},
};
use rustix::{
    process::Signal,
    thread::{self, CapabilitySet as Caps},
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Error},
    os::unix::{
        fs::symlink,
        process::{CommandExt, ExitStatusExt},
    },
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode},
};

type Args = std::iter::Peekable<std::iter::Skip<env::ArgsOs>>;

fn next(args: &mut Args) -> io::Result<OsString> {
    args.next()
        .ok_or_else(|| Error::other("missing isolation argument"))
}

fn map_user(uid: u32, gid: u32) -> io::Result<()> {
    let (user, group) = (getuid(), getgid());
    unshare(Ns::CLONE_NEWUSER)
        .map_err(|e| Error::other(format!("cannot create a Linux user namespace: {e}")))?;
    fs::write("/proc/self/uid_map", format!("{uid} {user} 1\n"))
        .map_err(|e| Error::other(format!("mapping user {user} to {uid}: {e}")))?;
    fs::write("/proc/self/setgroups", "deny")?;
    fs::write("/proc/self/gid_map", format!("{gid} {group} 1\n"))
}

pub fn run(enter: bool) -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(2).peekable();
    rustix::process::set_parent_process_death_signal(Some(Signal::KILL))?;
    if enter {
        if getpid().as_raw() != 1 {
            return Err(Error::other("expected a fresh PID namespace"));
        }
        let root = PathBuf::from(next(&mut args)?);
        return enter_root(&root, &mut args);
    }
    let tmp = tempfile::tempdir()?;
    map_user(0, 0)?;
    unshare(Ns::CLONE_NEWPID)?;
    let status = Command::new("/proc/self/exe")
        .arg("__enter")
        .arg(tmp.path())
        .args(args)
        .env_clear()
        .status()?;
    let code = status
        .code()
        .unwrap_or_else(|| 128_i32.saturating_add(status.signal().unwrap_or(1)));
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
}

fn attach(src: Option<&Path>, dest: &Path, kind: Option<&str>, flags: M) -> io::Result<()> {
    mount(src, dest, kind, flags, None::<&str>)
        .map_err(|e| Error::other(format!("mount {}: {e}", dest.display())))
}

// Do not follow a link from an input back into the outer filesystem.
fn target(root: &Path, name: &OsStr, file: bool) -> io::Result<PathBuf> {
    let path = Path::new(name).strip_prefix("/").map_err(Error::other)?;
    let mut dest = root.to_path_buf();
    let mut components = path.components().peekable();
    while let Some(part) = components.next() {
        let Component::Normal(segment) = part else {
            return Err(Error::other("invalid mount destination"));
        };
        dest.push(segment);
        if dest.is_symlink() {
            return Err(Error::other(format!(
                "mount destination is a link: {}",
                dest.display()
            )));
        }
        if !dest.try_exists()? {
            if file && components.peek().is_none() {
                fs::File::create_new(&dest)?;
            } else {
                fs::create_dir(&dest)?;
            }
        }
    }
    Ok(dest)
}

fn bind(root: &Path, src: &Path, guest: &OsStr, readonly: bool) -> io::Result<()> {
    let dest = target(root, guest, !src.metadata()?.is_dir())?;
    attach(Some(src), &dest, None, M::MS_BIND)?;
    if readonly {
        attach(
            None,
            &dest,
            None,
            M::MS_BIND | M::MS_REMOUNT | M::MS_RDONLY | M::MS_NOSUID | M::MS_NODEV,
        )?;
    }
    Ok(())
}

fn devices(root: &Path, guest: &OsStr) -> io::Result<()> {
    if guest != "/dev" {
        return Err(Error::other("expected --dev /dev"));
    }
    let dest = target(root, guest, false)?;
    attach(None, &dest, Some("tmpfs"), M::MS_NOSUID)?;
    fs::set_permissions(
        &dest,
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )?;
    for name in ["null", "zero", "full", "random", "urandom", "tty"] {
        let path = Path::new("/dev").join(name);
        bind(root, &path, path.as_os_str(), false)?;
    }
    fs::create_dir(dest.join("shm"))?;
    symlink("/proc/self/fd", dest.join("fd"))?;
    for (n, name) in ["stdin", "stdout", "stderr"].iter().enumerate() {
        symlink(format!("fd/{n}"), dest.join(name))?;
    }
    Ok(())
}

struct Settings {
    uid: Option<u32>,
    gid: Option<u32>,
    keep: Caps,
}

fn number(args: &mut Args) -> io::Result<u32> {
    next(args)?.to_string_lossy().parse().map_err(Error::other)
}

fn configure(
    root: &Path,
    args: &mut Args,
    cmd: &mut Command,
    settings: &mut Settings,
) -> io::Result<()> {
    while args
        .peek()
        .is_some_and(|s| s.as_encoded_bytes().starts_with(b"--"))
    {
        let option = next(args)?;
        match option.to_str().unwrap_or_default() {
            "--" => break,
            "--clearenv" | "--die-with-parent" | "--unshare-all" | "--new-session" => {}
            "--uid" => settings.uid = Some(number(args)?),
            "--gid" => settings.gid = Some(number(args)?),
            "--cap-add" => {
                settings.keep |= match next(args)?.to_str() {
                    Some("CAP_SYS_CHROOT") => Caps::SYS_CHROOT,
                    Some("CAP_SYS_ADMIN") => Caps::SYS_ADMIN,
                    _ => return Err(Error::other("unsupported namespace capability")),
                }
            }
            "--chdir" => {
                cmd.current_dir(next(args)?);
            }
            "--setenv" => {
                cmd.env(next(args)?, next(args)?);
            }
            "--hostname" => sethostname(next(args)?)?,
            "--dir" => {
                target(root, &next(args)?, false)?;
            }
            "--symlink" => {
                let src = next(args)?;
                let dest = PathBuf::from(next(args)?);
                let parent = dest
                    .parent()
                    .ok_or_else(|| Error::other("missing link parent"))?;
                let dir = target(root, parent.as_os_str(), false)?;
                let name = dest
                    .file_name()
                    .ok_or_else(|| Error::other("missing link name"))?;
                symlink(src, dir.join(name))?;
            }
            "--dev" => devices(root, &next(args)?)?,
            "--tmpfs" | "--proc" => {
                let dest = target(root, &next(args)?, false)?;
                let kind = if option == "--proc" { "proc" } else { "tmpfs" };
                attach(None, &dest, Some(kind), M::MS_NOSUID | M::MS_NODEV)?;
            }
            "--bind" | "--ro-bind" => {
                let src = PathBuf::from(next(args)?);
                bind(root, &src, &next(args)?, option == "--ro-bind")?;
            }
            _ => {
                return Err(Error::other(format!(
                    "unknown isolation option {}",
                    option.display()
                )));
            }
        }
    }
    Ok(())
}

fn enter_root(root: &Path, args: &mut Args) -> io::Result<ExitCode> {
    unshare(Ns::CLONE_NEWNS | Ns::CLONE_NEWNET | Ns::CLONE_NEWIPC | Ns::CLONE_NEWUTS)?;
    setsid()?;
    attach(None, Path::new("/"), None, M::MS_PRIVATE | M::MS_REC)?;
    attach(None, root, Some("tmpfs"), M::MS_NOSUID | M::MS_NODEV)?;
    let mut settings = Settings {
        uid: None,
        gid: None,
        keep: Caps::empty(),
    };
    let mut options = Command::new("");
    configure(root, args, &mut options, &mut settings)?;
    let mut cmd = Command::new(next(args)?);
    cmd.args(args)
        .env_clear()
        .current_dir(options.get_current_dir().unwrap_or_else(|| Path::new("/")));
    for (key, value) in options.get_envs() {
        if let Some(value) = value {
            cmd.env(key, value);
        }
    }
    let uid = settings.uid.unwrap_or(0);
    let gid = settings.gid.unwrap_or(0);
    env::set_current_dir(root)?;
    pivot_root(".", ".").map_err(|e| Error::other(format!("pivot: {e}")))?;
    umount2(".", MntFlags::MNT_DETACH)?;
    env::set_current_dir("/")?;
    if uid != 0 || gid != 0 {
        map_user(uid, gid)?;
    }
    thread::set_no_new_privs(true)?;
    for cap in thread::capabilities(None)?
        .permitted
        .difference(settings.keep)
        .iter()
    {
        thread::remove_capability_from_bounding_set(cap)
            .map_err(|e| Error::other(format!("cap {cap:?}: {e}")))?;
    }
    thread::set_capabilities(
        None,
        thread::CapabilitySets {
            effective: settings.keep,
            permitted: settings.keep,
            inheritable: Caps::empty(),
        },
    )?;
    Err(cmd.exec())
}
