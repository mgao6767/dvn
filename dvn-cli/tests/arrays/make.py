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
