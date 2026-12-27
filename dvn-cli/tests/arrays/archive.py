"""Named, nested and fixed-width NumPy fields."""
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

np.savez(here / "mixed.npz", reading=np.arange(2), labels=np.array([None], object))
