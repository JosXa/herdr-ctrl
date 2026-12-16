use crate::fail::fail;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Runner {
    pub host: String,
    pub session: String,
    pub name: Option<String>,
}

#[derive(Deserialize)]
struct Machine {
    name: String,
    session: String,
}

#[derive(Deserialize)]
struct Listing {
    terminals: Vec<Terminal>,
}

#[derive(Deserialize)]
struct Terminal {
    address: String,
    state: String,
}

fn output(command: &mut Command) -> Result<Vec<u8>> {
    let result = command.stdin(Stdio::null()).output()?;
    if !result.status.success() {
        let error = if result.stderr.is_empty() { result.stdout } else { result.stderr };
        anyhow::bail!("{}: {}", result.status, String::from_utf8_lossy(&error).trim());
    }
    Ok(result.stdout)
}

impl Runner {
    pub fn new(host: String) -> Result<Self> {
        if host.is_empty() || host.starts_with('-') || host.contains(char::is_whitespace) {
            return Err(fail("usage", "use an SSH host for --runner"));
        }
        Ok(Self { host, session: crate::instance::private_session()?, name: None })
    }

    pub fn add(&mut self, mut hc: Command) -> Result<()> {
        let reply = output(hc.args(["machine", "add", &self.host, "--session", &self.session, "--json"]))
            .with_context(|| format!("could not add runner {}", self.host))?;
        let machine: Machine = serde_json::from_slice(&reply)?;
        ensure!(machine.session == self.session, "hc did not attach the private session");
        self.name = Some(machine.name);
        Ok(())
    }

    pub fn exec(&self, mut hc: Command) -> Result<Command> {
        let name = self.name.as_deref().context("runner is still connecting")?;
        hc.args(["exec", "--on", name, "--env", &format!("HC_SESSION={}", self.session), "--"]);
        Ok(hc)
    }

    pub fn wait_ready(&self, hc: Command) -> Result<()> {
        output(self.exec(hc)?.arg("true")).context("runner did not connect")?;
        Ok(())
    }

    fn ssh(&self, command: &str) -> Result<Vec<u8>> {
        let mut ssh = Command::new("ssh");
        ssh.args(["-T", "-oBatchMode=yes", "-oConnectTimeout=5"]);
        let host = match self.host.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => {
                ssh.args(["-p", port]);
                host
            }
            _ => &self.host,
        };
        output(ssh.args(["--", host, &format!("env HC_SESSION={} {command}", self.session)]))
            .with_context(|| format!("{} (HC_SESSION={})", self.host, self.session))
    }

    pub fn stop(&self) -> Result<()> {
        let bytes = self.ssh("hc ls --all --json")?;
        let script = Listing::cleanup_script(&bytes)
            .inspect_err(|_| {
                let _ = self.ssh("hc server stop");
            })?;
        self.ssh(&format!("sh -c '{script}'"))?;
        Ok(())
    }
}

impl Listing {
    fn cleanup_script(bytes: &[u8]) -> Result<String> {
        let listing: Listing = serde_json::from_slice(bytes)?;
        let mut script = String::from("failed=0; ");
        for terminal in listing.terminals {
            let id = &terminal.address;
            if id.contains('/') {
                continue;
            }
            ensure!(id.starts_with('t') && id.bytes().all(|c| c.is_ascii_alphanumeric()), "invalid terminal address");
            if terminal.state == "live" {
                script.push_str(&format!("hc kill {id} || [ $? = 3 ] || failed=1; "));
            }
            script.push_str(&format!("hc rm {id} || [ $? = 3 ] || failed=1; "));
        }
        script.push_str("hc server stop && exit $failed");
        Ok(script)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_skips_other_machines_and_stops_even_after_a_failed_removal() {
        let script = Listing::cleanup_script(br#"{"terminals":[
            {"address":"t1","state":"finished"},
            {"address":"nested/t2","state":"live"},
            {"address":"t3","state":"live"}
        ]}"#).unwrap();
        let result = Command::new("sh")
            .arg("-c")
            .arg(format!(r#"hc() {{ echo "$*"; test "$*" != "rm t1"; }}; {script}"#))
            .output().unwrap();
        assert!(!result.status.success());
        assert_eq!(result.stdout, b"rm t1\nkill t3\nrm t3\nserver stop\n");
    }

    #[test]
    fn cleanup_rejects_shell_syntax_in_terminal_addresses() {
        assert!(Listing::cleanup_script(br#"{"terminals":[{"address":"t1; true","state":"live"}]}"#).is_err());
    }
}
