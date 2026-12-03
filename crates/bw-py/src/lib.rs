use bw_core::{ActionCommand, ActionPacket};
use bw_env::batch::{resolve_map, BatchEnv, BatchOutput, Config};
use numpy::{Element, PyArray1, PyArrayMethods, PyReadonlyArrayDyn, PyUntypedArrayMethods};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};

#[pyclass(module = "bw_py")]
struct BwBatchEnv {
    inner: BatchEnv,
}

fn value_error(err: impl std::fmt::Display) -> PyErr {
    PyValueError::new_err(err.to_string())
}

fn runtime_error(err: impl std::fmt::Display) -> PyErr {
    PyRuntimeError::new_err(err.to_string())
}

fn input<'py, T: Element>(
    dict: &Bound<'py, PyDict>,
    key: &str,
    shape: &[usize],
) -> PyResult<PyReadonlyArrayDyn<'py, T>> {
    let arr = dict
        .get_item(key)?
        .ok_or_else(|| value_error(format!("missing action array {key:?}")))?;
    let arr: PyReadonlyArrayDyn<'py, T> = arr
        .extract()
        .map_err(|_| value_error(format!("wrong dtype or invalid NumPy array for {key:?}")))?;
    if arr.shape() != shape || !arr.is_c_contiguous() {
        return Err(value_error(format!(
            "{key:?} must be C-contiguous with shape {shape:?}"
        )));
    }
    Ok(arr)
}

fn packets(dict: &Bound<'_, PyDict>, rows: usize) -> PyResult<Vec<ActionPacket>> {
    let shape = [rows, 4];
    let verb = input::<u8>(dict, "verb", &shape)?;
    let source = input::<u32>(dict, "source_mask", &[rows, 4, 8])?;
    let target_kind = input::<u8>(dict, "target_kind", &shape)?;
    let x = input::<i16>(dict, "x", &shape)?;
    let y = input::<i16>(dict, "y", &shape)?;
    let target_token = input::<u16>(dict, "target_token", &shape)?;
    let arg = input::<u16>(dict, "arg", &shape)?;
    let queued = input::<u8>(dict, "queued", &shape)?;
    let (verb, source, target_kind, x, y, target_token, arg, queued) = (
        verb.as_slice()?,
        source.as_slice()?,
        target_kind.as_slice()?,
        x.as_slice()?,
        y.as_slice()?,
        target_token.as_slice()?,
        arg.as_slice()?,
        queued.as_slice()?,
    );
    Ok((0..rows)
        .map(|row| ActionPacket {
            commands: std::array::from_fn(|c| {
                let i = row * 4 + c;
                let mut source_mask = [0; 8];
                source_mask.copy_from_slice(&source[i * 8..i * 8 + 8]);
                ActionCommand {
                    source_mask,
                    verb: verb[i],
                    target_kind: target_kind[i],
                    queued: queued[i],
                    reserved: 0,
                    page: 0,
                    target_page: 0,
                    x: x[i],
                    y: y[i],
                    target_token: target_token[i],
                    arg: arg[i],
                }
            }),
        })
        .collect())
}

