use super::*;
use redis::{ConnectionAddr, from_redis_value};

const SLOTS: usize = 16384;

// Only the first brace pair is eligible, and an empty pair hashes the
// entire key. Operate on the original bytes, including binary key names.
fn slot(key: &[u8]) -> usize {
    let mut tag = key;
    if let Some(start) = key.iter().position(|&b| b == b'{') {
        let rest = &key[start + 1..];
        if let Some(end) = rest.iter().position(|&b| b == b'}')
            && end != 0
        {
            tag = &rest[..end];
        }
    }
    let mut crc = 0u16;
    for &byte in tag {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 };
        }
    }
    usize::from(crc) % SLOTS
}

fn address(client: &Client) -> (&str, u16) {
    match &client.get_connection_info().addr {
        ConnectionAddr::Tcp(host, port) | ConnectionAddr::TcpTls { host, port, .. } => {
            (host, *port)
        }
        ConnectionAddr::Unix(_) => ("", 0),
    }
}

fn cluster_node(client: &Client, host: &str, port: u16) -> Result<Node> {
    let mut info = client.get_connection_info().clone();
    match &mut info.addr {
        ConnectionAddr::Tcp(h, p)
        | ConnectionAddr::TcpTls {
            host: h, port: p, ..
        } => {
            ensure!(
                host != "?" && port != 0,
                "Cluster advertised an unreachable node"
            );
            if !host.is_empty() {
                *h = host.to_owned()
            }
            *p = port;
        }
        ConnectionAddr::Unix(_) => bail!("Redis Cluster requires TCP or TLS"),
    }
    Ok(Node {
        client: Client::open(info)?,
        conn: None,
    })
}

fn advertised_node(client: &Client, fields: &[Value]) -> Result<Node> {
    let [host, port, ..] = fields else {
        bail!("Malformed Redis node address")
    };
    let host: Option<String> = from_redis_value(host)?;
    cluster_node(
        client,
        host.as_deref().unwrap_or_default(),
        from_redis_value(port)?,
    )
}

