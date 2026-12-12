use anyhow::{Context, Result, bail, ensure};
use redis::{Connection, cmd};
mod cluster;

#[derive(Clone, Debug)]
pub enum Request {
    Stats,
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
#[derive(Clone, Debug)]
pub enum Response {
    Stats(Stats),
    Scan { keys: Vec<Key>, cursor: u64 },
    Detail(Detail),
    Changed(Option<String>),
    Output(String),
}
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub cluster: bool,
    pub size: u64,
    pub version: String,
    pub memory: String,
    pub clients: u64,
    pub ops: u64,
    pub info: String,
    pub databases: Vec<(i64, u64)>,
}
#[derive(Clone, Debug, Default)]
pub struct Key {
    pub name: String,
    pub kind: String,
    pub ttl: Option<i64>,
    pub memory: Option<u64>,
}
#[derive(Clone, Debug, Default)]
pub struct Detail {
    pub memory: Option<u64>,
    pub key: String,
    pub kind: String,
    pub ttl: i64,
    pub len: u64,
    pub rows: Vec<(String, String)>,
    pub next: Option<String>,
}

use redis::{Client, IntoConnectionInfo, Value};
use std::fmt::Write as _;
use std::time::Duration;

const PAGE: u64 = 100;

type Bytes = Vec<u8>;

// Text remains ordinary text in the editor. Reserve two prefixes so binary
// names, values, fields and literal "hex:..." strings all round-trip.
fn display(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s)
            if !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) =>
        {
            if s.starts_with("hex:") || s.starts_with("text:") {
                format!("text:{s}")
            } else {
                s.to_owned()
            }
        }
        _ => {
            let mut out = String::with_capacity(bytes.len() * 2 + 4);
            out.push_str("hex:");
            const DIGITS: &[u8] = b"0123456789abcdef";
            for &byte in bytes {
                out.push(DIGITS[usize::from(byte >> 4)] as char);
                out.push(DIGITS[usize::from(byte & 15)] as char);
            }
            out
        }
    }
}

