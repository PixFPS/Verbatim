//! One background task for a page: progress, Stop and its result.
use anyhow::{Result, anyhow, bail};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

/// Told what the work is doing. An error from it stops the work.
pub type Progress = Arc<dyn Fn(String, Option<f32>) -> Result<()> + Send + Sync>;

pub struct Job<T> {
    rx: mpsc::Receiver<Result<T>>,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<(String, Option<f32>)>>,
}

impl<T: Send + 'static> Job<T> {
    /// Runs `work` on its own thread. `wake` is called when there is something to show.
    pub fn start(
        wake: impl Fn() + Send + Sync + 'static,
        work: impl FnOnce(Progress) -> Result<T> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new((String::from("Starting"), None)));
        let wake = Arc::new(wake);
        let progress: Progress = {
            let (stop, status, wake) = (stop.clone(), status.clone(), wake.clone());
            Arc::new(move |label, fraction| {
                if stop.load(Ordering::Relaxed) {
                    bail!("Stopped");
                }
                *status.lock().unwrap_or_else(|e| e.into_inner()) = (label, fraction);
                wake();
                Ok(())
            })
        };
        std::thread::spawn(move || {
            // Dropping the sender on a panic is what tells `poll` the task died.
            let _ = tx.send(work(progress));
            wake();
        });
        Self { rx, stop, status }
    }

    /// The result, once. A task that ended without one counts as failed.
    pub fn poll(&self) -> Option<Result<T>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(anyhow!("The task stopped unexpectedly. Try again.")))
            }
        }
    }

    pub fn status(&self) -> (String, Option<f32>) {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Letting go of a job stops it. The thread ends at its next progress report, which
/// always comes before it writes anything.
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wait<T: Send + 'static>(job: &Job<T>) -> Result<T> {
        for _ in 0..500 {
            if let Some(result) = job.poll() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the job never finished");
    }

    #[test]
    fn a_job_reports_its_result_error_or_crash() {
        assert_eq!(wait(&Job::start(|| {}, |_| Ok(7))).unwrap(), 7);
        let failed = wait(&Job::<()>::start(|| {}, |_| bail!("no model")));
        assert_eq!(failed.unwrap_err().to_string(), "no model");
        let died = wait(&Job::<()>::start(|| {}, |_| panic!("synthetic crash")));
        assert!(died.unwrap_err().to_string().contains("unexpectedly"));
    }

    #[test]
    fn dropping_a_job_stops_it_before_it_writes() {
        let (go, gate) = mpsc::channel::<()>();
        let (done, outcome) = mpsc::channel();
        let job = Job::<()>::start(|| {}, move |progress| {
            progress("Working".into(), Some(0.5))?;
            gate.recv()?;
            let result = progress("Saving".into(), None);
            done.send(result.is_err())?;
            result
        });
        while job.status().0 != "Working" {
            std::thread::yield_now();
        }
        assert_eq!(job.status().1, Some(0.5));
        drop(job);
        go.send(()).unwrap();
        assert!(outcome.recv_timeout(Duration::from_secs(5)).unwrap());
    }
}
