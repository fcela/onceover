"""Prepare the pinned NVIDIA Kumo checkpoint for Paddock on first use."""

from collections import OrderedDict
import hashlib
import io
import json
import os
from pathlib import Path
import pickle
import shutil
import struct
from tempfile import TemporaryDirectory
from zipfile import ZipFile


_REPO = "nvidia/Kumo-Tabular"
_REVISION = "3c3e10bbdb590ace29e7026847f92db3c603096d"
_WEIGHTS = "small/regressor.pt"
_SHA256 = "fc672f536501d64356036050ac2acea7e46927f7b9ad38366abe048f88e7d423"
_CLASSIFIER_WEIGHTS = "small/classifier.pt"
_CLASSIFIER_SHA256 = "1ff91f484e19021aaf7d9eff6cc07e6d95a60b4aaad473e83e2ab2c3bfd2b617"
_EPICL_REPO = "PotoSacho/epicl"
_EPICL_REVISION = "5d862a60c254652df5278ca0a645c8b3a198e72e"
_EPICL_SMALL_SHA256 = "dc0263fe715e8acf50de54c52764d79afa5713c1637815ca8a5fe66d068ab1b6"
_FLOAT_STORAGE = object()


def _rebuild_tensor(storage, offset, shape, strides, _requires_grad, _metadata):
    key, count = storage
    shape = tuple(shape)
    strides = tuple(strides)
    size = 1
    contiguous = True
    for dimension, stride in zip(reversed(shape), reversed(strides), strict=True):
        contiguous &= dimension == 1 or stride == size
        size *= dimension
    if offset != 0 or size != count:
        raise ValueError("Kumo checkpoint has an unexpected tensor storage layout")
    # The small classifier's two label embeddings are column-major.
    transposed = not contiguous and len(shape) == 2 and strides == (1, shape[0])
    if not contiguous and not transposed:
        raise ValueError("Kumo checkpoint has an unsupported tensor stride")
    return key, shape, count * 4, transposed


class _CheckpointReader(pickle.Unpickler):
    def find_class(self, module, name):
        allowed = {
            ("collections", "OrderedDict"): OrderedDict,
            ("torch", "FloatStorage"): _FLOAT_STORAGE,
            ("torch._utils", "_rebuild_tensor_v2"): _rebuild_tensor,
        }
        if (module, name) in allowed:
            return allowed[module, name]
        raise pickle.UnpicklingError(f"Unexpected Kumo checkpoint type {module}.{name}")

    def persistent_load(self, entry):
        kind, storage_type, key, device, count = entry
        if kind == "storage" and storage_type is _FLOAT_STORAGE and device == "cpu" and key.isdecimal():
            return key, count
        raise pickle.UnpicklingError("Unexpected Kumo checkpoint storage")


def _verify_checkpoint(source, expected_sha256=_SHA256):
    digest = hashlib.sha256()
    for chunk in iter(lambda: source.read(1024 * 1024), b""):
        digest.update(chunk)
    if digest.hexdigest() != expected_sha256:
        raise ValueError(f"Checkpoint does not match {_REPO} at {_REVISION}")
    source.seek(0)


def _write_safetensors(checkpoint, output):
    # The caller has verified this archive against the pinned release.
    with ZipFile(checkpoint) as archive:
        prefix, = (name.removesuffix("data.pkl") for name in archive.namelist()
                   if name.endswith("/data.pkl"))
        if archive.read(prefix + "byteorder") != b"little":
            raise ValueError("Kumo checkpoint must use little-endian weights")
        tensors = _CheckpointReader(io.BytesIO(archive.read(prefix + "data.pkl"))).load()
        header = {}
        members = []
        offset = 0
        for name, (key, shape, size, transposed) in tensors.items():
            member = archive.getinfo(prefix + "data/" + key)
            if member.file_size != size:
                raise ValueError(f"Kumo checkpoint tensor {name!r} has an unexpected size")
            header[name] = {"dtype": "F32", "shape": shape, "data_offsets": [offset, offset + size]}
            members.append((member, shape, transposed))
            offset += size

        metadata = json.dumps(header, separators=(",", ":")).encode()
        metadata += b" " * (-len(metadata) % 8)
        with output.open("wb") as target:
            target.write(struct.pack("<Q", len(metadata)))
            target.write(metadata)
            for member, shape, transposed in members:
                with archive.open(member) as source:
                    if transposed:
                        data = source.read()
                        rows, columns = shape
                        for row in range(rows):
                            target.write(b"".join(
                                data[offset:offset + 4]
                                for offset in range(4 * row, 4 * rows * columns, 4 * rows)
                            ))
                    else:
                        shutil.copyfileobj(source, target)


