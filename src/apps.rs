//! Quitting and starting desktop apps whose login aiom swaps. A running app
//! keeps its login in memory and writes it back on exit, so its files can
//! only be replaced while it is closed.

use anyhow::{bail, Context, Result};
use std::cell::{Cell, RefCell};
use std::process::{Command, Stdio};

pub trait AppRunner {
    fn is_running(&self, bundle_id: &str) -> Result<bool>;
    /// Ask the app to quit the normal way (like Cmd+Q). Returns at once;
    /// callers wait for `is_running` to turn false.
    fn quit(&self, bundle_id: &str) -> Result<()>;
    fn launch(&self, bundle_id: &str) -> Result<()>;
    /// Whether a process with this id exists.
    fn pid_alive(&self, pid: u32) -> bool;
    /// Ids of the running processes whose program is called `name`.
    fn pids_named(&self, name: &str) -> Vec<u32>;
    /// Run a command to completion (e.g. a CLI's "stop the background
    /// service"); fails when it exits with an error.
    fn run(&self, program: &std::path::Path, args: &[String]) -> Result<()>;
    /// What happened, for tests.
    fn log(&self) -> Vec<String> {
        Vec::new()
    }
}

/// macOS: `lsappinfo` for "is it running", AppleScript to quit, `open` to
/// start.
pub struct MacApps;

fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Whether `lsappinfo info -only pid` output names a process. It prints
/// `"pid"=123` for a running app and nothing for one that is not.
fn lsappinfo_has_pid(output: &str) -> bool {
    output
        .trim()
        .strip_prefix("\"pid\"=")
        .is_some_and(|pid| pid.trim().parse::<u32>().is_ok_and(|pid| pid > 0))
}

impl AppRunner for MacApps {
    fn is_running(&self, bundle_id: &str) -> Result<bool> {
        // Not osascript: on some Macs it prints its answer and then never
        // finishes exiting, which left the app waiting forever on launch.
        let out = Command::new("lsappinfo")
            .args(["info", "-only", "pid", "-app", bundle_id])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .context("running lsappinfo")?;
        if !out.status.success() {
            bail!("lsappinfo could not tell whether {bundle_id} is running");
        }
        Ok(lsappinfo_has_pid(&String::from_utf8_lossy(&out.stdout)))
    }

    fn quit(&self, bundle_id: &str) -> Result<()> {
        // Do not wait for osascript at all: the app may first ask the user
        // to confirm, and osascript itself can hang on exit. Callers wait for
        // `is_running` to turn false instead.
        let mut child = Command::new("osascript")
            .args([
                "-e",
                "ignoring application responses",
                "-e",
                &format!("tell application id {} to quit", applescript_string(bundle_id)),
                "-e",
                "end ignoring",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("running osascript")?;
        // Reap it whenever it does exit, without holding anyone up.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn launch(&self, bundle_id: &str) -> Result<()> {
        let status = Command::new("open")
            .args(["-b", bundle_id])
            .status()
            .context("running open")?;
        if !status.success() {
            bail!("could not start {bundle_id}");
        }
        Ok(())
    }

    fn pid_alive(&self, pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn pids_named(&self, name: &str) -> Vec<u32> {
        Command::new("pgrep")
            .args(["-x", name])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter_map(|line| line.trim().parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn run(&self, program: &std::path::Path, args: &[String]) -> Result<()> {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("running {}", program.display()))?;
        if !out.status.success() {
            bail!(
                "{} {} failed: {}",
                program.display(),
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }
}

/// Used where aiom must not control apps (other systems, `AIOM_NO_APP_CONTROL`).
/// Reports every app as not running and does nothing.
pub struct NoApps;

impl AppRunner for NoApps {
    fn is_running(&self, _bundle_id: &str) -> Result<bool> {
        Ok(false)
    }
    fn quit(&self, _bundle_id: &str) -> Result<()> {
        Ok(())
    }
    fn launch(&self, _bundle_id: &str) -> Result<()> {
        Ok(())
    }
    fn pid_alive(&self, _pid: u32) -> bool {
        false
    }
    fn pids_named(&self, _name: &str) -> Vec<u32> {
        Vec::new()
    }
    fn run(&self, _program: &std::path::Path, _args: &[String]) -> Result<()> {
        Ok(())
    }
}

/// In-memory stand-in for tests.
#[derive(Default)]
pub struct FakeApps {
    pub running: Cell<bool>,
    /// Simulate an app that ignores the quit request.
    pub refuse_quit: Cell<bool>,
    /// Processes that are alive; a command whose last argument is "stop"
    /// ends them, "start" brings back the first one.
    pub pids: RefCell<Vec<u32>>,
    stopped: RefCell<Vec<u32>>,
    /// Processes of a CLI sharing the app's login, whatever its name.
    pub cli_pids: RefCell<Vec<u32>>,
    /// Simulate a service that does not stop.
    pub refuse_stop: Cell<bool>,
    events: RefCell<Vec<String>>,
}

impl AppRunner for FakeApps {
    fn is_running(&self, _bundle_id: &str) -> Result<bool> {
        Ok(self.running.get())
    }
    fn quit(&self, bundle_id: &str) -> Result<()> {
        self.events.borrow_mut().push(format!("quit {bundle_id}"));
        if !self.refuse_quit.get() {
            self.running.set(false);
        }
        Ok(())
    }
    fn launch(&self, bundle_id: &str) -> Result<()> {
        self.events.borrow_mut().push(format!("launch {bundle_id}"));
        self.running.set(true);
        Ok(())
    }
    fn pid_alive(&self, pid: u32) -> bool {
        self.pids.borrow().contains(&pid)
    }
    fn pids_named(&self, _name: &str) -> Vec<u32> {
        self.cli_pids.borrow().clone()
    }
    fn run(&self, program: &std::path::Path, args: &[String]) -> Result<()> {
        let name = program.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.events.borrow_mut().push(format!("run {name} {}", args.join(" ")));
        match args.last().map(String::as_str) {
            Some("stop") if !self.refuse_stop.get() => {
                let gone: Vec<u32> = self.pids.borrow_mut().drain(..).collect();
                self.stopped.borrow_mut().extend(gone);
            }
            Some("start") => {
                if let Some(pid) = self.stopped.borrow_mut().pop() {
                    self.pids.borrow_mut().push(pid);
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn log(&self) -> Vec<String> {
        self.events.borrow().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::lsappinfo_has_pid;

    #[test]
    fn reads_lsappinfo_pid_output() {
        assert!(lsappinfo_has_pid("\"pid\"=746\n"));
        assert!(!lsappinfo_has_pid(""));
        assert!(!lsappinfo_has_pid("\n"));
        assert!(!lsappinfo_has_pid("\"pid\"=0"));
        assert!(!lsappinfo_has_pid("\"pid\"=[ NULL ]"));
    }
}
