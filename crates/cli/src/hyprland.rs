use crate::target::Ctrl;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

pub fn unchanged(pid: u32) -> Result<bool> {
    let running = format!("/proc/{pid}/exe");
    let path = fs::read_link(&running)?;
    let path = path.to_str().context("non-UTF8 Herdr executable path")?;
    let installed = Path::new(path.strip_suffix(" (deleted)").unwrap_or(path));
    let a = fs::metadata(&running)?;
    let b = installed.metadata().context("install the new Herdr executable before restarting")?;
    if a.dev() == b.dev() && a.ino() == b.ino() {
        return Ok(true);
    }
    match Command::new("cmp").arg("-s").arg(running).arg(installed).status()?.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("could not compare the installed and running Herdr builds"),
    }
}

fn terminal(ctrl: &mut Ctrl) -> Result<Option<String>> {
    let tree = ctrl.tree()?;
    Ok(tree
        .nodes
        .iter()
        .find(|n| n.flags.focused && n.key_context.as_deref() == Some("Terminal"))
        .and_then(|n| n.id.as_deref()?.strip_prefix("term-"))
        .map(str::to_owned))
}

pub struct Tile {
    instance: String,
    terminal: Option<String>,
}

impl Tile {
    fn ctl(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("hyprctl").args(["-i", &self.instance]).args(args).output()?;
        let text = String::from_utf8(output.stdout)?;
        ensure!(
            output.status.success() && (args[0] != "eval" || text.trim() == "ok"),
            "Hyprland: {text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(text)
    }

    fn wait_window(&self, matches: impl Fn(&Value) -> bool) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            let clients: Vec<Value> = serde_json::from_str(&self.ctl(&["clients", "-j"])?)?;
            if clients.iter().any(&matches) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!("timed out waiting for the Hyprland window during Herdr restart")
    }

    pub fn reserve(current: &mut Ctrl) -> Result<Option<Self>> {
        let previous = current.hello.pid;
        let env = fs::read(format!("/proc/{previous}/environ"))?;
        let env = String::from_utf8_lossy(&env);
        let Some(instance) = env.split('\0').find_map(|s| s.strip_prefix("HYPRLAND_INSTANCE_SIGNATURE=")) else {
            return Ok(None);
        };
        let tile = Self {
            instance: instance.into(),
            terminal: terminal(current)?,
        };
        let name = format!("herdr-restart-{previous}");
        let mut command = format!("kitty --class {name} --hold -o confirm_os_window_close=0 -e ");
        if let Some(address) = &tile.terminal {
            command.push_str("env ");
            for entry in env
                .split('\0')
                .filter(|s| s.starts_with("HC_SESSION=") || s.starts_with("XDG_STATE_HOME="))
            {
                command.push_str(&format!("'{}' ", entry.replace('\'', "'\\''")));
            }
            command.push_str(&format!("hc attach '{}'", address.replace('\'', "'\\''")));
        } else {
            command.push_str("printf 'Restarting Herdr…'");
        }
        tile.ctl(&[
            "eval",
            &format!(
                "local owner={}; local pid={previous}; local command={}; {}",
                std::process::id(),
                json!(command),
                include_str!("restart.lua")
            ),
        ])?;
        tile.wait_window(|w| w["class"] == name)?;
        ensure!(terminal(current)? == tile.terminal, "Restart postponed: the focused terminal changed");
        tile.ctl(&["eval", "herdr_restart.reserve()"])?;
        Ok(Some(tile))
    }

    pub fn restore(&self, ctrl: &mut Ctrl) -> Result<()> {
        let pid = ctrl.hello.pid;
        self.wait_window(|w| w["pid"] == pid && w["class"] == "herdr-app")?;
        if self.terminal.is_some() {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(3) && terminal(ctrl)? != self.terminal {
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        self.ctl(&["eval", &format!("herdr_restart.finish({pid})")])?;
        Ok(())
    }
}

impl Drop for Tile {
    fn drop(&mut self) {
        let _ = self.ctl(&[
            "eval",
            &format!(
                "if herdr_restart and herdr_restart.owner == {} then herdr_restart.cancel() end",
                std::process::id()
            ),
        ]);
    }
}
