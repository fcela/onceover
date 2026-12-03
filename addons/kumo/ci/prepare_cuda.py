"""Assemble the CUDA compiler and static runtime used to build release wheels."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tarfile
from tempfile import TemporaryDirectory
from urllib.request import urlopen
from zipfile import ZipFile


REDIST = "https://developer.download.nvidia.com/compute/cuda/redist"
COMPONENTS = ("cccl", "cuda_crt", "cuda_cudart", "cuda_nvcc", "libnvvm")


def install(platform, toolkit, license_path):
    with urlopen(f"{REDIST}/redistrib_13.3.1.json", timeout=60) as response:
        manifest = json.load(response)
    toolkit.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory() as temp:
        scratch = Path(temp)
        for name in COMPONENTS:
            artifact = manifest[name][platform]
            archive = scratch / Path(artifact["relative_path"]).name
            with urlopen(f"{REDIST}/{artifact['relative_path']}", timeout=120) as response:
                with archive.open("wb") as target:
                    shutil.copyfileobj(response, target)
            with archive.open("rb") as source:
                if hashlib.file_digest(source, "sha256").hexdigest() != artifact["sha256"]:
                    raise ValueError(f"CUDA archive checksum mismatch for {name}")
            unpacked = scratch / name
            if archive.suffix == ".zip":
                with ZipFile(archive) as package:
                    package.extractall(unpacked)
            else:
                with tarfile.open(archive) as package:
                    package.extractall(unpacked, filter="data")
            component, = unpacked.iterdir()
            if name == "cuda_cudart":
                license_file = next(path for path in sorted(component.glob("LICENSE*")) if path.is_file())
                shutil.copyfile(license_file, license_path)
            for part in ("bin", "include", "lib", "lib64", "nvvm"):
                if (component / part).is_dir():
                    shutil.copytree(component / part, toolkit / part, dirs_exist_ok=True, symlinks=True)

    if not platform.startswith("windows") and not (toolkit / "lib64").exists():
        (toolkit / "lib64").symlink_to("lib", target_is_directory=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=("linux-x86_64", "linux-sbsa", "windows-x86_64"))
    parser.add_argument("toolkit", type=Path)
    parser.add_argument("license_path", type=Path)
    args = parser.parse_args()
    install(args.platform, args.toolkit, args.license_path)
