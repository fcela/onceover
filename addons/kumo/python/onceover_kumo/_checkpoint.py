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
_FLOAT_STORAGE = object()


def _rebuild_tensor(storage, offset, shape, strides, _requires_grad, _metadata):
    key, count = storage
    size = 1
    for dimension, stride in zip(reversed(shape), reversed(strides), strict=True):
        if dimension != 1 and stride != size:
            raise ValueError("Kumo checkpoint has a non-contiguous tensor")
        size *= dimension
    if offset != 0 or size != count:
        raise ValueError("Kumo checkpoint has an unexpected tensor storage layout")
    return key, shape, count * 4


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


def _verify_checkpoint(source):
    digest = hashlib.sha256()
    for chunk in iter(lambda: source.read(1024 * 1024), b""):
        digest.update(chunk)
    if digest.hexdigest() != _SHA256:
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
        for name, (key, shape, size) in tensors.items():
            member = archive.getinfo(prefix + "data/" + key)
            if member.file_size != size:
                raise ValueError(f"Kumo checkpoint tensor {name!r} has an unexpected size")
            header[name] = {"dtype": "F32", "shape": shape, "data_offsets": [offset, offset + size]}
            members.append(member)
            offset += size

        metadata = json.dumps(header, separators=(",", ":")).encode()
        metadata += b" " * (-len(metadata) % 8)
        with output.open("wb") as target:
            target.write(struct.pack("<Q", len(metadata)))
            target.write(metadata)
            for member in members:
                with archive.open(member) as source:
                    shutil.copyfileobj(source, target)


def checkpoint_path(endpoint=None, local_file=None):
    """Prepare the pinned weights from a local file or the configured Hub."""
    from huggingface_hub.constants import HF_HOME

    cache = Path(HF_HOME) / "onceover-kumo" / f"{_REVISION}-safetensors-v1"
    if local_file is None:
        return _cache_checkpoint(cache, endpoint)
    with Path(local_file).open("rb") as source:
        _verify_checkpoint(source)
        return _cache_checkpoint(cache, endpoint, source)


def _cache_checkpoint(cache, endpoint, local=None):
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
                    filename=_WEIGHTS,
                    revision=_REVISION,
                    endpoint=endpoint or os.environ.get("HF_ENDPOINT"),
                    token=os.environ.get("HF_TOKEN") or False,
                ))
                with checkpoint.open("rb") as source:
                    _verify_checkpoint(source)
                    _write_safetensors(source, stage / weights.name)
            (stage / config.name).write_text(json.dumps({
                "model_type": "kumo_tabular",
                "schema_version": 1,
                "size": "small",
                "task": "regression",
                "weight_dtype": "float32",
                "checkpoint_revision": _REVISION,
                "checkpoint_sha256": _SHA256,
            }), encoding="utf-8")
            os.replace(stage / weights.name, weights)
            os.replace(stage / config.name, config)
    return cache
