"""Small reader and damage-test fixtures. Run from any directory."""
from pathlib import Path

import h5py
import netCDF4
import numpy as np

here = Path(__file__).parent
for version in (1, 2):
    counts = np.array([[1, 2], [3, 2**53 + version]], dtype=">u8")
    with h5py.File(here / f"sample{version}.h5", "w") as f:
        f["baseline"] = [0, 1]
        f.create_dataset("run/counts", data=counts, compression="gzip", shuffle=True)
    for fmt, suffix in [("NETCDF3_CLASSIC", "nc"), ("NETCDF4", "nc4")]:
        with netCDF4.Dataset(here / f"sample{version}.{suffix}", "w", format=fmt) as f:
            f.createDimension("time", None)
            f.createDimension("x", 2)
            f.createVariable("time", "i4", ("time",))[:] = [1, 2]
            f.createVariable("signal", "f4", ("time", "x"))[:] = [[0, 1], [2, version + 0.25]]

# A small file with a large logical array. Only the last chunk is allocated.
for suffix in ("h5", "nc4", "mat"):
    path = here / f"paged.{suffix}"
    options = {"userblock_size": 512} if suffix == "mat" else {}
    with h5py.File(path, "w", **options) as f:
        counts = f.create_dataset("counts", shape=(400000, 3), dtype=">i8",
                                  chunks=(2048, 3), fillvalue=-1, compression="gzip")
        counts[-1, :] = [7, 9, 2**53 + 1]
        if suffix == "mat":
            counts.attrs["MATLAB_class"] = np.bytes_("int64")
        elif suffix == "nc4":
            f.attrs["_NCProperties"] = np.bytes_("version=2")
            counts.attrs["_FillValue"] = np.int64(-1)
        else:
            f["label"] = ["sample"]
    if suffix == "mat":
        with path.open("r+b") as f:
            f.write(b"MATLAB 7.3 MAT-file".ljust(116) + bytes(9) + b"\x02IM")