pub fn bytes(s: &str) -> Result<Bytes> {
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

pub struct Backend {
    seed: Node,
    cluster: Option<cluster::Cluster>,
}

struct Node {
    client: Client,
    conn: Option<Connection>,
}

fn open(client: &Client) -> Result<Connection> {
    let timeout = Some(Duration::from_secs(8));
    let con = client.get_connection_with_timeout(Duration::from_secs(5))?;
    con.set_read_timeout(timeout)?;
    con.set_write_timeout(timeout)?;
    Ok(con)
}

impl Backend {
    pub fn connect(url: &str, db: i64) -> Result<Self> {
        Self::connect_inner(url, db, false)
    }

    pub fn connect_tunnel(url: &str, db: i64) -> Result<Self> {
        Self::connect_inner(url, db, true)
    }

    pub fn is_cluster(&self) -> bool {
        self.cluster.is_some()
    }

    fn connect_inner(url: &str, db: i64, tunnel: bool) -> Result<Self> {
        ensure!(db >= 0, "Database index must be non-negative");
        let mut settings = url.into_connection_info()?;
        settings.redis.db = db;
        let client = Client::open(settings)?;
        let mut conn = open(&client)?;
        cmd("PING").query::<String>(&mut conn)?;
        let enabled = match cmd("INFO").arg("cluster").query::<String>(&mut conn) {
            Ok(info) => info.lines().any(|line| line == "cluster_enabled:1"),
            Err(e) if e.is_io_error() || e.kind() == redis::ErrorKind::ParseError => {
                return Err(e.into());
            }
            Err(_) => false, // A managed standalone instance may deny INFO.
        };
        let cluster = if enabled {
            ensure!(
                !tunnel,
                "Redis Cluster needs direct access to every primary. A single SSH tunnel cannot forward cluster traffic."
            );
            ensure!(db == 0, "Redis Cluster supports only db0");
            Some(cluster::Cluster::discover(&client, &mut conn)?)
        } else {
            None
        };
        Ok(Self {
            seed: Node {
                client,
                conn: Some(conn),
            },
            cluster,
        })
    }

    pub fn select(&mut self, db: i64, cached: bool) -> Result<Option<(Vec<Key>, u64)>> {
        ensure!(!self.is_cluster(), "Redis Cluster supports only db0");
        self.seed.select(db, cached)
    }

    pub fn run(&mut self, req: Request) -> Result<Response> {
        self.run_checked(req, None)
    }

    pub fn run_checked(&mut self, req: Request, expected: Option<String>) -> Result<Response> {
        match &mut self.cluster {
            Some(cluster) => cluster.run(&mut self.seed, &req, expected.as_deref()),
            None => self.seed.run(&req, expected.as_deref(), false),
        }
    }
}

impl Node {
    fn connection(&mut self) -> Result<&mut Connection> {
        Ok(match &mut self.conn {
            Some(c) => c,
            slot @ None => slot.insert(open(&self.client)?),
        })
    }

    // Change the socket and the reconnect/console settings together. On any failure
    // discard the socket so the next request always uses the last committed DB.
    pub fn select(&mut self, db: i64, cached: bool) -> Result<Option<(Vec<Key>, u64)>> {
        let mut settings = self.client.get_connection_info().clone();
        settings.redis.db = db;
        let client = Client::open(settings)?;
        let mut conn = match self.conn.take() {
            Some(mut c) => match cmd("SELECT").arg(db).query::<()>(&mut c) {
                Ok(()) => c,
                Err(e) if e.is_connection_dropped() => open(&client)?,
                Err(e) => return Err(e.into()),
            },
            None => open(&client)?,
        };
        let page = if cached {
            None
        } else {
            let Response::Scan { keys, cursor } = scan(&mut conn, "", 0)? else {
                unreachable!()
            };
            Some((keys, cursor))
        };
        self.client = client;
        self.conn = Some(conn);
        Ok(page)
    }

    fn run(&mut self, req: &Request, expected: Option<&str>, ask: bool) -> Result<Response> {
        // A server can close an idle socket while the UI is in the background.
        // Retry only browser reads after a dropped socket. A timeout on a write
        // or an arbitrary console command is ambiguous and must never replay.
        let mut retry = matches!(
            req,
            Request::Stats | Request::Inspect { .. } | Request::Scan { .. }
        );
        loop {
            let result = self.execute(req, expected, ask);
            if let Err(error) = &result
                && let Some(e) = error.downcast_ref::<redis::RedisError>()
                && (e.is_io_error() || e.kind() == redis::ErrorKind::ParseError)
            {
                self.conn = None;
                if e.is_connection_dropped() && retry {
                    retry = false;
                    continue;
                }
            }
            return result;
        }
    }

    fn execute(&mut self, req: &Request, expected: Option<&str>, ask: bool) -> Result<Response> {
        use Request::*;
        let client = self.client.clone();
        let con = self.connection()?;
        match req {
            Stats => stats(con).map(Response::Stats),
            Scan { pattern, cursor } => scan(con, pattern, *cursor),
            Inspect { key, cursor } => inspect(con, key.clone(), cursor, ask).map(Response::Detail),
            Write {
                key,
                kind,
                field,
                value,
                create,
            } => {
                let args = write_args(kind, field, value)?;
                mutation(key, kind, *create, args, expected)?.query::<Value>(asking(con, ask)?)?;
                Ok(Response::Changed(Some(key.clone())))
            }
            Remove { key, kind, field } => {
                let name = bytes(key)?;
                let action = match kind.as_str() {
                    "hash" => "HDEL",
                    "set" => "SREM",
                    "zset" => "ZREM",
                    "stream" => "XDEL",
                    "list" => {
                        field.parse::<u64>().context("Expected a list index")?;
                        "REMOVE_INDEX"
                    }
                    _ => bail!("Cannot remove a row from {kind}"),
                };
                let op = if kind == "list"
                    || (expected.is_some() && matches!(kind.as_str(), "hash" | "zset"))
                {
                    mutation(
                        key,
                        kind,
                        false,
                        vec![action.as_bytes().to_vec(), bytes(field)?],
                        expected,
                    )?
                } else {
                    let mut op = cmd(action);
                    op.arg(&name).arg(bytes(field)?);
                    op
                };
                // Removing the final entry also deletes most collection keys.
                let mut pipe = redis::pipe();
                pipe.add_command(op).cmd("EXISTS").arg(name);
                let mut replies = key_pipeline(con, &pipe, ask)?.into_iter();
                let removed =
                    redis::from_redis_value::<bool>(&replies.next().unwrap().extract_error()?)?;
                ensure!(removed, "Entry no longer exists");
                // Only an error on the mutation itself permits redirecting the
                // request. The key may migrate before the trailing EXISTS.
                let remains =
                    redis::from_redis_value::<bool>(&replies.next().unwrap()).unwrap_or(true);
                Ok(Response::Changed(remains.then(|| key.clone())))
            }
            Expire { key, seconds } => {
                ensure!(
                    *seconds == -1 || *seconds > 0,
                    "Use a positive TTL in seconds or -1 to persist"
                );
                let mut op = cmd(if *seconds == -1 { "PERSIST" } else { "EXPIRE" });
                op.arg(bytes(key)?);
                if *seconds > 0 {
                    op.arg(seconds);
                }
                ensure!(
                    op.query::<bool>(asking(con, ask)?)?,
                    "Key no longer exists or already has no expiration"
                );
                Ok(Response::Changed(Some(key.clone())))
            }
            Rename { key, to } => {
                ensure!(
                    cmd("RENAMENX")
                        .arg(bytes(key)?)
                        .arg(bytes(to)?)
                        .query::<bool>(asking(con, ask)?)?,
                    "Destination key already exists"
                );
                Ok(Response::Changed(Some(to.clone())))
            }
            Delete { key } => {
                ensure!(
                    cmd("UNLINK")
                        .arg(bytes(key)?)
                        .query::<bool>(asking(con, ask)?)?,
                    "Key no longer exists"
                );
                Ok(Response::Changed(None))
            }
            Console(line) => {
                // A command cannot change the active browser database, leave
                // the worker in MULTI, or poison it after a blocking timeout.
                let words = shell_words::split(line)?;
                let (name, args) = words.split_first().context("Enter a Redis command")?;
                let mut op = cmd(name);
                for arg in args {
                    op.arg(bytes(arg)?);
                }
                let result = op.query::<Value>(asking(&mut open(&client)?, ask)?)?;
                let mut output = String::new();
                render(&result, 0, &mut output);
                if output.len() > 262144 {
                    output.truncate(output.floor_char_boundary(262144));
                    output.push_str("\n… output truncated");
                }
                Ok(Response::Output(output))
            }
        }
    }
}

fn preview_bytes(value: &[u8]) -> &[u8] {
    match std::str::from_utf8(value) {
        Err(err) if err.error_len().is_none() => &value[..err.valid_up_to()],
        _ => value,
    }
}

fn render(value: &Value, depth: usize, out: &mut String) {
    if out.len() > 262144 {
        return;
    }
    match value {
        Value::Nil => out.push_str("(nil)"),
        Value::Okay => out.push_str("OK"),
        Value::Int(i) => out.push_str(&i.to_string()),
        Value::SimpleString(s) => out.push_str(s),
        Value::BulkString(s) => {
            if s.is_empty() {
                out.push_str("\"\"")
            } else {
                let room = 262144 - out.len();
                if s.len() > room {
                    out.push_str(&display(preview_bytes(&s[..room])));
                    out.push_str("\n… output truncated");
                } else {
                    out.push_str(&display(s))
                }
            }
        }
        Value::Array(values) | Value::Set(values) => {
            if values.is_empty() {
                out.push_str("(empty array)");
            }
            for (i, item) in values.iter().enumerate() {
                if out.len() > 262144 {
                    break;
                }
                if i > 0 {
                    out.push('\n');
                    out.push_str(&"  ".repeat(depth));
                }
                write!(out, "{}) ", i + 1).unwrap();
                render(item, depth + 1, out);
            }
        }
        v => write!(out, "{v:?}").unwrap(),
    }
}

fn stats(con: &mut Connection) -> Result<Stats> {
    // Hosted databases may grant key access without the INFO privilege.
    let mut replies = pipeline_replies(con, redis::pipe().cmd("DBSIZE").cmd("INFO"))?.into_iter();
    let size = redis::from_redis_value(&replies.next().unwrap().extract_error()?)?;
    let info = redis::from_redis_value::<String>(&replies.next().unwrap()).unwrap_or_default();
    let mut stats = Stats {
        size,
        ..Stats::default()
    };
    for line in info.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        match name {
            "redis_version" => stats.version = value.into(),
            "used_memory_human" => stats.memory = value.into(),
            "connected_clients" => stats.clients = value.parse().unwrap_or_default(),
            "instantaneous_ops_per_sec" => stats.ops = value.parse().unwrap_or_default(),
            _ => {
                if let Some(index) = name.strip_prefix("db").and_then(|s| s.parse().ok())
                    && let Some(n) = value
                        .strip_prefix("keys=")
                        .and_then(|s| s.split(',').next())
                        .and_then(|s| s.parse().ok())
                {
                    stats.databases.push((index, n));
                }
            }
        }
    }
    stats.info = info;
    Ok(stats)
}

