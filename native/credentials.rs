//! A record contains either a native-store reference or a private file password.
//! A reference never falls back to disk when the keyring is locked or unavailable.
use crate::profiles::Profile;
use anyhow::{Context, Result, ensure};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

const SERVICE: &str = "local.redwood.redis";
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Store {
    Keychain,
    SecretService,
    File,
}
impl Store {
    pub fn label(self) -> &'static str {
        match self {
            Self::Keychain => "macOS Keychain",
            Self::SecretService => "Secret Service",
            Self::File => "private file (plaintext)",
        }
    }
}
fn account(p: &Profile) -> Result<String> {
    let (mut url, _) = crate::profiles::split_url(&p.url)?;
    url.set_path("");
    Ok(
        blake3::hash(&serde_json::to_vec(&(&p.name, url.as_str(), &p.ssh))?)
            .to_hex()
            .to_string(),
    )
}
pub fn same_server(a: &Profile, b: &Profile) -> bool {
    let mut renamed = a.clone();
    renamed.name.clone_from(&b.name);
    matches!((account(&renamed),account(b)),(Ok(x),Ok(y)) if x==y)
}
struct Record {
    dir: PathBuf,
    id: String,
}
impl Record {
    fn new(profile: &Profile) -> Result<Self> {
        let dir = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .context("No directory for password storage")?
            .join("redwood/credentials");
        Ok(Self {
            dir,
            id: account(profile)?,
        })
    }
    fn path(&self) -> PathBuf {
        self.dir.join(&self.id)
    }
    fn record(&self) -> Result<Option<(Store, String)>> {
        use std::io::Read;
        #[cfg(unix)]
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let mut f = match options.open(self.path()) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let meta = f.metadata()?;
        ensure!(meta.is_file(), "Invalid credential record");
        #[cfg(unix)]
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "Credential file must be private (0600)"
        );
        let mut raw = String::new();
        f.read_to_string(&mut raw)?;
        let result = match raw.as_str() {
            "keychain" => (Store::Keychain, String::new()),
            "secret-service" => (Store::SecretService, String::new()),
            _ => (
                Store::File,
                raw.strip_prefix("file\n")
                    .context("Unknown credential record")?
                    .to_owned(),
            ),
        };
        Ok(Some(result))
    }
    fn write(&self, store: Store, password: &str) -> Result<()> {
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&self.dir)?;
        let meta = fs::symlink_metadata(&self.dir)?;
        ensure!(meta.is_dir(), "Invalid credentials directory");
        #[cfg(unix)]
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "Credentials directory must be private (0700)"
        );
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        match store {
            Store::Keychain => temp.write_all(b"keychain")?,
            Store::SecretService => temp.write_all(b"secret-service")?,
            Store::File => {
                temp.write_all(b"file\n")?;
                temp.write_all(password.as_bytes())?
            }
        }
        temp.persist(self.path())?;
        Ok(())
    }
}

pub fn stored(p: &Profile) -> Result<Option<Store>> {
    Ok(Record::new(p)?.record()?.map(|(store, _)| store))
}
pub fn get(p: &Profile) -> Result<Option<String>> {
    let record = Record::new(p)?;
    let Some((store, value)) = record.record()? else {
        return Ok(None);
    };
    if store == Store::File {
        return Ok(Some(value));
    }
    native::get(&record.id, store).map(Some).with_context(|| {
        format!(
            "Cannot read {}. Unlock it or enter a replacement password.",
            store.label()
        )
    })
}
pub fn remember_after_login(profile: &Profile, password: &str) -> Option<String> {
    match save(profile, password) {
        Ok(Store::File) => Some(
            "Password saved in a private plaintext file. No system keyring was available.".into(),
        ),
        Ok(_) => None,
        Err(e) => Some(format!("Connected, but password was not saved. {e:#}")),
    }
}
pub fn save(p: &Profile, password: &str) -> Result<Store> {
    ensure!(!password.is_empty(), "Password is empty");
    let record = Record::new(p)?;
    let previous = record.record()?.map(|(s, _)| s);
    let native = native::save(&record.id, password)?;
    let store = select_store(previous, native)?;
    record.write(store, password)?;
    Ok(store)
}
fn select_store(previous: Option<Store>, native: Option<Store>) -> Result<Store> {
    if let Some(store) = native {
        return Ok(store);
    }
    ensure!(
        previous.is_none_or(|s| s == Store::File),
        "Unlock the original password store before changing this password"
    );
    ensure!(cfg!(unix), "No supported password store available");
    Ok(Store::File)
}
pub fn forget(p: &Profile) -> Result<()> {
    let record = Record::new(p)?;
    if let Some((store, _)) = record.record()? {
        if store != Store::File {
            native::delete(&record.id, store)?
        }
        fs::remove_file(record.path())?;
    }
    Ok(())
}
#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use security_framework::passwords::*;
    pub fn get(id: &str, store: Store) -> Result<String> {
        ensure!(
            store == Store::Keychain,
            "This profile uses a different system store"
        );
        Ok(String::from_utf8(get_generic_password(SERVICE, id)?)?)
    }
    pub fn save(id: &str, password: &str) -> Result<Option<Store>> {
        match set_generic_password(SERVICE, id, password.as_bytes()) {
            Ok(()) => Ok(Some(Store::Keychain)),
            // errSecNotAvailable, errSecNoSuchKeychain, errSecNoDefaultKeychain.
            Err(e) if matches!(e.code(), -25291 | -25294 | -25307) => Ok(None),
            Err(e) => Err(e).context("Keychain did not allow saving this password"),
        }
    }
    pub fn delete(id: &str, store: Store) -> Result<()> {
        ensure!(
            store == Store::Keychain,
            "This profile uses a different system store"
        );
        match delete_generic_password(SERVICE, id) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}