def checkpoint_path(endpoint=None, local_file=None, task="regression"):
    """Prepare the pinned weights from a local file or the configured Hub."""
    from huggingface_hub.constants import HF_HOME

    if task == "regression":
        weights_name, expected_sha256 = _WEIGHTS, _SHA256
    elif task == "classification":
        weights_name, expected_sha256 = _CLASSIFIER_WEIGHTS, _CLASSIFIER_SHA256
    else:
        raise ValueError("task must be 'regression' or 'classification'")

    suffix = "safetensors-v1" if task == "regression" else "classification-safetensors-v1"
    cache = Path(HF_HOME) / "onceover-kumo" / f"{_REVISION}-{suffix}"
    if local_file is None:
        return _cache_checkpoint(cache, endpoint, weights_name, expected_sha256, task)
    with Path(local_file).open("rb") as source:
        _verify_checkpoint(source, expected_sha256)
        return _cache_checkpoint(cache, endpoint, weights_name, expected_sha256, task, source)


def _cache_checkpoint(cache, endpoint, weights_name, expected_sha256, task, local=None):
    from filelock import FileLock

    weights = cache / "model.safetensors"
    config = cache / "config.json"
    if weights.is_file() and config.is_file():
        return cache

    cache.mkdir(parents=True, exist_ok=True)
    with FileLock(cache / ".prepare.lock"):
        if weights.is_file() and config.is_file():
            return cache
        with TemporaryDirectory(dir=cache) as directory:
            stage = Path(directory)
            if local is not None:
                _write_safetensors(local, stage / weights.name)
            else:
                from huggingface_hub import hf_hub_download

                checkpoint = Path(hf_hub_download(
                    repo_id=_REPO,
                    filename=weights_name,
                    revision=_REVISION,
                    endpoint=endpoint or os.environ.get("HF_ENDPOINT"),
                    token=os.environ.get("HF_TOKEN") or False,
                ))
                with checkpoint.open("rb") as source:
                    _verify_checkpoint(source, expected_sha256)
                    _write_safetensors(source, stage / weights.name)
            (stage / config.name).write_text(json.dumps({
                "model_type": "kumo_tabular",
                "schema_version": 1,
                "size": "small",
                "task": task,
                "weight_dtype": "float32",
                "checkpoint_revision": _REVISION,
                "checkpoint_sha256": expected_sha256,
            }), encoding="utf-8")
            os.replace(stage / weights.name, weights)
            os.replace(stage / config.name, config)
    return cache


def epicl_checkpoint_path(endpoint=None, local_path=None, latent=False):
    """Prepare the pinned EpICL 2-layer head (safetensors + config.json) from a local directory or Hub."""
    from filelock import FileLock
    from huggingface_hub.constants import HF_HOME

    if local_path is not None:
        p = Path(local_path)
        if p.is_dir():
            return p
        raise ValueError(f"EpICL head_path must be a directory containing config.json and model.safetensors: {p}")

    model_name = "epicl-lat-small" if latent else "epicl-small"
    cache = Path(HF_HOME) / "onceover-kumo" / f"{_EPICL_REVISION}-{model_name}"
    weights = cache / "model.safetensors"
    config = cache / "config.json"
    if weights.is_file() and config.is_file():
        return cache

    cache.mkdir(parents=True, exist_ok=True)
    with FileLock(cache / ".prepare.lock"):
        if weights.is_file() and config.is_file():
            return cache
        from huggingface_hub import hf_hub_download

        with TemporaryDirectory(dir=cache) as directory:
            stage = Path(directory)
            hub_kwargs = {
                "repo_id": _EPICL_REPO,
                "revision": _EPICL_REVISION,
                "endpoint": endpoint or os.environ.get("HF_ENDPOINT"),
                "token": os.environ.get("HF_TOKEN") or False,
            }
            dl_cfg = Path(hf_hub_download(filename=f"{model_name}/config.json", **hub_kwargs))
            dl_wt = Path(hf_hub_download(filename=f"{model_name}/model.safetensors", **hub_kwargs))
            if not latent:
                with dl_wt.open("rb") as source:
                    _verify_checkpoint(source, _EPICL_SMALL_SHA256)
            shutil.copy2(dl_cfg, stage / config.name)
            shutil.copy2(dl_wt, stage / weights.name)
            os.replace(stage / weights.name, weights)
            os.replace(stage / config.name, config)
    return cache