fn scan(con: &mut Connection, pattern: &str, mut cursor: u64) -> Result<Response> {
    let pattern = if pattern.is_empty() {
        b"*".to_vec()
    } else {
        bytes(pattern)?
    };
    let mut names = vec![];
    // Sparse patterns can return many empty pages. Bound the work per click.
    for _ in 0..8 {
        let (next, batch): (u64, Vec<Bytes>) = cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(&pattern)
            .arg("COUNT")
            .arg(300)
            .query(con)?;
        cursor = next;
        names.extend(batch);
        if cursor == 0 || !names.is_empty() {
            break;
        }
    }
    names.sort_unstable();
    names.dedup();
    let mut keys = Vec::with_capacity(names.len());
    // SCAN COUNT is a hint. Bound the outstanding command count and preserve
    // individual ACL errors instead of failing an entire metadata pipeline.
    for batch in names.chunks(300) {
        let mut pipe = redis::pipe();
        for key in batch {
            pipe.cmd("TYPE")
                .arg(key)
                .cmd("TTL")
                .arg(key)
                .cmd("MEMORY")
                .arg("USAGE")
                .arg(key);
        }
        let replies = pipeline_replies(con, &pipe)?;
        for (name, [kind, ttl, memory]) in batch.iter().zip(replies.as_chunks::<3>().0) {
            let kind = match kind.clone().extract_error() {
                Ok(value) => redis::from_redis_value::<String>(&value)?,
                // A SCAN snapshot is weakly consistent. Treat a key migrated
                // out from under its metadata read like a vanished key.
                Err(e) if e.redirect_node().is_some() => continue,
                Err(e) => return Err(e.into()),
            };
            if kind == "none" || matches!(ttl, Value::Int(-2)) {
                continue;
            }
            keys.push(Key {
                name: display(name),
                kind,
                ttl: match ttl {
                    Value::Int(n) => Some(*n),
                    _ => None,
                },
                memory: match memory {
                    Value::Int(n) => u64::try_from(*n).ok(),
                    _ => None,
                },
            });
        }
    }
    Ok(Response::Scan { keys, cursor })
}

