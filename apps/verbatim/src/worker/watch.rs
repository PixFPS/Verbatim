use super::{is_supported_media, FolderWatchConfig, WorkerEvent, WorkerHandle};
use crossbeam_channel::{select, tick, unbounded, Receiver, Sender};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

impl WorkerHandle {
    pub fn configure_folder_watch(&mut self, cfg: &FolderWatchConfig) {
        let target = PathBuf::from(cfg.input_dir.trim());
        if cfg.enabled && self.watched_dir.as_ref() == Some(&target) && self.watcher.is_some() {
            return;
        }
        // Disconnect the old event source even if the new path is invalid.
        self.watcher = None;
        self.watched_dir = None;
        self.watch_generation = self.watch_generation.wrapping_add(1);
        if !cfg.enabled || target.as_os_str().is_empty() {
            return;
        }
        let generation = self.watch_generation;
        let (tx, rx) = unbounded();
        let start = || -> anyhow::Result<_> {
            anyhow::ensure!(
                target.is_dir(),
                "Folder does not exist: {}",
                target.display()
            );
            let mut watcher = notify::recommended_watcher(move |event| {
                let _ = tx.send(event);
            })?;
            watcher.watch(&target, RecursiveMode::NonRecursive)?;
            let events = self.evt_tx.clone();
            std::thread::Builder::new()
                .name("verbatim-folder-watch".into())
                .spawn(move || monitor(rx, events, generation))?;
            Ok(watcher)
        };
        match start() {
            Ok(watcher) => {
                self.watched_dir = Some(target);
                self.watcher = Some(watcher);
            }
            Err(error) => {
                let _ = self.evt_tx.send(WorkerEvent::WatchError {
                    generation,
                    error: error.to_string(),
                });
            }
        }
    }
}

fn ready(path: &Path) -> std::io::Result<bool> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Don't read a paused copy while its writer still holds the file.
        options.share_mode(1);
    }
    let metadata = options.open(path)?.metadata()?;
    Ok(metadata.is_file() && metadata.len() > 0)
}

fn monitor(rx: Receiver<notify::Result<Event>>, events: Sender<WorkerEvent>, generation: u64) {
    let mut pending = HashMap::<PathBuf, Instant>::new();
    let timer = tick(Duration::from_millis(250));
    loop {
        select! {
            recv(rx) -> message => match message {
                Err(_) => break,
                Ok(Err(e)) => {
                    let _ = events.send(WorkerEvent::WatchError { generation, error: e.to_string() });
                }
                Ok(Ok(event)) => {
                    for path in event.paths {
                        if !is_supported_media(&path) { continue; }
                        match event.kind {
                            EventKind::Create(_) | EventKind::Modify(_) => {
                                pending.insert(path, Instant::now());
                            }
                            EventKind::Remove(_) => { pending.remove(&path); }
                            _ => {}
                        }
                    }
                }
            },
            recv(timer) -> _ => {
                pending.retain(|path, changed| {
                    let age = changed.elapsed();
                    if age < Duration::from_secs(1) { return true; }
                    match ready(path) {
                        Ok(true) => {
                            let _ = events.send(WorkerEvent::FolderWatchFileDetected {
                                generation, path: path.clone(),
                            });
                        }
                        Ok(false) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) if e.raw_os_error() == Some(32) => return true,
                        Err(_) if age < Duration::from_secs(5) => return true,
                        Err(e) => {
                            let _ = events.send(WorkerEvent::WatchError {
                                generation, error: format!("{}: {e}", path.display()),
                            });
                        }
                    }
                    false
                });
            }
        }
    }
}

#[test]
fn watch_waits_for_writes_and_accepts_replaced_files() -> anyhow::Result<()> {
    use std::io::Write;
    let dir = tempfile::tempdir()?;
    let mut worker = WorkerHandle::spawn();
    let mut cfg = FolderWatchConfig {
        input_dir: dir.path().to_string_lossy().into_owned(),
        enabled: true,
        ..Default::default()
    };
    worker.configure_folder_watch(&cfg);
    let path = dir.path().join("clip.WAV");
    let mut file = std::fs::File::create(&path)?;
    file.write_all(b"first")?;
    #[cfg(windows)]
    assert!(worker
        .evt_rx
        .recv_timeout(Duration::from_millis(1500))
        .is_err());
    file.write_all(b"second")?;
    drop(file);
    for pass in 0..2 {
        if pass == 1 {
            std::fs::write(&path, b"replacement")?;
        }
        let event = worker.evt_rx.recv_timeout(Duration::from_secs(6))?;
        assert!(
            matches!(event, WorkerEvent::FolderWatchFileDetected { path: ref p, .. } if p == &path),
            "{event:?}"
        );
    }
    std::fs::write(dir.path().join("ignored.txt"), b"text")?;
    std::fs::write(&path, b"pending")?;
    cfg.input_dir = dir.path().join("missing").to_string_lossy().into_owned();
    worker.configure_folder_watch(&cfg);
    assert!(matches!(
        worker.evt_rx.recv_timeout(Duration::from_secs(2))?,
        WorkerEvent::WatchError { .. }
    ));
    assert!(worker.watcher.is_none());
    assert!(worker
        .evt_rx
        .recv_timeout(Duration::from_millis(1500))
        .is_err());
    Ok(())
}
