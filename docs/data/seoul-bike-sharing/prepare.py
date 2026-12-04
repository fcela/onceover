"""Prepare UCI's original Seoul Bike Sharing Demand CSV as UTF-8."""

import argparse
from hashlib import sha256
from io import BytesIO
from pathlib import Path
from urllib.request import urlopen
from zipfile import ZipFile

URL = "https://archive.ics.uci.edu/static/public/560/seoul%2Bbike%2Bsharing%2Bdemand.zip"
ARCHIVE_SHA256 = "139e9908f0a3544bb222386855c9ce107e96467306bb8e4ce936aab59e7baac4"
NAME = "SeoulBikeData.csv"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, help="use a local copy of the UCI ZIP")
    args = parser.parse_args()
    if args.archive is None:
        with urlopen(URL, timeout=60) as response:
            archive = response.read()
    else:
        archive = args.archive.read_bytes()
    if sha256(archive).hexdigest() != ARCHIVE_SHA256:
        raise ValueError("the UCI archive differs from the version used in the book")
    with ZipFile(BytesIO(archive)) as bundle:
        csv = bundle.read(NAME)
    Path(__file__).with_name(NAME).write_bytes(csv.decode("latin-1").replace("\r\n", "\n").encode("utf-8"))


if __name__ == "__main__":
    main()
