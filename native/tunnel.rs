//! Own the OpenSSH client for one Redis session. Forward to a private socket,
//! avoiding both a public listener and the "find a free port, release it" race.
use anyhow::{Context, Result, bail, ensure};
use redis::{IntoConnectionInfo, RedisConnectionInfo};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use url::Url;

pub fn validate(ssh: &str, url: &Url) -> Result<()> {
    ensure!(
        url.scheme() != "rediss",
        "TLS over SSH is not supported. Use a direct TLS connection."
    );
    ensure!(
        url.scheme() == "redis",
        "SSH tunnels support standalone Redis only."
    );
    let valid = |v: &str| {
        !v.is_empty()
            && !v.starts_with('-')
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let (user, host) = ssh
        .split_once('@')
        .map_or((None, ssh), |(u, h)| (Some(u), h));
    ensure!(
        user.is_none_or(valid) && (valid(host) || host.parse::<std::net::Ipv6Addr>().is_ok()),
        "Enter an SSH host, user@host or SSH config alias. Set nonstandard ports in ~/.ssh/config."
    );
    let host = url.host_str().context("Missing Redis host")?;
    ensure!(
        valid(host) || matches!(url.host(), Some(url::Host::Ipv6(_))),
        "Use one standalone Redis host for an SSH tunnel."
    );
    Ok(())
}

pub struct Tunnel {
    process: Child,
    directory: PathBuf,
}

fn socket_url(path: &Path, info: &RedisConnectionInfo) -> Result<String> {
    let mut local = Url::parse("redis+unix:///")?;
    local.set_path(path.to_str().context("Invalid socket path")?);
    {
        let mut query = local.query_pairs_mut();
        query.append_pair("db", &info.db.to_string());
        if let Some(user) = &info.username {
            query.append_pair("user", user);
        }
        if let Some(pass) = &info.password {
            query.append_pair("pass", pass);
        }
    }
    Ok(local.into())
}

impl Tunnel {
    #[cfg(unix)]
    pub fn open(ssh: &str, url: &str) -> Result<(Self, String)> {
        use std::os::unix::fs::{DirBuilderExt, FileTypeExt};
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let remote = Url::parse(url).context("Invalid Redis URL")?;
        validate(ssh, &remote)?;
        let info = remote.clone().into_connection_info()?;
        // Portable sockaddr_un paths are short. Avoid long, per-app macOS TMPDIRs.
        let directory = PathBuf::from(format!(
            "/tmp/redwood-ssh-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let socket = directory.join("redis.sock");
        let target = format!(
            "{}:{}:{}",
            socket.display(),
            remote.host_str().unwrap(),
            remote.port().unwrap_or(6379)
        );
        let local = socket_url(&socket, &info.redis)?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .context("Could not create a private SSH socket directory")?;
        // No shell, no remote command, no SSH password prompt. Always own a
        // separate foreground process even if the user's config enables sharing.
        let child = Command::new("/usr/bin/ssh")
            .args([
                "-NTnax",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oUpdateHostKeys=no",
                "-oControlMaster=no",
                "-oControlPath=none",
                "-oControlPersist=no",
                "-oForkAfterAuthentication=no",
                "-oPermitLocalCommand=no",
                "-oExitOnForwardFailure=yes",
                "-oConnectTimeout=6",
                "-oConnectionAttempts=1",
                "-oServerAliveInterval=20",
                "-oServerAliveCountMax=3",
                "-oLogLevel=ERROR",
                "-L",
                &target,
                "--",
                ssh,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let process = child
            .inspect_err(|_| {
                let _ = fs::remove_dir(&directory);
            })
            .context("Could not start /usr/bin/ssh")?;
        let mut tunnel = Self { process, directory };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            tunnel.check()?;
            if socket
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_socket())
            {
                return Ok((tunnel, local));
            }
            ensure!(
                Instant::now() < deadline,
                "SSH handshake timed out. Check the SSH host and agent."
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(not(unix))]
    pub fn open(_: &str, _: &str) -> Result<(Self, String)> {
        bail!("Managed SSH tunnels require macOS or Linux.")
    }

    pub fn check(&mut self) -> Result<()> {
        if let Some(status) = self.process.try_wait()? {
            bail!(
                "SSH exited ({status}). Check the host, known_hosts and SSH agent, then reconnect."
            )
        }
        Ok(())
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_file(self.directory.join("redis.sock"));
        let _ = fs::remove_dir(&self.directory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_valid_aliases_and_standalone_targets() {
        let url = Url::parse("redis://127.0.0.1:6379/0").unwrap();
        for host in ["alias", "dev@jump.example", "alice@::1"] {
            validate(host, &url).unwrap();
        }
        for host in [
            "",
            "-oProxyCommand=x",
            "user@-host",
            "tom:password@server",
            "user@host -v",
            "foo;bar",
            "user@host:2222",
            "foo@bar@host",
        ] {
            assert!(validate(host, &url).is_err())
        }
        assert!(validate("host", &Url::parse("rediss://server/0").unwrap()).is_err());
        assert!(validate("host", &Url::parse("redis://node1,node2/0").unwrap()).is_err());
    }
    #[test]
    fn unix_url_round_trips_acl_and_database() {
        let info = "redis://user%40domain:p%3D%2B%26%40%23%25@server/6"
            .into_connection_info()
            .unwrap();
        let local = socket_url(Path::new("/tmp/test.sock"), &info.redis).unwrap();
        let forwarded = local.into_connection_info().unwrap();
        assert_eq!(info.redis.username, forwarded.redis.username);
        assert_eq!(info.redis.password, forwarded.redis.password);
        assert_eq!(info.redis.db, forwarded.redis.db);
    }
    #[cfg(unix)]
    #[test]
    #[ignore = "requires REDWOOD_TEST_SSH and Redis on the remote loopback"]
    fn ping_then_reap() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let (mut t, url) = Tunnel::open(
            &std::env::var("REDWOOD_TEST_SSH")?,
            "redis://127.0.0.1:6379/0",
        )?;
        let directory = t.directory.clone();
        let pid = t.process.id();
        assert_eq!(directory.metadata()?.permissions().mode() & 0o777, 0o700);
        let mut connection =
            redis::Client::open(url)?.get_connection_with_timeout(Duration::from_secs(5))?;
        connection.set_read_timeout(Some(Duration::from_secs(5)))?;
        assert_eq!(redis::cmd("PING").query::<String>(&mut connection)?, "PONG");
        t.check()?;
        drop(connection);
        drop(t);
        assert!(!directory.exists());
        assert!(
            !Command::new("/bin/ps")
                .args(["-p", &pid.to_string()])
                .stdout(Stdio::null())
                .status()?
                .success()
        );
        Ok(())
    }
}