// Pipeline::query fails the whole result for one denied command and tries
// each outstanding read after a socket timeout. Preserve individual responses
// and fail fast on IO errors. Callers discard the socket on transport failure.
fn pipeline_replies(con: &mut Connection, pipe: &redis::Pipeline) -> Result<Vec<Value>> {
    con.send_packed_command(&pipe.get_packed_pipeline())?;
    let mut values = Vec::with_capacity(pipe.len());
    while values.len() < pipe.len() {
        let value = con.recv_response()?;
        if !matches!(value, Value::Push { .. }) {
            values.push(value);
        }
    }
    Ok(values)
}

// During a slot migration ASKING applies to exactly one command.
fn asking(con: &mut Connection, ask: bool) -> Result<&mut Connection> {
    if ask {
        cmd("ASKING").query::<()>(con)?;
    }
    Ok(con)
}

fn key_pipeline(con: &mut Connection, pipe: &redis::Pipeline, ask: bool) -> Result<Vec<Value>> {
    if !ask {
        return pipeline_replies(con, pipe);
    }
    let mut wrapped = redis::pipe();
    for op in pipe.cmd_iter() {
        wrapped.cmd("ASKING").add_command(op.clone());
    }
    let replies = pipeline_replies(con, &wrapped)?;
    let mut out = Vec::with_capacity(pipe.len());
    let mut replies = replies.into_iter();
    while let Some(ack) = replies.next() {
        ack.extract_error()?;
        out.push(replies.next().unwrap());
    }
    Ok(out)
}

