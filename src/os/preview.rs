//! Try a recipe in a disposable guest without selecting a boot profile.
use super::{Cache, changes};
use clap::Args;
use lithra::os::{Lock, Project, System};
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, Error, Read},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

const VIEWERS: &[&str] = &["vncviewer", "remote-viewer", "gvncviewer"];

#[derive(Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each command-line switch is independent"
)]
pub(super) struct Preview {
    /// Recipe to try, such as a fork [default: system.mr].
    pub(super) recipe: Option<PathBuf>,
    /// Validate and show the changes without opening the store, building or booting.
    #[arg(long, conflicts_with_all = ["check", "console", "port", "viewer", "no_viewer"])]
    dry_run: bool,
    /// Run the boot checks and shut down instead of opening a session.
    #[arg(long, conflicts_with_all = ["console", "port", "viewer", "no_viewer"])]
    check: bool,
    /// Use only the serial console, even for a desktop system.
    #[arg(long, conflicts_with_all = ["port", "viewer", "no_viewer"])]
    console: bool,
    /// Loopback port for a desktop system [default: first free port from 5900].
    #[arg(long, value_parser = clap::value_parser!(u16).range(1024..))]
    port: Option<u16>,
    /// VNC viewer to open for a desktop system [default: an installed viewer].
    #[arg(long, value_name = "PROGRAM")]
    viewer: Option<OsString>,
    /// Print the desktop address without opening a viewer.
    #[arg(long, conflicts_with = "viewer")]
    no_viewer: bool,
}

impl Preview {
    pub(super) fn run(self, path: &Path, cache: &Cache) -> io::Result<()> {
        let sys = System::read_known(path)?;
        let fork = summarize(path, &sys)?;
        if self.dry_run {
            if Lock::read(path, &sys).is_err() {
                println!(
                    "Lock: needs an update. An online preview or lithra os lock refreshes it."
                );
            }
            return Ok(());
        }
        let port = self.display(&sys)?;
        if program("qemu-system-x86_64").is_none() {
            return Err(Error::other(super::NO_QEMU));
        }
        let store = cache.open().map_err(Error::other)?;
        if !cache.offline && Lock::read(path, &sys).is_err() {
            eprintln!("Updating {}", path.with_extension("lock").display());
            store.lock_os(path, &sys)?;
        }
        let project = Project::open(path, sys)?;
        let out = project.build(&store)?;
        drop(store);
        let start = || super::boot(project.system(), &out, self.check, port, None);
        if let Some(port) = port {
            let viewer = self.viewer.clone().or_else(|| self.installed_viewer());
            let stop = AtomicBool::new(false);
            thread::scope(|scope| {
                scope.spawn(|| show(port, viewer.as_deref(), &stop));
                let result = start();
                stop.store(true, Ordering::Relaxed);
                result
            })?;
        } else {
            start()?;
        }
        let name = path.display();
        println!("Preview finished. Your boot profile is unchanged.");
        println!("Use it:    lithra os switch {name}");
        if fork {
            println!("Combine:   lithra os merge {name}");
            println!("Remove it: lithra os discard {name}");
        }
        Ok(())
    }

    fn display(&self, sys: &System) -> io::Result<Option<u16>> {
        let wanted = self.port.is_some() || self.viewer.is_some() || self.no_viewer;
        if !sys.desktop {
            return if wanted {
                Err(Error::other(
                    "--port, --viewer and --no-viewer need a recipe with desktop: true",
                ))
            } else {
                Ok(None)
            };
        }
        if self.check || self.console {
            return Ok(None);
        }
        if sys.network {
            if wanted {
                return Err(Error::other(
                    "a graphical preview needs network: false. Use --console for this recipe",
                ));
            }
            eprintln!("Using the serial console. A graphical preview needs network: false.");
            return Ok(None);
        }
        if let Some(port) = self.port {
            return Ok(Some(port));
        }
        (5900..=5999)
            .find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok())
            .map(Some)
            .ok_or_else(|| Error::other("ports 5900 to 5999 are in use. Choose one with --port"))
    }

    fn installed_viewer(&self) -> Option<OsString> {
        let graphical = ["WAYLAND_DISPLAY", "DISPLAY"]
            .iter()
            .any(|name| env::var_os(name).is_some_and(|v| !v.is_empty()));
        if self.no_viewer || !graphical {
            return None;
        }
        VIEWERS
            .iter()
            .find(|name| program(name).is_some())
            .map(Into::into)
    }
}

