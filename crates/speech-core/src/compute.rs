//! Shared local inference policy. Each session can fall back independently.
use anyhow::{Context, Result};
use ort::{
    session::{Session as OrtSession, SessionInputs},
    value::DynValue,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Separation {
    #[default]
    Fast,
    Detailed,
}

pub fn max_threads() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(8)
}

pub fn default_threads() -> usize {
    (max_threads() / 2).clamp(2, 12).min(max_threads())
}

pub struct Session {
    inner: OrtSession,
    path: PathBuf,
    threads: usize,
    gpu: bool,
}

impl Session {
    fn open(path: &Path, threads: usize, gpu: bool) -> Result<OrtSession> {
        let builder = OrtSession::builder(environment()?)?
            .with_intra_threads(threads)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .with_intra_op_spinning(false)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        #[cfg(windows)]
        let builder = if gpu {
            use ort::ep::{directml::PerformancePreference, DirectML};
            let provider = DirectML::default()
                .with_performance_preference(PerformancePreference::HighPerformance)
                .build()
                .error_on_failure();
            builder
                .with_parallel_execution(false)
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .with_memory_pattern(false)
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .with_execution_providers([provider])
                .map_err(|e| anyhow::anyhow!("{e}"))?
        } else {
            builder
        };
        let mut builder = builder;
        builder
            .commit_from_file(path)
            .with_context(|| format!("Loading {}", path.display()))
    }

    pub fn new(path: &Path, threads: usize, gpu: bool) -> Result<Self> {
        let threads = threads.clamp(1, max_threads());
        let mut gpu = gpu && cfg!(windows);
        let inner = Self::open(path, threads, gpu).or_else(|e| {
            if !gpu {
                return Err(e);
            }
            tracing::warn!(
                "DirectML unavailable for {} ({e:#}). Using CPU.",
                path.display()
            );
            gpu = false;
            Self::open(path, threads, false)
        })?;
        Ok(Self {
            inner,
            path: path.into(),
            threads,
            gpu,
        })
    }

    // Some dynamic graphs only fail when the first real input reaches the GPU.
    // Keep borrowed inputs alive for one retry, then stay on CPU for this model.
    pub fn run<'i, 'v: 'i, const N: usize>(
        &mut self,
        inputs: impl Into<SessionInputs<'i, 'v, N>>,
    ) -> Result<Vec<DynValue>> {
        let inputs = inputs.into();
        let infer = |session: &mut OrtSession| -> ort::Result<Vec<DynValue>> {
            let outputs = match &inputs {
                SessionInputs::ValueArray(values) => session.run(values.as_slice())?,
                SessionInputs::ValueSlice(values) => session.run(*values)?,
                SessionInputs::ValueMap(values) => session.run(
                    values
                        .iter()
                        .map(|(name, value)| (name.as_ref(), value.view()))
                        .collect::<Vec<_>>(),
                )?,
            };
            Ok(outputs.into_iter().map(|(_, v)| v).collect())
        };
        match infer(&mut self.inner) {
            Err(e) if self.gpu => {
                tracing::warn!(
                    "DirectML inference failed for {} ({e}). Retrying on CPU.",
                    self.path.display()
                );
                self.inner = Self::open(&self.path, self.threads, false)?;
                self.gpu = false;
                Ok(infer(&mut self.inner)?)
            }
            result => Ok(result?),
        }
    }

    pub fn metadata(&self) -> ort::Result<ort::session::ModelMetadata<'_>> {
        self.inner.metadata()
    }

    pub fn uses_gpu(&self) -> bool {
        self.gpu
    }

    /// An integer input in the element type the model declares for it: some
    /// exports of the same model take `int32` where others take `int64`.
    pub fn int_input(&self, index: usize, shape: &[usize], values: &[i64]) -> Result<DynValue> {
        use ort::value::{Tensor, TensorElementType};
        let int32 = self
            .inner
            .inputs()
            .get(index)
            .and_then(|input| input.dtype().tensor_type())
            == Some(TensorElementType::Int32);
        Ok(if int32 {
            let values: Vec<i32> = values.iter().map(|&v| v as i32).collect();
            Tensor::from_array((shape.to_vec(), values))?.into_dyn()
        } else {
            Tensor::from_array((shape.to_vec(), values.to_vec()))?.into_dyn()
        })
    }
}

fn environment() -> Result<&'static ort::environment::Environment> {
    static ENV: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init()
        .with_name(env!("CARGO_PKG_NAME"))
        .with_telemetry(false)
        .build()?;
    Ok(ENV.get_or_init(|| env))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sensible_defaults() {
        assert_eq!(Separation::default(), Separation::Fast);
        assert!((1..=max_threads()).contains(&default_threads()));
    }
}
