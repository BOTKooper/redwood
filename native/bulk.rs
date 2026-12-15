#[cfg(not(target_arch = "wasm32"))]
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};

#[derive(serde::Serialize, serde::Deserialize, Debug, Copy, Clone, PartialEq)]
pub enum Action {
    Delete,
    Expire(i64),
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub action: Action,
    pub total: usize,
    pub done: Vec<String>,
    pub error: Option<String>,
}
pub struct Progress {
    total: usize,
    processed: AtomicUsize,
    cancelled: AtomicBool,
}
impl Progress {
    pub fn new(total: usize) -> Arc<Self> {
        Arc::new(Self {
            total,
            processed: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
        })
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed)
    }
    pub fn processed(&self) -> usize {
        self.processed.load(Relaxed)
    }
    pub fn update(&self, count: usize) {
        self.processed.store(count, Relaxed)
    }
    pub fn description(&self) -> String {
        format!(
            "{} · {} of {} keys",
            if self.cancelled.load(Relaxed) {
                "Stopping"
            } else {
                "Applying changes"
            },
            self.processed(),
            self.total
        )
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub fn apply(db: &mut Backend, keys: Vec<String>, action: Action, progress: &Progress) -> Report {
    let mut report = Report {
        action,
        total: keys.len(),
        done: vec![],
        error: None,
    };
    let size = if db.is_cluster() { 1 } else { 128 };
    for group in keys.chunks(size) {
        if progress.cancelled.load(Relaxed) {
            report.error = Some("Stopped. Completed changes remain applied.".into());
            break;
        }
        match db.batch(group, action) {
            Ok(results) => {
                let mut failed = false;
                for (key, result) in group.iter().zip(results) {
                    match result {
                        Ok(true) => report.done.push(key.clone()),
                        Ok(false) => {
                            report.error.get_or_insert_with(|| {
                                "Some keys disappeared or were already persistent.".into()
                            });
                        }
                        Err(message) => {
                            failed = true;
                            report.error.get_or_insert(message);
                        }
                    }
                    progress.processed.fetch_add(1, Relaxed);
                }
                if failed {
                    break;
                }
            }
            Err(e) => {
                report.error = Some(format!(
                    "Stopped. Check the last batch before retrying. {e}"
                ));
                break;
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable local Redis"]
    fn batch_roundtrip() -> anyhow::Result<()> {
        let url = std::env::var("REDWOOD_TEST_URL")?;
        assert_eq!(url::Url::parse(&url)?.host_str(), Some("127.0.0.1"));
        let mut db = Backend::connect(&url, 0)?;
        let mut conn = redis::Client::open(url)?.get_connection()?;
        let keys: Vec<_> = (0..259)
            .map(|i| format!("redwood:batch:{}:{i}", std::process::id()))
            .collect();
        let mut p = redis::pipe();
        for k in &keys {
            p.cmd("SET").arg(k).arg("value").arg("EX").arg(180).ignore();
        }
        p.query::<()>(&mut conn)?;
        let stopped = Progress::new(keys.len());
        stopped.cancel();
        assert!(
            apply(&mut db, keys.clone(), Action::Delete, &stopped)
                .done
                .is_empty()
        );
        for seconds in [-1, 3600] {
            let report = apply(
                &mut db,
                keys.clone(),
                Action::Expire(seconds),
                &Progress::new(keys.len()),
            );
            assert_eq!(report.done, keys, "{:?}", report.error);
            let ttl: i64 = redis::cmd("TTL").arg(&keys[258]).query(&mut conn)?;
            assert!((seconds - 1..=seconds).contains(&ttl));
        }
        redis::cmd("DEL").arg(&keys[1]).query::<()>(&mut conn)?;
        let report = apply(
            &mut db,
            keys.clone(),
            Action::Delete,
            &Progress::new(keys.len()),
        );
        assert!(report.error.is_some());
        assert_eq!(report.done.len(), keys.len() - 1);
        assert_eq!(redis::cmd("EXISTS").arg(&keys).query::<u64>(&mut conn)?, 0);
        Ok(())
    }
}
