"""Generate the same MATLAB workspace with independent writers."""
from pathlib import Path

import hdf5storage
import numpy as np
from scipy.io import savemat
from scipy.sparse import csc_matrix

here = Path(__file__).parent
a = np.array([[1., 2., 3.], [4., 5., 6.]])
data = dict(A=a, z=a-1j*a, label="red")
savemat(here / "level4.mat", data, format="4")
data.update(flag=np.array([[True, False]]), count=np.array([[2**53 + 1]], "u8"),
            empty=np.empty((0, 3)), item=dict(price=11), names=np.array([["ab", "cd"]], object))
hdf5storage.savemat(str(here / "v73.mat"), data, store_python_metadata=False)
savemat(here / "v7.mat", data, do_compression=True)
savemat(here / "sparse.mat", {"A": csc_matrix(a), "z": csc_matrix(a-1j*a), "label": "red"})
