use super::*;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    fs::{File, Permissions},
    io::Read,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    sync::Mutex,
    time::Instant,
};

const LIMIT: u64 = 128 << 20;
const ERROR: &str = "Recording failed. Check the device is unlocked and supports video capture.";
const SAVE: &str = "Globe couldn’t save a recording to Downloads.";

#[derive(Default)]
pub(crate) struct Recording {
    leader: Mutex<Option<Pid>>,
    cancelled: AtomicBool,
    save: AtomicBool,
}

impl Recording {
    pub fn finish(&self) {
        self.save.store(true, Ordering::Relaxed)
    }
    pub fn saving(&self) -> bool {
        self.save.load(Ordering::Relaxed)
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        // On quit the executor might stop before it can poll a flag.
        if let Some(pid) = *self.leader.lock().expect("recording process") {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
    fn stopped(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
    fn run(&self, mut cmd: Command, video: &Path) -> Result<(), &'static str> {
        let mut leader = self.leader.lock().expect("recording process");
        if self.stopped() || leader.is_some() {
            return Err(ERROR);
        }
        let mut child = cmd.process_group(0).spawn().map_err(|_| ERROR)?;
        let pid = Pid::from_child(&child);
        *leader = Some(pid);
        drop(leader);
        let start = Instant::now();
        let mut finish_by = None;
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        let done = loop {
            if self.stopped() || video.metadata().is_ok_and(|m| m.len() > LIMIT) {
                break false;
            }
            match waitid(WaitId::Pid(pid), options) {
                Ok(Some(_)) => break true,
                Ok(None) => {}
                Err(_) => break false,
            }
            if finish_by.is_some_and(|deadline| Instant::now() >= deadline) {
                break false;
            }
            if finish_by.is_none() && (self.saving() || start.elapsed() >= Duration::from_secs(30))
            {
                let _ = kill_process_group(pid, Signal::INT);
                finish_by = Some(Instant::now() + Duration::from_secs(5));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // Reap only after removing the signal target, so a reused PID can never be signalled.
        *self.leader.lock().expect("recording process") = None;
        let status = process::stop_group(&mut child).map_err(|_| ERROR)?;
        if !done || self.stopped() || (!status.success() && finish_by.is_none()) {
            return Err(ERROR);
        }
        Ok(())
    }
}

// The task owns the private staging directory until the open panel accepts
// this result. Closing the panel after capture but before delivery discards it.
pub(crate) struct Video {
    _scratch: tempfile::TempDir,
    path: PathBuf,
    final_path: PathBuf,
}

impl Video {
    pub fn save(self) -> Result<PathBuf, &'static str> {
        std::fs::hard_link(&self.path, &self.final_path).map_err(|_| SAVE)?;
        Ok(self.final_path)
    }
}

impl Service {
    pub fn record(
        &self,
        id: &Device,
        folder: &Path,
        recording: &Recording,
    ) -> Result<Video, &'static str> {
        if recording.stopped() {
            return Err(ERROR);
        }
        let mut cmd = self.command(id)?;
        let temp = private_capture_dir(folder).map_err(|_| SAVE)?;
        let (path, ext) = match id {
            Device::Simulator(udid) => {
                let path = temp.path().join("screen.mov");
                cmd.args(["io", udid, "recordVideo", "--codec=h264"])
                    .arg(&path)
                    .stdout(Stdio::null());
                (path, "mov")
            }
            Device::Android(_) => {
                // Stream straight to this Mac, leaving no recording in phone storage.
                let (output, path) = tempfile::NamedTempFile::new_in(temp.path())
                    .map_err(|_| SAVE)?
                    .keep()
                    .map_err(|_| SAVE)?;
                cmd.args([
                    "exec-out",
                    "screenrecord",
                    "--output-format=h264",
                    "--time-limit",
                    "30",
                    "--bit-rate",
                    "4000000",
                    "-",
                ])
                .stdout(output);
                (path, "h264")
            }
            Device::Avd(_) => return Err(ERROR),
        };
        recording.run(cmd, &path)?;
        let mut file = File::open(&path).map_err(|_| ERROR)?;
        let mut prefix = [0; 8];
        file.read_exact(&mut prefix).map_err(|_| ERROR)?;
        let format = match ext {
            "mov" => &prefix[4..] == b"ftyp",
            _ => prefix.starts_with(&[0, 0, 0, 1]) || prefix.starts_with(&[0, 0, 1]),
        };
        if !format || file.metadata().map_err(|_| ERROR)?.len() > LIMIT {
            return Err(ERROR);
        }
        file.set_permissions(Permissions::from_mode(0o600))
            .and_then(|_| file.sync_all())
            .map_err(|_| SAVE)?;
        if recording.stopped() {
            return Err(ERROR);
        }
        let final_path = folder.join(format!("Globe-screen-{}.{ext}", Uuid::new_v4()));
        Ok(Video {
            _scratch: temp,
            path,
            final_path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use globe_testing::script;
    use std::os::unix::{io::OwnedFd, net::UnixStream};

    #[test]
    fn stopping_requests_finalization_but_dismissing_a_running_recorder_discards_it() {
        let scratch = tempfile::tempdir().expect("scratch");
        let helper = scratch.path().join("recorder");
        // Background test runners can inherit SIGINT as ignored. A shell trap
        // can't override that, so install the recorder's handler explicitly.
        script(
            &helper,
            r#"#!/usr/bin/env perl
$SIG{INT} = sub { print "f"; exit 0 };
$| = 1;
print "r";
<STDIN>;
exit 1;
"#,
        );
        for save in [false, true] {
            let active = Recording::default();
            let mut cmd = sdk_command(&helper);
            let (input, hold) = std::io::pipe().expect("input pipe");
            let (mut ready, notify) = UnixStream::pair().expect("notification pipe");
            ready
                .set_read_timeout(Some(Duration::from_secs(4)))
                .expect("timeout");
            cmd.stdin(input).stdout(OwnedFd::from(notify));
            std::thread::scope(|scope| {
                let run = scope.spawn(|| active.run(cmd, scratch.path()));
                ready.read_exact(&mut [0; 1]).expect("recording began");
                if save {
                    active.finish()
                } else {
                    active.cancel()
                }
                let result = run.join().expect("reap recorder");
                assert_eq!(result.is_ok(), save);
                assert!(active.leader.lock().expect("lock").is_none());
                if save {
                    let mut event = [0];
                    ready.read_exact(&mut event).expect("recorder finalized");
                    assert_eq!(event, *b"f");
                }
            });
            drop(hold);
        }
    }
}
