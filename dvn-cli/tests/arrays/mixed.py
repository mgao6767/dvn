"""Mixed fields, packed values and strings in each container."""
from pathlib import Path

import h5py
import netCDF4
import numpy as np

here = Path(__file__).parent
with h5py.File(here / "mixed.h5", "w", userblock_size=512) as f:
    f["labels"] = ["one", "two"]
    f["ok"] = [True, False]
    f["sample"] = np.array([(b"A", -3, [2.5, 1.5]), (b"B", 7, [4, 6])],
                           dtype=[("code", "S4"), ("count", ">i4"), ("x", "<f4", (2,))])
    f["signal"] = np.array([5+2j, 7-9j])
    v = f.create_dataset("ragged", (2,), dtype=h5py.vlen_dtype(np.dtype("i4")))
    v[0], v[1] = [1, 2], [3, 4, 5]
    f["links"] = np.array([f["labels"].ref, f["sample"].ref], dtype=h5py.ref_dtype)
for fmt, ext in [("NETCDF3_CLASSIC", "nc"), ("NETCDF4", "nc4")]:
    with netCDF4.Dataset(here / f"mixed.{ext}", "w", format=fmt) as f:
        f.createDimension("time", 2)
        f.createDimension("width", 3)
        f.createVariable("code", "S1", ("time", "width"))[:] = np.array([list("AB1"), list("CD2")], "S1")
        x = f.createVariable("temp", "i2", ("time",), fill_value=-999)
        x[:] = [8, -999]
        x.scale_factor, x.add_offset = 0.5, 10.
        if ext == "nc4":
            f.createVariable("site", str, ("time",))[:] = np.array(["one", "two"], object)
