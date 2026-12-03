"""Run with Python 3.12 and the installed bw_py wheel from the checkout root."""

from time import perf_counter

import numpy as np

from bw_py import BwBatchEnv


OBS_FIELDS = {
    "entities": (np.float16, (256, 24)),
    "binary": (np.uint32, (3, 128)),
    "density": (np.uint8, (3, 64, 64)),
    "scalars": (np.float32, (32,)),
    "verb_masks": (np.uint32, (256,)),
    "target_masks": (np.uint32, (8, 8)),
    "priv_scalars": (np.float32, (64,)),
    "aux_targets": (np.float32, (16,)),
    "reward_win": (np.float32, ()),
    "reward_kill_zs": (np.float32, ()),
    "reward_econ_pot": (np.float32, ()),
    "terminated": (np.bool_, ()),
    "truncated": (np.bool_, ()),
    "forced_noop": (np.bool_, ()),
    "frame": (np.uint32, ()),
    "milestone_flags": (np.uint8, ()),
}
STATIC_FIELDS = {
    "height": (np.uint8, (64, 64)),
    "walkable": (np.uint8, (64, 64)),
    "unit_props": (np.float32, (228, 16)),
}
ACTION_FIELDS = {
    "verb": (np.uint8, (4,)),
    "source_mask": (np.uint32, (4, 8)),
    "target_kind": (np.uint8, (4,)),
    "x": (np.int16, (4,)),
    "y": (np.int16, (4,)),
    "target_token": (np.uint16, (4,)),
    "arg": (np.uint16, (4,)),
    "queued": (np.uint8, (4,)),
}


def check_arrays(values, fields, prefix):
    for key, (dtype, shape) in fields.items():
        value = values[key]
        assert value.dtype == dtype, (key, value.dtype)
        assert value.shape == prefix + shape, (key, value.shape)
        assert value.flags.c_contiguous, key


def check_obs(obs, rows):
    assert obs.keys() == OBS_FIELDS.keys()
    check_arrays(obs, OBS_FIELDS, (rows,))


def actions(rows):
    return {key: np.zeros((rows,) + shape, dtype) for key, (dtype, shape) in ACTION_FIELDS.items()}


def equal(first, second):
    for key in OBS_FIELDS:
        assert first[key].tobytes() == second[key].tobytes(), key


def main():
    env = BwBatchEnv(2, race0="protoss", race1="zerg", frame_skip=1, seed=3)
    info = env.static_info()
    assert info.keys() == STATIC_FIELDS.keys() | {"map_width_px", "map_height_px"}
    check_arrays(info, STATIC_FIELDS, ())
    assert isinstance(info["map_width_px"], int) and info["map_width_px"] > 0
    assert isinstance(info["map_height_px"], int) and info["map_height_px"] > 0
    assert np.isfinite(info["unit_props"]).all()
    reset = env.reset()
    check_obs(reset, 4)
    assert (reset["frame"] == 0).all()
    assert (reset["entities"][:, :, 0] == 1).any()
    noops = actions(4)
    move = actions(4)
    token = int(np.flatnonzero(reset["verb_masks"][0] & (1 << 1))[0])
    move["verb"][0, 0] = 1
    move["source_mask"][0, 0, token // 32] = 1 << (token % 32)
    move["target_kind"][0, 0] = 1
    move["x"][0, 0] = info["map_width_px"] // 2
    move["y"][0, 0] = info["map_height_px"] // 2
    check_obs(env.step(move), 4)
    snapshot = env.snapshot(0)
    second_snapshot = env.snapshot(1)
    assert isinstance(snapshot, bytes) and snapshot
    start = perf_counter()
    for step in range(2, 101):
        expected = env.step(noops)
        check_obs(expected, 4)
        assert (expected["frame"] == step).all()
        assert not expected["terminated"].any()
        assert not expected["truncated"].any()
    gf_s = 2 * 99 / (perf_counter() - start)
    # An earlier array stays owned by Python even as other batches advance.
    assert (reset["frame"] == 0).all()

    env.restore(0, snapshot)
    env.restore(1, second_snapshot)
    assert env.snapshot(0) == snapshot
    for _ in range(99):
        restored = env.step(noops)
    equal(expected, restored)
    env.restore(0, snapshot, new_rng_seed=29)
    assert env.snapshot(0) != snapshot

    fork = env.fork_batch(snapshot, [47, 47, 51])
    assert fork.snapshot(0) == fork.snapshot(1) != fork.snapshot(2)
    for _ in range(12):
        branches = fork.step(actions(6))
        check_obs(branches, 6)
        equal({key: a[:2] for key, a in branches.items()}, {key: a[2:4] for key, a in branches.items()})
    assert fork.snapshot(0) == fork.snapshot(1)

    short = BwBatchEnv(2, race0="random", opponent="scripted_random", max_frames=5)
    check_obs(short.reset(), 2)
    end = short.step(actions(2))
    check_obs(end, 2)
    assert (end["frame"] == 5).all() and end["truncated"].all()
    assert not end["terminated"].any() and not end["reward_win"].any()
    try:
        short.step({**actions(2), "verb": np.zeros((2, 4), np.int8)})
    except ValueError:
        pass
    else:
        raise AssertionError("wrong action dtype accepted")
    print(f"100-step Python 3.12 contract, snapshot/restore and CRN smoke passed; Python gf/s={gf_s:.1f}")


if __name__ == "__main__":
    main()