fn inspect(con: &mut Connection, key: String, cursor: &str, ask: bool) -> Result<Detail> {
    let name = bytes(&key)?;
    let mut replies = key_pipeline(
        con,
        redis::pipe()
            .cmd("TYPE")
            .arg(&name)
            .cmd("TTL")
            .arg(&name)
            .cmd("MEMORY")
            .arg("USAGE")
            .arg(&name),
        ask,
    )?
    .into_iter();
    let kind = redis::from_redis_value::<String>(&replies.next().unwrap().extract_error()?)?;
    let ttl = match replies.next().unwrap() {
        Value::Int(-2) => bail!("Key expired or was deleted"),
        Value::Int(n) => n,
        _ => -3, // TTL unavailable, e.g. a restricted ACL.
    };
    let memory = match replies.next() {
        Some(Value::Int(n)) => u64::try_from(n).ok(),
        _ => None,
    };
    let length = match kind.as_str() {
        "string" => {
            // One GET is an internally consistent snapshot, including empty
            // values. Avoid duplicating a potentially very large UTF-8 string.
            let value = cmd("GET")
                .arg(&name)
                .query::<Option<Bytes>>(asking(con, ask)?)?
                .context("Key expired or was deleted")?;
            let len = value.len() as u64;
            let shown = match String::from_utf8(value) {
                Ok(s)
                    if !s.starts_with("text:")
                        && !s.starts_with("hex:")
                        && !s
                            .chars()
                            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')) =>
                {
                    s
                }
                Ok(s) => display(s.as_bytes()),
                Err(e) => display(e.as_bytes()),
            };
            return Ok(Detail {
                key,
                kind,
                ttl,
                len,
                memory,
                rows: vec![(String::new(), shown)],
                next: None,
            });
        }
        "list" => "LLEN",
        "set" => "SCARD",
        "zset" => "ZCARD",
        "hash" => "HLEN",
        "stream" => "XLEN",
        "none" => bail!("Key expired or was deleted"),
        _ => bail!("Unsupported Redis type: {kind}"),
    };
    let len = cmd(length).arg(&name).query::<u64>(asking(con, ask)?)?;
    let mut next = None;
    let offset = if cursor.is_empty() || kind == "stream" {
        0
    } else {
        cursor.parse::<u64>()?
    };
    let con = asking(con, ask)?;
    let rows = match kind.as_str() {
        "hash" | "set" => {
            let mut op = cmd(if kind == "hash" { "HSCAN" } else { "SSCAN" });
            op.arg(&name).arg(offset).arg("COUNT").arg(PAGE);
            let (after, data): (u64, Vec<Bytes>) = op.query(con)?;
            if after != 0 {
                next = Some(after.to_string());
            }
            if kind == "hash" {
                data.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| (display(&p[0]), display(&p[1])))
                    .collect()
            } else {
                data.iter()
                    .map(|member| (display(member), String::new()))
                    .collect()
            }
        }
        "list" | "zset" => {
            let end = offset.saturating_add(PAGE);
            if end < len {
                next = Some(end.to_string());
            }
            if kind == "list" {
                let values = cmd("LRANGE")
                    .arg(&name)
                    .arg(offset)
                    .arg(end - 1)
                    .query::<Vec<Bytes>>(con)?;
                values
                    .iter()
                    .enumerate()
                    .map(|(i, item)| ((offset + i as u64).to_string(), display(item)))
                    .collect()
            } else {
                let members = cmd("ZRANGE")
                    .arg(&name)
                    .arg(offset)
                    .arg(end - 1)
                    .arg("WITHSCORES")
                    .query::<Vec<(Bytes, String)>>(con)?;
                members
                    .into_iter()
                    .map(|(member, score)| (display(&member), score))
                    .collect()
            }
        }
        "stream" => {
            // Include the first ID of the following page as a look-ahead.
            // Retain duplicate field names and field order when rendering.
            let start = if cursor.is_empty() { "-" } else { cursor };
            let mut entries = cmd("XRANGE")
                .arg(&name)
                .arg(start)
                .arg("+")
                .arg("COUNT")
                .arg(PAGE + 1)
                .query::<Vec<(String, Vec<Bytes>)>>(con)?;
            if entries.len() > PAGE as usize {
                next = entries.pop().map(|entry| entry.0);
            }
            entries
                .into_iter()
                .map(|(id, fields)| {
                    let pairs: Vec<_> = fields
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|p| (display(&p[0]), display(&p[1])))
                        .collect();
                    Ok((id, serde_json::to_string(&pairs)?))
                })
                .collect::<Result<_>>()?
        }
        _ => unreachable!(),
    };
    Ok(Detail {
        memory,
        key,
        kind,
        ttl,
        len,
        rows,
        next,
    })
}

