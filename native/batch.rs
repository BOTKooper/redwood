use super::*;
use crate::bulk::Action;

impl Backend {
    // One command per key. A cross-slot group must never become one multi-key
    // command. Keep each primary's result and never replay uncertain writes.
    pub fn batch(
        &mut self,
        keys: &[String],
        action: Action,
    ) -> Result<Vec<std::result::Result<bool, String>>> {
        ensure!(!keys.is_empty() && keys.len() <= 128, "Invalid batch size");
        if let Action::Expire(seconds) = action {
            ensure!(seconds > 0 || seconds == -1, "Invalid expiry")
        }
        if self.is_cluster() {
            ensure!(
                keys.len() == 1,
                "Cluster batch must route one key at a time"
            );
            let key = keys[0].clone();
            let req = match action {
                Action::Delete => Request::Delete { key },
                Action::Expire(seconds) => Request::Expire { key, seconds },
            };
            self.run(req)?;
            return Ok(vec![Ok(true)]);
        }
        let mut pipe = redis::pipe();
        for key in keys {
            let raw = bytes(key)?;
            match action {
                Action::Delete => pipe.cmd("UNLINK").arg(raw),
                Action::Expire(-1) => pipe.cmd("PERSIST").arg(raw),
                Action::Expire(seconds) => pipe.cmd("EXPIRE").arg(raw).arg(seconds),
            };
        }
        let mut conn = match self.seed.conn.take() {
            Some(c) => c,
            None => open(&self.seed.client)?,
        };
        let results = pipeline_replies(&mut conn, &pipe)?;
        self.seed.conn = Some(conn);
        Ok(results
            .into_iter()
            .map(|value| {
                value
                    .extract_error()
                    .and_then(|v| redis::from_redis_value::<bool>(&v))
                    .map_err(|e| e.to_string())
            })
            .collect())
    }
}
