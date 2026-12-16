use super::*;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name=redwoodOpen)]
    fn open(reply: &Closure<dyn Fn(String)>) -> u32;
    #[wasm_bindgen(js_name=redwoodSend)]
    fn send(id: u32, data: &str) -> bool;
    #[wasm_bindgen(js_name=redwoodClose)]
    fn close(id: u32);
    #[wasm_bindgen(js_name=redwoodDownload)]
    pub fn download(name: &str, data: &[u8]);
}
pub struct Worker {
    pub(super) wake: rune::Waker,
    pub(super) jobs: Socket,
    pub(super) replies: Receiver<Result<Event, String>>,
    _callback: Closure<dyn Fn(String)>,
}
pub(super) struct Socket(u32);
impl Drop for Socket {
    fn drop(&mut self) {
        close(self.0)
    }
}
impl Socket {
    pub(super) fn send(&self, job: Job) -> Result<(), ()> {
        let cmd = match job {
            Job::Connect { url, .. } => Command::Connect(
                url::Url::parse(&url)
                    .map_err(|_| ())?
                    .host_str()
                    .and_then(|v| v.strip_prefix("profile-"))
                    .and_then(|v| v.parse().ok())
                    .ok_or(())?,
            ),
            Job::Select(db, cached) => Command::Select(db, cached),
            Job::Run(req, expected) => Command::Run(req, expected),
            Job::Batch(keys, action, _) => Command::Batch(keys, action),
            Job::Disconnect => Command::Disconnect,
            Job::Export(..) => return Err(()),
        };
        send(self.0, &serde_json::to_string(&cmd).map_err(|_| ())?)
            .then_some(())
            .ok_or(())
    }
}
impl Worker {
    pub fn cancel(&self) {
        send(
            self.jobs.0,
            &serde_json::to_string(&Command::Cancel).unwrap(),
        );
    }
    pub fn spawn(wake: rune::Waker) -> Self {
        let (tx, replies) = mpsc::channel();
        let notify = wake.clone();
        let callback = Closure::new(move |data: String| {
            let response = serde_json::from_str(&data)
                .unwrap_or_else(|_| Err("Invalid response from Redwood server".into()));
            let _ = tx.send(response);
            notify();
        });
        Self {
            wake,
            jobs: Socket(open(&callback)),
            replies,
            _callback: callback,
        }
    }
}