#[cfg(any(test, target_os = "linux"))]
fn service_missing(err: &str) -> bool {
    [
        "org.freedesktop.DBus.Error.ServiceUnknown",
        "org.freedesktop.secrets was not provided",
        "Cannot autolaunch D-Bus",
        "Could not connect: No such file or directory",
        "The name is not activatable",
    ]
    .iter()
    .any(|needle| err.contains(needle))
}
#[cfg(target_os = "linux")]
mod native {
    use super::*;
    use std::process::{Command, Stdio};
    fn run(id: &str, op: &str, password: Option<&str>) -> Result<Option<String>> {
        let mut cmd = Command::new("secret-tool");
        cmd.env("LC_ALL", "C").arg(op);
        if op == "store" {
            cmd.arg("--label=Redwood Redis password");
        }
        cmd.args(["service", SERVICE, "account", id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let sent = child
            .stdin
            .take()
            .map(|mut input| input.write_all(password.unwrap_or_default().as_bytes()));
        let output = child.wait_with_output()?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            if service_missing(&err) {
                return Ok(None);
            }
            anyhow::bail!(
                "Secret Service refused {op}. Check the desktop keyring and its unlock prompt."
            )
        }
        sent.transpose()?;
        Ok(Some(String::from_utf8(output.stdout)?))
    }
    pub fn save(id: &str, password: &str) -> Result<Option<Store>> {
        Ok(run(id, "store", Some(password))?.map(|_| Store::SecretService))
    }
    pub fn get(id: &str, store: Store) -> Result<String> {
        ensure!(
            store == Store::SecretService,
            "This profile uses a different system store"
        );
        run(id, "lookup", None)?.context("Secret Service unavailable")
    }
    pub fn delete(id: &str, store: Store) -> Result<()> {
        ensure!(
            store == Store::SecretService,
            "This profile uses a different system store"
        );
        run(id, "clear", None)?.context("Secret Service unavailable")?;
        Ok(())
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod native {
    use super::*;
    pub fn get(_: &str, _: Store) -> Result<String> {
        anyhow::bail!("System password store unavailable")
    }
    pub fn save(_: &str, _: &str) -> Result<Option<Store>> {
        Ok(None)
    }
    pub fn delete(_: &str, _: Store) -> Result<()> {
        anyhow::bail!("System password store unavailable")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_is_bound_to_transport_and_identity() {
        let a = Profile {
            name: "primary".into(),
            url: "redis://user@host:6379/0".into(),
            read_only: false,
            ssh: None,
        };
        let mut b = a.clone();
        b.url = "redis://user@host:6379/1".into();
        assert_eq!(account(&a).unwrap(), account(&b).unwrap());
        for url in [
            "rediss://user@host:6379/0",
            "redis://other@host:6379/0",
            "redis://user@other:6379/0",
            "redis://user@host:6380/0",
        ] {
            b.url = url.into();
            assert!(!same_server(&a, &b));
        }
        b = a.clone();
        b.ssh = Some("bastion".into());
        assert!(!same_server(&a, &b));
        b = a.clone();
        b.name = "another".into();
        assert!(same_server(&a, &b));
        assert_ne!(account(&a).unwrap(), account(&b).unwrap());
    }
    #[test]
    fn fallback_only_for_absent_service() {
        assert!(service_missing("secret-tool: The name is not activatable"));
        assert!(!service_missing(
            "secret-tool: User cancelled the operation"
        ));
        assert!(!service_missing("Keyring is locked"));
        assert!(select_store(Some(Store::Keychain), None).is_err());
        assert!(select_store(Some(Store::SecretService), None).is_err());
        #[cfg(unix)]
        assert_eq!(select_store(None, None).unwrap(), Store::File);
    }
    #[test]
    #[cfg(unix)]
    fn fallback_is_private_reversible_and_rejects_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = tempfile::tempdir().unwrap();
        let r = Record {
            dir: temp.path().join("credentials"),
            id: "test".into(),
        };
        r.write(Store::File, " \n@#猫\n").unwrap();
        assert_eq!(
            fs::metadata(&r.dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(r.path()).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(r.record().unwrap().unwrap().1, " \n@#猫\n");
        r.write(Store::Keychain, "never-save-this").unwrap();
        assert_eq!(fs::read_to_string(r.path()).unwrap(), "keychain");
        fs::set_permissions(r.path(), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(r.record().is_err());
        fs::remove_file(r.path()).unwrap();
        symlink("/dev/null", r.path()).unwrap();
        assert!(r.record().is_err());
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "uses a temporary entry in the local macOS Keychain"]
    fn keychain_roundtrip() -> Result<()> {
        let p = Profile {
            name: format!(
                "test-{}-{}",
                std::process::id(),
                chrono::Local::now().timestamp_micros()
            ),
            url: "redis://localhost:6389/0".into(),
            read_only: false,
            ssh: None,
        };
        assert!(get(&p)?.is_none());
        for value in ["hello%:#", "new 猫"] {
            assert_eq!(save(&p, value)?, Store::Keychain);
            assert_eq!(get(&p)?.as_deref(), Some(value));
        }
        forget(&p)?;
        assert!(get(&p)?.is_none());
        assert!(native::get(&account(&p)?, Store::Keychain).is_err());
        Ok(())
    }
}