// Compare and mutate in one server turn. A stale editor must not overwrite
// another client or silently mutate the next item after a list shift.
fn mutation(
    key: &str,
    kind: &str,
    create: bool,
    args: Vec<Bytes>,
    expected: Option<&str>,
) -> Result<redis::Cmd> {
    let mut op = cmd("EVAL");
    op.arg(MUTATE)
        .arg(1)
        .arg(bytes(key)?)
        .arg(kind)
        .arg(u8::from(create))
        .arg(u8::from(expected.is_some()))
        .arg(bytes(expected.unwrap_or_default())?)
        .arg(args);
    Ok(op)
}

const MUTATE: &str = r#"
local k, kind, action, field = KEYS[1], ARGV[1], ARGV[5], ARGV[6]
local current = redis.call('TYPE', k).ok
if ARGV[2] == '1' then
    if current ~= 'none' then return redis.error_reply('ERR Key already exists') end
elseif current ~= kind then
    return redis.error_reply('ERR Key expired or changed type')
elseif ARGV[3] == '1' then
    local actual
    if kind == 'string' then
        if redis.call('STRLEN', k) == #ARGV[4] then actual = redis.call('GET', k) end
    elseif kind == 'hash' then actual = redis.call('HGET', k, field)
    elseif kind == 'list' then actual = redis.call('LINDEX', k, field)
    elseif kind == 'zset' then actual = redis.call('ZSCORE', k, ARGV[7] or field)
    end
    if actual ~= ARGV[4] then
        return redis.error_reply('ERR Value changed since it was opened. Copy your draft and reload the key.')
    end
end
if action == 'REMOVE_INDEX' then
    local marker = string.char(0) .. redis.sha1hex(k .. field)
    if redis.call('LPOS', k, marker) then return redis.error_reply('ERR List marker collision') end
    if redis.acl_check_cmd and not redis.acl_check_cmd('LREM', k, 1, marker) then
        return redis.error_reply('ERR LREM permission required')
    end
    redis.call('LSET', k, field, marker)
    return redis.call('LREM', k, 1, marker)
end
return redis.call(action, k, unpack(ARGV, 6))
"#;