fn observation(py: Python<'_>, o: BatchOutput) -> PyResult<Bound<'_, PyDict>> {
    let rows = o.frame.len();
    let out = PyDict::new(py);
    let entities = PyArray1::from_vec(py, o.entities).reshape([rows, 256, 24])?;
    // The Rust buffers already contain native IEEE f16 bits. NumPy takes the Vec
    // allocation and changes only its dtype descriptor in the resulting view.
    out.set_item("entities", entities.call_method1("view", ("float16",))?)?;
    macro_rules! add {
        ($field:ident, $($d:expr),+ $(,)?) => {
            out.set_item(stringify!($field), PyArray1::from_vec(py, o.$field).reshape([$($d),+])?)?;
        };
        ($field:ident) => {
            out.set_item(stringify!($field), PyArray1::from_vec(py, o.$field))?;
        };
    }
    add!(binary, rows, 3, 128);
    add!(density, rows, 3, 64, 64);
    add!(scalars, rows, 32);
    add!(verb_masks, rows, 256);
    add!(target_masks, rows, 8, 8);
    add!(priv_scalars, rows, 64);
    add!(aux_targets, rows, 16);
    add!(reward_win);
    add!(reward_kill_zs);
    add!(reward_econ_pot);
    add!(terminated);
    add!(truncated);
    add!(forced_noop);
    add!(frame);
    add!(milestone_flags);
    Ok(out)
}

#[pymethods]
impl BwBatchEnv {
    #[new]
    #[pyo3(signature = (num_envs, map_name="destination", race0="terran", race1="terran", opponent="self", frame_skip=8, max_frames=21600, latency_frames=4, seed=0))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        num_envs: usize,
        map_name: &str,
        race0: &str,
        race1: &str,
        opponent: &str,
        frame_skip: u32,
        max_frames: u32,
        latency_frames: u32,
        seed: u32,
    ) -> PyResult<Self> {
        let config = Config {
            race0: race0.parse().map_err(value_error)?,
            race1: race1.parse().map_err(value_error)?,
            opponent: opponent.parse().map_err(value_error)?,
            frame_skip,
            max_frames,
            latency_frames,
            seed,
        };
        let (data, map) = resolve_map(map_name).map_err(value_error)?;
        py.detach(|| BatchEnv::new(num_envs, &data, &map, config))
            .map(|inner| Self { inner })
            .map_err(value_error)
    }

    fn static_info<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let info = self.inner.static_info();
        let out = PyDict::new(py);
        out.set_item(
            "height",
            PyArray1::from_slice(py, info.height).reshape([64, 64])?,
        )?;
        out.set_item(
            "walkable",
            PyArray1::from_slice(py, info.walkable).reshape([64, 64])?,
        )?;
        out.set_item(
            "unit_props",
            PyArray1::from_slice(py, info.unit_props.as_flattened()).reshape([228, 16])?,
        )?;
        out.set_item("map_width_px", info.map_width_px)?;
        out.set_item("map_height_px", info.map_height_px)?;
        Ok(out)
    }

    fn reset<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        observation(py, py.detach(|| self.inner.reset()).map_err(runtime_error)?)
    }

    fn step<'py>(
        &mut self,
        py: Python<'py>,
        actions: &Bound<'py, PyDict>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let packets = packets(actions, self.inner.rows())?;
        observation(
            py,
            py.detach(|| self.inner.step(&packets))
                .map_err(runtime_error)?,
        )
    }

    fn snapshot<'py>(&self, py: Python<'py>, env_idx: usize) -> PyResult<Bound<'py, PyBytes>> {
        let snapshot = py
            .detach(|| self.inner.snapshot(env_idx))
            .map_err(value_error)?;
        Ok(PyBytes::new(py, &snapshot))
    }

    #[pyo3(signature = (env_idx, snap_bytes, new_rng_seed=None))]
    fn restore(
        &mut self,
        py: Python<'_>,
        env_idx: usize,
        snap_bytes: &Bound<'_, PyBytes>,
        new_rng_seed: Option<u32>,
    ) -> PyResult<()> {
        let snapshot = snap_bytes.as_bytes();
        py.detach(|| self.inner.restore(env_idx, snapshot, new_rng_seed))
            .map_err(value_error)
    }

    fn fork_batch(
        &self,
        py: Python<'_>,
        snap_bytes: &Bound<'_, PyBytes>,
        rng_seeds: Vec<u32>,
    ) -> PyResult<Self> {
        let snapshot = snap_bytes.as_bytes();
        py.detach(|| self.inner.fork_batch(snapshot, &rng_seeds))
            .map(|inner| Self { inner })
            .map_err(value_error)
    }
}

#[pymodule]
fn bw_py(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<BwBatchEnv>()?;
    Ok(())
}
