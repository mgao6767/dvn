"""Generate the same MATLAB workspace with independent writers."""
import io
import struct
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

large = np.zeros((3, 2000000), np.int8, order="F")
large[-1, -1] = 42
savemat(here / "dense.mat", {"A": large, "title": "run"}, do_compression=True)


def element(tag, data):
    return struct.pack("<II", tag, len(data)) + data + bytes(-len(data) % 8)


# An mxFUNCTION_CLASS wrapper around an unnamed scalar struct.
buf = io.BytesIO()
savemat(buf, {"task": {"function": "measure", "type": "simple"}})
header, payload = buf.getvalue()[:128], buf.getvalue()[136:]
fields = payload[:32] + element(1, b"") + payload[40:]
handle = element(6, struct.pack("<II", 16, 0)) + payload[16:40] + element(14, fields)
(here / "handle.mat").write_bytes(header + element(14, handle))