fn write_args(kind: &str, field: &str, value: &str) -> Result<Vec<Bytes>> {
    Ok(match kind {
        "string" => vec![b"SET".to_vec(), bytes(value)?, b"KEEPTTL".to_vec()],
        "hash" => vec![b"HSET".to_vec(), bytes(field)?, bytes(value)?],
        "set" => vec![b"SADD".to_vec(), bytes(field)?],
        "zset" => vec![b"ZADD".to_vec(), value.as_bytes().to_vec(), bytes(field)?],
        "list" if field.is_empty() => vec![b"RPUSH".to_vec(), bytes(value)?],
        "list" => vec![
            b"LSET".to_vec(),
            field.parse::<u64>()?.to_string().into_bytes(),
            bytes(value)?,
        ],
        "stream" => vec![
            b"XADD".to_vec(),
            b"*".to_vec(),
            bytes(field)?,
            bytes(value)?,
        ],
        _ => bail!("Unsupported type: {kind}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Request::*;

    #[test]
    fn editor_encoding_is_reversible() {
        for input in [
            &b"hello"[..],
            b"hex:ab",
            b"text:abc",
            b"\x00xyz",
            b"abc\xff",
            b"",
            b"\n\\",
        ] {
            assert_eq!(bytes(&display(input)).unwrap(), input);
        }
        assert!(bytes("hex:0").is_err());
        assert!(bytes("hex:zz").is_err());
    }

    fn scan_matches(db: &mut Backend, prefix: &str) -> Result<Vec<Key>> {
        let mut cursor = 0;
        let mut found = std::collections::BTreeMap::new();
        loop {
            let Response::Scan { keys, cursor: next } = db.run(Scan {
                pattern: format!("{prefix}*"),
                cursor,
            })?
            else {
                unreachable!()
            };
            for k in keys {
                found.insert(k.name.clone(), k);
            }
            cursor = next;
            if cursor == 0 {
                return Ok(found.into_values().collect());
            }
        }
    }

    fn detail(db: &mut Backend, key: &str, cursor: &str) -> Result<Detail> {
        let Response::Detail(d) = db.run(Inspect {
            key: key.into(),
            cursor: cursor.into(),
        })?
        else {
            unreachable!()
        };
        Ok(d)
    }

    #[test]
    fn text_preview_respects_characters() {
        let data = "文·".as_bytes();
        assert_eq!(preview_bytes(&data[..4]), "文".as_bytes());
        assert_eq!(preview_bytes(&[0xff, 0]), &[0xff, 0]);
        assert!(bytes("hex:+1").is_err());
    }

    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable local Redis"]
    fn concurrent_roundtrip() -> Result<()> {
        let url = std::env::var("REDWOOD_TEST_URL")?;
        ensure!(
            url::Url::parse(&url)?.host_str() == Some("127.0.0.1"),
            "Use a disposable local Redis"
        );
        let mut db = Backend::connect(&url, 0)?;
        let mut other = Backend::connect(&url, 0)?;
        let prefix = format!("redwood-conflict-{}:", std::process::id());
        for (kind, field, first, second) in [
            ("hash", "hex:ff", "hex:00", "hex:01"),
            ("string", "", "", "other"),
            ("list", "0", "apple", "berry"),
            ("zset", "a", "1.5", "2.5"),
        ] {
            let key = format!("{prefix}{kind}");
            let write = |value: &str, create: bool| Write {
                key: key.clone(),
                kind: kind.into(),
                field: if create && kind == "list" {
                    String::new()
                } else {
                    field.into()
                },
                value: value.into(),
                create,
            };
            let remove = || Remove {
                key: key.clone(),
                kind: kind.into(),
                field: field.into(),
            };
            db.run(write(first, true))?;
            other.run(write(second, false))?;
            let err = db
                .run_checked(write(first, false), Some(first.into()))
                .unwrap_err();
            assert!(err.to_string().contains("Value changed"), "{err}");
            if kind != "string" {
                assert!(db.run_checked(remove(), Some(first.into())).is_err());
            }
            assert_eq!(detail(&mut db, &key, "")?.rows[0].1, second);
            db.run_checked(write(first, false), Some(second.into()))?;
            if kind == "string" {
                db.run(Delete { key })?;
            } else {
                db.run_checked(remove(), Some(first.into()))?;
                assert!(detail(&mut db, &key, "").is_err());
            }
        }
        let key = format!("{prefix}big");
        const BIG: usize = 4 * 1024 * 1024;
        let mut con = open(&db.seed.client)?;
        cmd("SETRANGE")
            .arg(&key)
            .arg(BIG)
            .arg("x")
            .query::<u64>(&mut con)?;
        let item = detail(&mut db, &key, "")?;
        assert_eq!(item.len, BIG as u64 + 1);
        assert_eq!(item.rows[0].1.len(), 4 + (BIG + 1) * 2);
        assert!(item.rows[0].1.ends_with("78"));
        let keys = scan_matches(&mut db, &prefix)?;
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].ttl, Some(-1));
        assert!(keys[0].memory.is_some_and(|size| size > BIG as u64));
        db.select(1, false)?;
        assert!(detail(&mut db, &key, "").is_err());
        assert!(db.select(i64::MAX, false).is_err());
        assert!(detail(&mut db, &key, "").is_err());
        let id = cmd("CLIENT")
            .arg("ID")
            .query::<u64>(db.seed.conn.as_mut().unwrap())?;
        cmd("CLIENT")
            .arg("KILL")
            .arg("ID")
            .arg(id)
            .query::<u64>(&mut con)?;
        let Response::Stats(_) = db.run(Stats)? else {
            unreachable!()
        };
        assert!(detail(&mut db, &key, "").is_err());
        db.select(0, true)?;
        db.run(Delete { key })?;
        Ok(())
    }

    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable Redis"]
    fn redis_roundtrip() -> Result<()> {
        let url = std::env::var("REDWOOD_TEST_URL")?;
        ensure!(
            url::Url::parse(&url)?.host_str() == Some("127.0.0.1"),
            "Use a disposable local Redis"
        );
        let mut db = Backend::connect(&url, 0)?;
        let prefix = format!("redwood-test-{}:", std::process::id());
        let write = |kind: &str, field: &str, value: &str, create: bool| Write {
            key: format!("{prefix}{kind}"),
            kind: kind.into(),
            field: field.into(),
            value: value.into(),
            create,
        };
        let Response::Stats(stats) = db.run(Stats)? else {
            unreachable!()
        };
        assert!(!stats.version.is_empty());
        for (kind, field, value) in [
            ("hash", "hex:00", "hex:ff"),
            ("set", "hex:00", ""),
            ("zset", "a", "42"),
            ("list", "", "x"),
            ("stream", "name", "foo"),
            ("string", "", "hex:ff"),
        ] {
            let key = format!("{prefix}{kind}");
            db.run(write(kind, field, value, true))?;
            assert!(db.run(write(kind, field, value, true)).is_err());
            let got = detail(&mut db, &key, "")?;
            assert_eq!(got.kind, kind);
            assert_eq!(got.len, 1);
            assert_eq!(got.rows.len(), 1);
            match kind {
                "stream" => assert_eq!(got.rows[0].1, r#"[["name","foo"]]"#),
                "list" => assert_eq!(got.rows[0], ("0".into(), "x".into())),
                _ => assert_eq!(got.rows[0], (field.into(), value.into())),
            }
            db.run(Expire {
                key: key.clone(),
                seconds: 120,
            })?;
            db.run(write(kind, field, value, false))?;
            assert!(detail(&mut db, &key, "")?.ttl > 0);
            db.run(Expire {
                key: key.clone(),
                seconds: -1,
            })?;
            if kind != "string" {
                db.run(Remove {
                    key: key.clone(),
                    kind: kind.into(),
                    field: got.rows[0].0.clone(),
                })?;
            }
            if matches!(kind, "list" | "stream" | "string") {
                if kind != "string" {
                    for _ in 0..PAGE {
                        db.run(write(kind, field, value, false))?;
                    }
                    let first = detail(&mut db, &key, "")?;
                    let second = detail(&mut db, &key, first.next.as_deref().unwrap())?;
                    assert_eq!(first.rows.len(), PAGE as usize);
                    assert_eq!(second.rows.len(), 1);
                    assert!(second.next.is_none());
                }
                let to = format!("{key}-renamed");
                db.run(Rename {
                    key,
                    to: to.clone(),
                })?;
                let keys = scan_matches(&mut db, &prefix)?;
                assert!(keys.iter().any(|k| k.name == to && k.kind == kind));
                db.run(Delete { key: to })?;
            }
        }
        let Response::Output(output) = db.run(Console("ECHO 'two words'".into()))? else {
            unreachable!()
        };
        assert_eq!(output, "two words");
        Ok(())
    }
}

#[path = "batch.rs"]
mod batch;