/// Describe the recipe and report whether it is a fork.
fn summarize(path: &Path, sys: &System) -> io::Result<bool> {
    let base = path.with_extension("base");
    let pins = Lock::resolve(sys)?;
    let fork = base.is_file();
    if fork {
        println!("{} compared with its fork point:", path.display());
        let before = System::read(&base)?;
        // An older base can name a package that this catalog no longer has.
        let old = Lock::resolve(&before).ok();
        changes::between(&before, sys, old.as_ref().map(|old| (old, &pins)))?;
    } else {
        println!("{} describes {}:", path.display(), sys.hostname);
        println!("  packages  {}", sys.packages.join(", "));
        for service in &sys.services {
            println!("  service   {} as {}", service.name, service.user);
        }
        println!("  checks    {}", sys.checks.len());
        println!("  guest     {} MiB, {} CPUs", sys.memory, sys.cpus);
    }
    let bytes = pins
        .packages
        .iter()
        .fold(0u64, |sum, pin| sum.saturating_add(pin.bytes));
    println!("{} pinned sources, {bytes} bytes", pins.packages.len());
    Ok(fork)
}

/// Find an executable on PATH.
fn program(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// QEMU accepts connections before the guest listens, so wait for the VNC greeting.
fn greets(port: u16) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut greeting = [0; 4];
    TcpStream::connect_timeout(&address, Duration::from_millis(500))
        .and_then(|mut stream| {
            stream.set_read_timeout(Some(Duration::from_secs(1)))?;
            stream.read_exact(&mut greeting)
        })
        .is_ok_and(|()| &greeting == b"RFB ")
}

fn open(viewer: &OsStr, port: u16) -> io::Result<Child> {
    let name = Path::new(viewer).file_name().unwrap_or(viewer);
    let address = if name == "remote-viewer" {
        format!("vnc://127.0.0.1:{port}")
    } else if name == "gvncviewer" {
        // This viewer takes a display number, counted from port 5900.
        format!("127.0.0.1:{}", i32::from(port).saturating_sub(5900))
    } else {
        format!("127.0.0.1::{port}")
    };
    Command::new(viewer)
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// Open the desktop once it answers. Close our viewer when the guest stops.
fn show(port: u16, viewer: Option<&OsStr>, stop: &AtomicBool) {
    let stopped = || stop.load(Ordering::Relaxed);
    let pause = || thread::sleep(Duration::from_millis(100));
    while !greets(port) {
        if stopped() {
            return;
        }
        pause();
    }
    let Some(viewer) = viewer else {
        eprintln!("Desktop ready. Connect a VNC viewer to 127.0.0.1:{port}.");
        return;
    };
    let mut child = match open(viewer, port) {
        Ok(child) => child,
        Err(e) => {
            eprintln!(
                "Cannot open {}: {e}. Connect a VNC viewer to 127.0.0.1:{port}.",
                viewer.display()
            );
            return;
        }
    };
    eprintln!("Desktop open in {}.", viewer.display());
    while !stopped() {
        if !matches!(child.try_wait(), Ok(None)) {
            eprintln!(
                "Viewer closed. Reconnect to 127.0.0.1:{port}, or type exit here to stop the guest."
            );
            return;
        }
        pause();
    }
    let _ = child.kill();
    let _ = child.wait();
}
