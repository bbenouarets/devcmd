//! Persistent configuration stored in `~/.config/devcmd/config.toml`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 9420;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Identity of this installation.
    pub device: DeviceConfig,
    /// Settings for the git server every installation runs.
    pub server: ServerConfig,
    /// Settings of the vault sync.
    pub sync: SyncConfig,
    /// The background service.
    pub service: ServiceConfig,
    /// Remote builds for paired devices.
    pub build: BuildConfig,
    /// Docker: share this device's engine, use those of paired devices.
    pub docker: DockerConfig,
    /// Port forwarding to services of this device.
    pub ports: PortsConfig,
    /// Interactive shells for paired devices (`devcmd shell`).
    pub shell: ShellConfig,
    /// Devices linked with `devcmd pair`.
    #[serde(rename = "peer")]
    pub peers: Vec<Peer>,
    /// Tokens for servers added manually with `devcmd login`, keyed by `host:port`.
    pub servers: BTreeMap<String, KnownServer>,
    /// Synchronised folders (Obsidian vaults).
    #[serde(rename = "vault")]
    pub vaults: Vec<VaultConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfig {
    /// How often (seconds) the vaults are checked for local changes.
    pub check_secs: u64,
    /// Local changes are committed once the vault was quiet this long.
    pub quiet_secs: u64,
    /// How often (seconds) the server is asked for changes of other devices.
    pub fetch_secs: u64,
    /// Desktop notifications for conflicts that need a decision.
    pub notify: bool,
    /// Name of this device in the history (defaults to the host name).
    pub device: Option<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self { check_secs: 5, quiet_secs: 4, fetch_secs: 30, notify: true, device: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultConfig {
    pub name: String,
    pub path: PathBuf,
    /// Git URL on the devcmd server, e.g. `http://pc:9420/vaults/notes.git`.
    pub remote: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Directory that holds the bare repositories.
    pub root: Option<PathBuf>,
    pub port: u16,
    /// Shared secret clients must present (HTTP basic auth password).
    pub token: Option<String>,
    /// Name announced on the network (defaults to the host name).
    pub name: Option<String>,
    /// The background service runs this server (default). Every installation
    /// is server and client at the same time.
    pub serve: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceConfig {
    /// Install the background service automatically on first use.
    pub auto: bool,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self { auto: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildConfig {
    /// Paired devices may build, test and run projects here
    /// (`devcmd builder on`). Off by default: it runs their code.
    pub accept: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerConfig {
    /// Paired devices may use this device's Docker engine (`devcmd allow docker`).
    /// Off by default: Docker access equals root access.
    pub accept: bool,
    /// Paired devices whose Docker engine the service makes available locally
    /// (`devcmd docker connect <device>`).
    pub connect: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Paired devices may open a shell here (`devcmd allow shell`).
    pub accept: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PortsConfig {
    /// Paired devices may reach services listening on localhost here
    /// (`devcmd allow ports`).
    pub accept: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// Stable random id; identifies this device to its peers even when its
    /// name or IP address changes.
    pub id: Option<String>,
    /// Display name (defaults to the host name).
    pub name: Option<String>,
}

/// A device linked with `devcmd pair`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Peer {
    pub id: String,
    pub name: String,
    /// Host part of `devcmd://<slug>/…` remote URLs. Fixed at pairing time.
    pub slug: String,
    /// Token we present to the peer's server.
    pub token: String,
    /// Token the peer presents to our server.
    pub grant: String,
    /// Last known `host:port`, kept up to date via mDNS.
    pub addr: String,
    /// SHA-256 of the peer's TLS certificate, pinned at pairing. Empty for
    /// devices paired before encryption (they have to pair again).
    pub fp: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self { root: None, port: DEFAULT_PORT, token: None, name: None, serve: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KnownServer {
    pub token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Config {
    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("devcmd")
            .join("config.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("invalid config {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // The file contains tokens: keep it private.
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn repo_root(&self) -> PathBuf {
        self.server.root.clone().unwrap_or_else(|| {
            dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("devcmd")
                .join("repos")
        })
    }

    /// Name of this device: in the network, on peers and in the sync history.
    pub fn device_name(&self) -> String {
        std::env::var("DEVCMD_DEVICE")
            .ok()
            .filter(|d| !d.is_empty())
            .or_else(|| self.device.name.clone())
            .or_else(|| self.sync.device.clone())
            .or_else(|| self.server.name.clone())
            .unwrap_or_else(crate::util::hostname)
    }

    pub fn server_name(&self) -> String {
        self.device_name()
    }

    /// The device id, generated (and saved) on first use.
    pub fn ensure_device_id(&mut self) -> Result<String> {
        if let Some(id) = &self.device.id {
            return Ok(id.clone());
        }
        let id = crate::util::random_token()[..12].to_string();
        self.device.id = Some(id.clone());
        self.save()?;
        Ok(id)
    }

    /// Paired device by name, slug or id (case-insensitive).
    pub fn peer(&self, spec: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| p.id == spec || p.slug.eq_ignore_ascii_case(spec) || p.name.eq_ignore_ascii_case(spec))
    }

    /// Base URL of our own server as used by this machine itself.
    pub fn self_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.server.port)
    }

    /// Returns the local server token, generating and saving one if necessary.
    pub fn ensure_token(&mut self) -> Result<String> {
        if let Some(t) = &self.server.token {
            return Ok(t.clone());
        }
        let token = crate::util::random_token();
        self.server.token = Some(token.clone());
        self.save()?;
        Ok(token)
    }

    /// Token for a remote server identified by `host:port`.
    pub fn token_for(&self, host_port: &str) -> Option<String> {
        if let Some(p) = self.peers.iter().find(|p| p.addr == host_port) {
            return Some(p.token.clone());
        }
        if let Some(s) = self.servers.get(host_port) {
            return Some(s.token.clone());
        }
        // Our own server (possibly started with --port), reached through a local address.
        let (host, _port) = host_port.rsplit_once(':')?;
        if crate::util::is_local_host(host) {
            return self.server.token.clone();
        }
        None
    }
}
