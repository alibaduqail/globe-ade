use super::{
    Access, Endpoint, HANDSHAKE, Link, Options, Pairing, Publication, UNAVAILABLE,
    acquire_configured, token_digest,
};
use std::{
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

/// Only the window holds the bearer. The monitor waits for the host to close
/// the listener, even if the window has already dropped its handle.
pub struct WindowShare {
    port: u16,
    origin: String,
    token: String,
    control: Arc<Control>,
}

struct Control {
    stream: UnixStream,
    active: AtomicBool,
    pending: Mutex<Option<mpsc::SyncSender<Link>>>,
}

impl WindowShare {
    /// Call on a background worker. Only an already loaded project can be
    /// shared. On success, `ended` runs once on the monitor thread.
    pub fn start(
        data: &Path,
        build: &str,
        project_id: &str,
        access: Access,
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_on(
            data,
            build,
            project_id,
            access,
            &Publication::Direct(Endpoint::Local),
            None,
            ended,
        )
    }

    /// `web_dist` is code the owner agreed to run on this listener's origin.
    /// The host opens and checks the folder itself.
    pub fn start_on(
        data: &Path,
        build: &str,
        project_id: &str,
        access: Access,
        route: &Publication,
        web_dist: Option<&Path>,
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        if !crate::taken(data) {
            return Err(UNAVAILABLE.into());
        }
        let token = super::fresh_token()?;
        let digest = token_digest(&token).ok_or(UNAVAILABLE)?;
        let stream = crate::connect(data).map_err(|_| UNAVAILABLE)?;
        let options = Options {
            project_id: project_id.into(),
            access,
            token_digest: digest,
        };
        let mut controller =
            acquire_configured(stream, build, options, route, web_dist, || Ok(None))?
                .ok_or(UNAVAILABLE)?;
        let stream = controller
            .input
            .get_ref()
            .try_clone()
            .map_err(|_| UNAVAILABLE)?;
        let share = Self {
            port: controller.port,
            origin: controller.origin.clone(),
            token,
            control: Arc::new(Control {
                stream,
                active: AtomicBool::new(true),
                pending: Mutex::default(),
            }),
        };
        let control = share.control.clone();
        thread::Builder::new()
            .name("globe-t3-controller".into())
            .spawn(move || {
                while matches!(controller.incoming(), Ok(true)) {
                    let Ok(link) = super::next(&mut controller.input) else {
                        break;
                    };
                    let Some(reply) = control.pending.lock().ok().and_then(|mut p| p.take()) else {
                        break;
                    };
                    let _ = reply.send(link);
                }
                control.active.store(false, Ordering::Release);
                // A failed read must also release the host's lease.
                let _ = control.stream.shutdown(Shutdown::Write);
                if let Ok(mut pending) = control.pending.lock() {
                    *pending = None;
                }
                drop(controller);
                drop(control);
                ended();
            })
            .map_err(|_| "Could not monitor the local server.")?;
        Ok(share)
    }

    /// Run off the UI thread. Holding this callback does not extend the listener lease.
    pub fn pairing(&self, kind: Pairing) -> impl FnOnce() -> Link + Send + 'static {
        let control = self.control.clone();
        move || {
            if let Some(flag) = kind.local_operator_flag() {
                return Err(format!(
                    "Use globe serve --mcp --operate {flag} to issue this grant."
                ));
            }
            let (tx, rx) = mpsc::sync_channel(1);
            {
                let mut pending = control.pending.lock().map_err(|_| UNAVAILABLE)?;
                if pending.is_some() || !control.active.load(Ordering::Acquire) {
                    return Err(UNAVAILABLE.into());
                }
                *pending = Some(tx);
            }
            if super::write(&control.stream, &kind).is_err() {
                let _ = control.stream.shutdown(Shutdown::Both);
                return Err(UNAVAILABLE.into());
            }
            rx.recv_timeout(HANDSHAKE).map_err(|_| {
                let _ = control.stream.shutdown(Shutdown::Both);
                UNAVAILABLE
            })?
        }
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> Option<&str> {
        self.control
            .active
            .load(Ordering::Acquire)
            .then_some(&self.token)
    }
}

impl Drop for WindowShare {
    fn drop(&mut self) {
        self.control.active.store(false, Ordering::Release);
        let _ = self.control.stream.shutdown(Shutdown::Write);
    }
}
