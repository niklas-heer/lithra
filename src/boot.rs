//! Run a local, diskless VM. A clean QEMU exit alone does not prove a guest check passed.
use super::{Cache, Request};
use clap::Args;
use std::{
    io::{self, BufRead, BufReader, Error, Write},
    process::{Command, Stdio},
};

#[derive(Args)]
pub struct Boot {
    #[command(flatten)]
    request: Request,
    #[command(flatten)]
    cache: Cache,
    /// Run the guest checks and shut down.
    #[arg(long, conflicts_with = "rebuild")]
    check: bool,
    /// Recompile the source system inside the guest and verify both image hashes.
    #[arg(long)]
    rebuild: bool,
}

impl Boot {
    pub fn run(self) -> Result<(), String> {
        let plan = self.request.resolve()?;
        if self.rebuild && !plan.is_forge() {
            return Err("--rebuild requires a source system (try boot forge --rebuild)".into());
        }
        if !plan.is_linux_image() {
            return Err("boot requires a Linux image (try boot forge or boot system)".into());
        }
        let store = self.cache.open()?;
        let out = store.realize(&plan).map_err(|e| e.to_string())?;
        let boot = out.join("boot");
        let temp = self
            .rebuild
            .then(|| tempfile::tempdir_in(&self.cache.store))
            .transpose()
            .map_err(|e| e.to_string())?;
        let (initrd, memory, cpus, action) = if let Some(dir) = &temp {
            let path = dir.path().join("seed.img");
            store.seed(&plan, &path).map_err(|e| e.to_string())?;
            (path, "6656", "6", "lithra.rebuild")
        } else {
            (
                boot.join("initramfs.gz"),
                "512",
                "2",
                if self.check { "lithra.check" } else { "" },
            )
        };
        drop(store);
        let mut vm = Command::new("qemu-system-x86_64");
        vm.args([
            "-machine",
            "accel=kvm:tcg",
            "-smp",
            cpus,
            "-m",
            memory,
            "-nic",
            "none",
            "-nographic",
            "-no-reboot",
            "-kernel",
        ])
        .arg(boot.join("vmlinuz"))
        .arg("-initrd")
        .arg(initrd)
        .arg("-append")
        .arg(format!("console=ttyS0 quiet panic=-1 {action}"));
        run_vm(&mut vm, self.check || self.rebuild, self.rebuild)
            .map_err(|e| format!("qemu-system-x86_64: {e}"))
    }
}

pub fn run_vm(vm: &mut Command, check: bool, rebuild: bool) -> io::Result<()> {
    if !check {
        let status = vm.status()?;
        return if status.success() {
            Ok(())
        } else {
            Err(Error::other(status.to_string()))
        };
    }
    let mut child = vm.stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
    let result = child
        .stdout
        .take()
        .ok_or_else(|| Error::other("missing console"))
        .and_then(|stdout| check_console(BufReader::new(stdout), io::stdout().lock(), rebuild));
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(Error::other(status.to_string()));
    }
    Ok(())
}

fn check_console(mut input: impl BufRead, mut output: impl Write, rebuild: bool) -> io::Result<()> {
    let mut line = Vec::new();
    let mut passed = false;
    let mut matched = !rebuild;
    while input.read_until(b'\n', &mut line)? > 0 {
        output.write_all(&line)?;
        match line.trim_ascii() {
            b"LITHRA CHECK FAILED" => return Err(Error::other("guest check failed")),
            b"LITHRA CHECK PASSED" => passed = true,
            b"Linux and initramfs reproduced byte for byte" => matched = true,
            _ => {}
        }
        line.clear();
    }
    if passed && matched {
        Ok(())
    } else {
        Err(Error::other(
            "guest stopped without confirming the requested checks",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::check_console;

    #[test]
    fn guest_must_confirm_the_requested_checks() {
        let pass = b"\x1bcBooting...\r\nLITHRA CHECK PASSED\r\n";
        let mut output = Vec::new();
        assert!(check_console(&pass[..], &mut output, false).is_ok());
        assert_eq!(output, pass);
        assert!(check_console(&pass[..], Vec::new(), true).is_err());
        let full = b"Linux and initramfs reproduced byte for byte\r\nLITHRA CHECK PASSED\r\n";
        assert!(check_console(&full[..], Vec::new(), true).is_ok());
        for line in [
            "",
            "kernel panic",
            "no LITHRA CHECK PASSED",
            "LITHRA CHECK FAILED\nLITHRA CHECK PASSED",
        ] {
            assert!(check_console(line.as_bytes(), Vec::new(), false).is_err());
        }
    }
}