fn endpoint(node: &Node) -> String {
    let (host, port) = address(&node.client);
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

// Replica sockets are for diagnostics only. A replica can be unreachable from
// Redwood even when it is healthy on the cluster's private network.
fn replica_stats(node: &mut Node) -> Result<Stats> {
    if node.conn.is_none() {
        let timeout = Duration::from_millis(800);
        let conn = node.client.get_connection_with_timeout(timeout)?;
        conn.set_read_timeout(Some(timeout))?;
        conn.set_write_timeout(Some(timeout))?;
        node.conn = Some(conn);
    }
    let result = stats(node.connection()?);
    if result.is_err() {
        node.conn = None;
    }
    result
}

pub(super) struct Cluster {
    nodes: Vec<Node>,
    replicas: Vec<Vec<Node>>,
    owners: Vec<usize>,
    // Never squeeze a Redis cursor into the low bits of a synthetic cursor.
    // The browser keeps one current traversal and a bounded opaque token.
    token: u64,
    scan: Option<(usize, u64)>,
}

impl Cluster {
    pub(super) fn discover(client: &Client, con: &mut Connection) -> Result<Self> {
        let ranges: Vec<Vec<Value>> = cmd("CLUSTER")
            .arg("SLOTS")
            .query(con)
            .context("Cannot read Redis Cluster slot map")?;
        Self::from_slots(client, ranges)
    }

    fn from_slots(client: &Client, ranges: Vec<Vec<Value>>) -> Result<Self> {
        let mut replicas: Vec<Vec<Node>> = Vec::new();
        let mut nodes: Vec<Node> = Vec::new();
        let mut owners = vec![usize::MAX; SLOTS];
        for range in ranges {
            let [start, end, Value::Array(primary_info), followers @ ..] = range.as_slice() else {
                bail!("Malformed Redis slot range")
            };
            let start: usize = from_redis_value(start)?;
            let end: usize = from_redis_value(end)?;
            ensure!(start <= end && end < SLOTS, "Invalid Redis slot range");
            let node = advertised_node(client, primary_info)?;
            let idx = nodes
                .iter()
                .position(|n| address(&n.client) == address(&node.client))
                .unwrap_or_else(|| {
                    nodes.push(node);
                    replicas.push(Vec::new());
                    nodes.len() - 1
                });
            owners[start..=end].fill(idx);
            for follower in followers {
                let Value::Array(fields) = follower else {
                    continue;
                };
                let Ok(replica) = advertised_node(client, fields) else {
                    continue;
                };
                // A primary can own several noncontiguous ranges.
                if !replicas[idx]
                    .iter()
                    .any(|r| address(&r.client) == address(&replica.client))
                {
                    replicas[idx].push(replica);
                }
            }
        }
        ensure!(
            !owners.contains(&usize::MAX),
            "Redis Cluster has unassigned slots"
        );
        Ok(Self {
            nodes,
            replicas,
            owners,
            token: 0,
            scan: None,
        })
    }

    fn refresh(&mut self, seed: &mut Node) -> Result<()> {
        // The seed may have gone away after failover. Any healthy primary
        // can supply the map. Discard sockets after a failed topology read.
        let query = |node: &mut Node| {
            let client = node.client.clone();
            let result = node
                .connection()
                .and_then(|conn| Self::discover(&client, conn));
            if result.is_err() {
                node.conn = None;
            }
            result
        };
        let mut fresh = match query(seed) {
            Ok(fresh) => fresh,
            Err(error) => {
                let Some(fresh) = self
                    .nodes
                    .iter_mut()
                    .take(3)
                    .find_map(|node| query(node).ok())
                else {
                    return Err(error);
                };
                fresh
            }
        };
        let mut changed = self.nodes.len() != fresh.nodes.len();
        for (i, node) in fresh.nodes.iter_mut().enumerate() {
            if let Some((j, old)) = self
                .nodes
                .iter_mut()
                .enumerate()
                .find(|(_, old)| address(&old.client) == address(&node.client))
            {
                node.conn = old.conn.take();
                changed |= i != j;
            } else {
                changed = true;
            }
        }
        for replica in fresh.replicas.iter_mut().flatten() {
            if let Some(old) = self
                .replicas
                .iter_mut()
                .flatten()
                .find(|r| address(&r.client) == address(&replica.client))
            {
                replica.conn = old.conn.take();
            }
        }
        fresh.token = self.token;
        if !changed {
            fresh.scan = self.scan;
        }
        *self = fresh;
        Ok(())
    }

    fn scan(&mut self, pattern: &str, cursor: u64) -> Result<Response> {
        let (mut index, mut offset) = if cursor == 0 {
            (0, 0)
        } else {
            ensure!(cursor == self.token, "Scan expired. Refresh the key list.");
            self.scan
                .context("Cluster changed. Refresh the key list.")?
        };
        let mut keys = Vec::new();
        for _ in 0..8 {
            let req = Request::Scan {
                pattern: pattern.into(),
                cursor: offset,
            };
            let Response::Scan {
                keys: page,
                cursor: next,
            } = self.nodes[index].run(&req, None, false)?
            else {
                unreachable!()
            };
            keys.extend(page);
            offset = next;
            if offset != 0 {
                break;
            }
            index += 1;
            if index == self.nodes.len() || keys.len() >= 300 {
                break;
            }
        }
        self.token = self.token.wrapping_add(1).max(1);
        self.scan = (index < self.nodes.len()).then_some((index, offset));
        Ok(Response::Scan {
            keys,
            cursor: if self.scan.is_some() { self.token } else { 0 },
        })
    }

    fn stats(&mut self, overview: bool) -> Result<Response> {
        let mut total = Stats {
            cluster: true,
            ..Default::default()
        };
        let mut slots = vec![0; self.nodes.len()];
        for &owner in &self.owners {
            slots[owner] += 1;
        }
        for ((node, replicas), slots) in self.nodes.iter_mut().zip(&mut self.replicas).zip(slots) {
            let Response::Stats(stats) = node.run(&Request::Stats, None, false)? else {
                unreachable!()
            };
            total.size += stats.size;
            total.clients += stats.clients;
            total.ops += stats.ops;
            let replicas = replicas
                .iter_mut()
                .map(|replica| ReplicaStats {
                    address: endpoint(replica),
                    stats: if overview {
                        replica_stats(replica).ok()
                    } else {
                        None
                    },
                })
                .collect();
            total.primaries.push(PrimaryStats {
                address: endpoint(node),
                slots,
                stats,
                replicas,
            });
        }
        if let Some(first) = total.primaries.first()
            && total
                .primaries
                .iter()
                .all(|p| p.stats.version == first.stats.version)
        {
            total.version.clone_from(&first.stats.version);
        }
        if total.has_info() {
            total.memory = format!("{:.2}M", total.memory_bytes() as f64 / 1048576.);
        }
        total.databases = vec![(0, total.size)];
        Ok(Response::Stats(total))
    }

    pub(super) fn run(
        &mut self,
        seed: &mut Node,
        req: &Request,
        expected: Option<&str>,
    ) -> Result<Response> {
        use Request::*;
        let mut index = match req {
            Stats | Overview => {
                let overview = matches!(req, Overview);
                if overview {
                    self.refresh(seed)?;
                }
                return match self.stats(overview) {
                    Ok(stats) => Ok(stats),
                    Err(err)
                        if err
                            .downcast_ref::<redis::RedisError>()
                            .is_some_and(|e| e.is_io_error()) =>
                    {
                        self.refresh(seed)?;
                        self.stats(overview)
                    }
                    Err(err) => Err(err),
                };
            }
            Scan { pattern, cursor } => {
                if *cursor == 0 {
                    self.refresh(seed)?
                }
                return self.scan(pattern, *cursor);
            }
            // Let Redis resolve command-specific key positions. Commands
            // without a key (e.g. INFO) run on a single primary.
            Console(_) => 0,
            Inspect { key, .. }
            | Write { key, .. }
            | Remove { key, .. }
            | Expire { key, .. }
            | Rename { key, .. }
            | Delete { key } => {
                let id = slot(&bytes(key)?);
                if let Rename { to, .. } = req {
                    ensure!(
                        id == slot(&bytes(to)?),
                        "Cluster renames require both keys in the same slot. Preserve the {{hash tag}}."
                    );
                }
                self.owners[id]
            }
        };
        let mut ask = false;
        for _ in 0..4 {
            let err = match self.nodes[index].run(req, expected, ask) {
                Ok(response) => return Ok(response),
                Err(err) => err,
            };
            let Some(redis_err) = err.downcast_ref::<redis::RedisError>() else {
                return Err(err);
            };
            let Some((target, id)) = redis_err.redirect_node() else {
                return Err(err);
            };
            ensure!(usize::from(id) < SLOTS, "Invalid Redis redirect slot");
            ask = redis_err.kind() == redis::ErrorKind::Ask;
            let (host, port) = target
                .rsplit_once(':')
                .context("Invalid Redis redirect address")?;
            let host = host.trim_matches(['[', ']']);
            let host = if host.is_empty() {
                address(&self.nodes[index].client).0
            } else {
                host
            }
            .to_owned();
            let port = port.parse::<u16>()?;
            // Only contact endpoints verified via topology, never forward
            // credentials to an arbitrary host in an error reply.
            let locate = |n: &Node| address(&n.client) == (host.as_str(), port);
            index = if let Some(idx) = self.nodes.iter().position(locate) {
                idx
            } else {
                self.refresh(seed)?;
                if let Some(idx) = self.nodes.iter().position(locate) {
                    idx
                } else {
                    // A newly added primary may be importing its very first
                    // slot. It appears in NODES before it appears in SLOTS.
                    let mut conn = open(&seed.client)?;
                    let members: String = cmd("CLUSTER").arg("NODES").query(&mut conn)?;
                    let known = members
                        .lines()
                        .filter_map(|line| line.split_ascii_whitespace().nth(1))
                        .any(|entry| {
                            let Some((endpoint, rest)) = entry.split_once('@') else {
                                return false;
                            };
                            let Some((ip, advertised)) = endpoint.rsplit_once(':') else {
                                return false;
                            };
                            advertised.parse::<u16>() == Ok(port)
                                && (ip.trim_matches(['[', ']']) == host
                                    || rest.split(',').nth(1) == Some(host.as_str()))
                        });
                    ensure!(known, "Redirect target missing from cluster topology");
                    return cluster_node(&seed.client, &host, port)?.run(req, expected, ask);
                }
            };
            if !ask {
                self.owners[usize::from(id)] = index;
            }
        }
        bail!("Too many Redis Cluster redirects. Refresh the key list.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Request::*;

    #[test]
    fn slot_ranges_group_replicas_once_and_keep_them_out_of_routing() -> Result<()> {
        let client = Client::open("redis://127.0.0.1:7000")?;
        let node = |port| {
            Value::Array(vec![
                Value::BulkString(b"127.0.0.1".to_vec()),
                Value::Int(port),
            ])
        };
        let cluster = Cluster::from_slots(
            &client,
            vec![
                vec![
                    Value::Int(0),
                    Value::Int(999),
                    node(7000),
                    node(7003),
                    node(7004),
                ],
                vec![Value::Int(1000), Value::Int(1999), node(7001)],
                vec![
                    Value::Int(2000),
                    Value::Int(16383),
                    node(7000),
                    node(7004),
                    node(7003),
                ],
            ],
        )?;
        assert_eq!(cluster.nodes.len(), 2);
        assert_eq!(
            cluster.replicas[0].iter().map(endpoint).collect::<Vec<_>>(),
            ["127.0.0.1:7003", "127.0.0.1:7004"]
        );
        assert!(cluster.replicas[1].is_empty());
        assert_eq!(cluster.owners[999], 0);
        assert_eq!(cluster.owners[1000], 1);
        assert_eq!(cluster.owners[2000], 0);
        Ok(())
    }

    #[test]
    #[ignore = "requires REDWOOD_CLUSTER_READ_URL and a cluster with test keys on each primary"]
    fn browse_cluster_read_only() -> Result<()> {
        let url = std::env::var("REDWOOD_CLUSTER_READ_URL")?;
        let mut db = Backend::connect(&url, 0)?;
        ensure!(db.is_cluster(), "Expected a cluster");
        let Response::Stats(stats) = db.run(Overview)? else {
            unreachable!()
        };
        assert!(stats.info.is_empty());
        assert_eq!(
            stats.primaries.len(),
            db.cluster.as_ref().unwrap().nodes.len()
        );
        assert_eq!(
            stats.primaries.iter().map(|p| p.slots).sum::<usize>(),
            SLOTS
        );
        assert_eq!(
            stats.primaries.iter().map(|p| p.stats.size).sum::<u64>(),
            stats.size
        );
        let mut cursor = 0;
        let mut keys = std::collections::HashSet::new();
        let mut visited = std::collections::HashSet::new();
        loop {
            let Response::Scan {
                keys: page,
                cursor: next,
            } = db.run(Scan {
                pattern: "demo:*".into(),
                cursor,
            })?
            else {
                unreachable!()
            };
            for k in page {
                let owner = db.cluster.as_ref().unwrap().owners[slot(k.name.as_bytes())];
                if visited.insert(owner) {
                    let Response::Detail(d) = db.run(Inspect {
                        key: k.name.clone(),
                        cursor: String::new(),
                    })?
                    else {
                        unreachable!()
                    };
                    assert_eq!(d.key, k.name);
                }
                keys.insert(k.name);
            }
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        assert_eq!(visited.len(), db.cluster.as_ref().unwrap().nodes.len());
        println!(
            "{} primary nodes, {} demo keys, {} total keys",
            visited.len(),
            keys.len(),
            stats.size
        );
        Ok(())
    }
    #[test]
    fn redis_hash_tags() {
        assert_eq!(slot(b"123456789"), 0x31c3);
        assert_eq!(slot(b"foo{bar}{baz}"), slot(b"bar"));
        assert_eq!(slot(b"foo{{bar}}"), slot(b"{bar"));
        assert_ne!(slot(b"foo{}{bar}"), slot(b"bar"));
        assert_eq!(slot(b"{\xff}\x00"), slot(b"\xff"));
    }

    #[test]
    #[ignore = "requires REDWOOD_CLUSTER_TEST_URL pointing to a disposable local 3-primary cluster"]
    fn cluster_roundtrip() -> Result<()> {
        let url = std::env::var("REDWOOD_CLUSTER_TEST_URL")?;
        ensure!(
            url::Url::parse(&url)?.host_str() == Some("127.0.0.1"),
            "Use a disposable local cluster"
        );
        let mut db = Backend::connect(&url, 0)?;
        assert!(db.is_cluster());
        assert!(db.select(1, false).is_err());
        assert!(Backend::connect_tunnel(&url, 0).is_err());
        let cluster = db.cluster.as_ref().unwrap();
        assert_eq!(cluster.nodes.len(), 3);
        ensure!(
            cluster
                .nodes
                .iter()
                .all(|n| address(&n.client).0 == "127.0.0.1"),
            "Use loopback primaries only"
        );
        let prefix = format!("redwood-test-{}:", std::process::id());
        let names: Vec<_> = (0..3)
            .map(|i| {
                (0..SLOTS)
                    .map(|n| format!("{prefix}{{{n}}}"))
                    .find(|k| cluster.owners[slot(k.as_bytes())] == i)
                    .unwrap()
            })
            .collect();
        let Response::Stats(before) = db.run(Stats)? else {
            unreachable!()
        };
        for key in &names {
            db.run(Write {
                key: key.clone(),
                kind: "string".into(),
                value: "item".into(),
                field: String::new(),
                create: true,
            })?;
            let Response::Output(out) = db.run(Console(format!("GET {key}")))? else {
                unreachable!()
            };
            assert_eq!(out, "item");
            db.run(Expire {
                key: key.clone(),
                seconds: 120,
            })?;
        }
        let Response::Stats(after) = db.run(Stats)? else {
            unreachable!()
        };
        assert!(after.cluster);
        assert_eq!(after.size, before.size + 3);
        assert_eq!(after.databases, vec![(0, after.size)]);
        let id = slot(names[2].as_bytes());
        db.cluster.as_mut().unwrap().owners[id] = 0;
        let Response::Detail(d) = db.run(Inspect {
            key: names[2].clone(),
            cursor: String::new(),
        })?
        else {
            unreachable!()
        };
        assert_eq!(d.rows[0].1, "item");
        assert_eq!(db.cluster.as_ref().unwrap().owners[id], 2);
        assert!(
            db.run(Rename {
                key: names[0].clone(),
                to: names[1].clone()
            })
            .is_err()
        );
        let mut set = cmd("MSET");
        let mut cleanup = cmd("UNLINK");
        for i in 0..400 {
            let key = format!("{}:{i}", names[0]);
            set.arg(&key).arg(i);
            cleanup.arg(key);
        }
        set.query::<()>(db.cluster.as_mut().unwrap().nodes[0].connection()?)?;
        let mut cursor = 0;
        let mut found = std::collections::BTreeSet::new();
        for _ in 0..10 {
            let Response::Scan { keys, cursor: next } = db.run(Scan {
                pattern: format!("{prefix}*"),
                cursor,
            })?
            else {
                unreachable!()
            };
            found.extend(keys.into_iter().map(|k| k.name));
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        assert_eq!(cursor, 0);
        assert_eq!(found.len(), 403);
        cleanup.query::<()>(db.cluster.as_mut().unwrap().nodes[0].connection()?)?;
        for key in names {
            db.run(Delete { key })?;
        }
        Ok(())
    }
}
