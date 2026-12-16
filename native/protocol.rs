//! Data shared by the Rune UI and the native Redis worker.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Request {
    Stats,
    Overview,
    Scan {
        pattern: String,
        cursor: u64,
    },
    Inspect {
        key: String,
        cursor: String,
    },
    Write {
        key: String,
        kind: String,
        field: String,
        value: String,
        create: bool,
    },
    Remove {
        key: String,
        kind: String,
        field: String,
    },
    Expire {
        key: String,
        seconds: i64,
    },
    Rename {
        key: String,
        to: String,
    },
    Delete {
        key: String,
    },
    Console(String),
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Response {
    Stats(Stats),
    Scan { keys: Vec<Key>, cursor: u64 },
    Detail(Detail),
    Changed(Option<String>),
    Output(String),
}
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Stats {
    pub cluster: bool,
    pub size: u64,
    pub version: String,
    pub memory: String,
    pub clients: u64,
    pub ops: u64,
    pub info: String,
    pub databases: Vec<(i64, u64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub primaries: Vec<PrimaryStats>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PrimaryStats {
    pub address: String,
    pub slots: usize,
    pub stats: Stats,
    #[serde(default)]
    pub replicas: Vec<ReplicaStats>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ReplicaStats {
    pub address: String,
    pub stats: Option<Stats>,
}

impl Stats {
    pub fn nodes(&self) -> impl Iterator<Item = (&str, Option<&Stats>)> {
        self.primaries.iter().flat_map(|p| {
            std::iter::once((p.address.as_str(), Some(&p.stats))).chain(
                p.replicas
                    .iter()
                    .map(|r| (r.address.as_str(), r.stats.as_ref())),
            )
        })
    }

    pub fn info_field(&self, field: &str) -> Option<&str> {
        self.info
            .lines()
            .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))
    }

    pub fn memory_bytes(&self) -> u64 {
        if self.primaries.is_empty() {
            self.info_field("used_memory")
                .and_then(|v| v.parse().ok())
                .unwrap_or_default()
        } else {
            self.primaries.iter().map(|p| p.stats.memory_bytes()).sum()
        }
    }

    pub fn has_info(&self) -> bool {
        if self.primaries.is_empty() {
            !self.info.is_empty()
        } else {
            self.primaries.iter().all(|p| !p.stats.info.is_empty())
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Key {
    pub name: String,
    pub kind: String,
    pub ttl: Option<i64>,
    pub memory: Option<u64>,
}
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Detail {
    pub memory: Option<u64>,
    pub key: String,
    pub kind: String,
    pub ttl: i64,
    pub len: u64,
    pub rows: Vec<(String, String)>,
    pub next: Option<String>,
}

pub fn bytes(s: &str) -> Result<Vec<u8>> {
    if let Some(hex) = s.strip_prefix("hex:") {
        ensure!(
            hex.bytes().all(|b| b.is_ascii_hexdigit()) && hex.len() % 2 == 0,
            "Use pairs of hexadecimal digits after hex: or prefix literal text with text:"
        );
        return (0..hex.len())
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(&hex[i..i + 2], 16)
                    .context("Invalid hex: value. Prefix literal text with text:")
            })
            .collect();
    }
    Ok(s.strip_prefix("text:").unwrap_or(s).as_bytes().to_vec())
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
}
