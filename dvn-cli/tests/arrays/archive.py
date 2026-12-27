"""Named, nested and fixed-width NumPy fields."""
import io
import pickle
from pathlib import Path

import numpy as np

here = Path(__file__).parent
records = np.array([(2, "tea", [3, 4]), (3, "café", [5, 6])],
                   dtype=[("id", ">u8"), ("product", "U4"), ("qty", "i2", (2,))])
np.save(here / "orders.npy", records, allow_pickle=False)
for i, save in enumerate([np.savez, np.savez_compressed]):
    a = np.arange(6).reshape(2, 3)
    if i:
        records["product"][1] = "cake"
    save(here / f"orders{i}.npz", orders=records, x=np.asfortranarray(a), z=a+1j*a,
         date=np.array(["2024-01-01", "NaT"], dtype="datetime64[D]"))

class Example:
    pass


np.savez(here / "mixed.npz", reading=np.arange(2), labels=np.array([Example()], object))
values = np.array([[1, "one", None, False], [2.5, "one", {"scores": [1, 2]}, 2**53 + 1]],
                  dtype=object, order="F")
np.save(here / "values.npy", values)
np.savez_compressed(here / "labels.npz", labels=np.array(["red", None, "red", ""], object))
legacy = np.array([b"abc", b"\xff", b"abc"], object)
header = io.BytesIO()
np.lib.format.write_array_header_1_0(header, np.lib.format.header_data_from_array_1_0(legacy))
(here / "legacy.npy").write_bytes(header.getvalue() + pickle.dumps(legacy, protocol=2))
