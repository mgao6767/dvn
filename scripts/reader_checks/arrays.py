"""Compare arrays and multi-dataset files with scientific Python libraries."""
from __future__ import annotations

import os

from .cells import NULL, Rules, c_bool, c_float, c_int, c_text
from .check import Broken, check_table, dvn_show


def check_array(ctx, fmt, name, array, first):
    """Each line runs along the fastest axis. A vector has one value per row."""
    try:
        head, got = dvn_show(ctx.dvn, ctx.folder, name)
    except Broken as error:
        ctx.broken(fmt, name, error)
        return
    if first:
        array = array.T
    width = array.shape[-1] if array.ndim > 1 else 1
    cell = {"b": c_bool, "i": c_int, "u": c_int,
            "f": lambda v: c_float(v, array.itemsize * 8)}[array.dtype.kind]
    rows = [[cell(v) for v in line] for line in array.reshape(-1, width)]
    check_table(ctx.tally, fmt, name, head, got, [None] * width, rows, Rules(), ctx.self_test)


def run_numpy(ctx):
    import numpy as np

    samples = [
        np.array(7),
        np.array([True, False, True]),
        np.array([0, 2**53 + 1, 2**64 - 1], dtype=">u8"),
        np.array([-0., 1e-35, np.inf, -np.inf, np.nan], dtype="<f4"),
        np.array([0, 1/3, -0.015, 0.00001, 65504], dtype=">f2"),
        np.arange(60, dtype=">i2").reshape(3, 4, 5) - 30,
        np.asfortranarray(np.arange(60).reshape(3, 4, 5) / 7),
    ]
    for i, values in enumerate(samples):
        name = f"array{i}.npy"
        path = os.path.join(ctx.folder, name)
        with open(path, "wb") as f:
            np.lib.format.write_array(f, values, version=(1 + i % 3, 0), allow_pickle=False)
        a = np.load(path, allow_pickle=False)
        check_array(ctx, "npy", name, a, np.isfortran(a))

    for dtype in [">c8", "<c16"]:
        name = f"complex-{dtype[1:]}.npy"
        path = os.path.join(ctx.folder, name)
        a = np.arange(24).reshape(3, 8)
        np.save(path, (a + 1j * (a - 3)).astype(dtype))
        a = np.load(path, allow_pickle=False)
        check_stack(ctx, "npy", name, [("real", a.real), ("imag", a.imag)])


def run_npz(ctx):
    import numpy as np

    for version, save in enumerate([np.savez, np.savez_compressed]):
        name = f"measurements-{version}.npz"
        path = os.path.join(ctx.folder, name)
        record = np.array([("north", 2**53 + 1), ("south", 7)], dtype=[("site", "U5"), ("id", ">u8")])
        labels = np.array([["west", None, ""], ["west", 2**53 + 1, 2.75]], dtype=object, order="F")
        save(path, sample=record, signal=np.asfortranarray(np.arange(18).reshape(3, 6)), labels=labels)
        with np.load(path, allow_pickle=False) as f:
            arrays = [("sample." + key, f["sample"][key]) for key in record.dtype.names]
            arrays.append(("signal", f["signal"]))
            # Compare with the input directly. Never unpickle a file.
            arrays.append(("labels", labels))
            check_stack(ctx, "npz", name, sorted(arrays))


def check_stack(ctx, fmt, name, arrays, label=None):
    """The library supplies each array. Its own subscripts identify every sample."""
    import numpy as np

    try:
        head, got = dvn_show(ctx.dvn, ctx.folder, name)
    except Broken as error:
        ctx.broken(fmt, name, error)
        return
    label = label or {"fits": "image", "hdf5": "dataset", "netcdf": "variable",
             "mat": "variable", "npz": "array"}.get(fmt, "component")
    rows = []
    for key, values in arrays:
        ordered = values.T if fmt in ("mat", "nifti") else values
        for ix, value in np.ndenumerate(ordered):
            index = reversed(ix) if fmt in ("fits", "mat", "nifti", "mrc") else ix
            pos = ",".join(str(i + 1) for i in index) or "1"
            if np.ma.is_masked(ordered[ix]) or value is None:
                ref = NULL
            elif values.dtype.kind == "O":
                if isinstance(value, str):
                    ref = c_text(value)
                elif isinstance(value, float):
                    ref = c_float(value, 64)
                else:
                    ref = c_int(value)
            elif values.dtype.kind == "f":
                ref = c_float(value, values.itemsize * 8)
            elif values.dtype.kind in "US":
                ref = c_text(str(value))
            elif values.dtype.kind == "b":
                ref = c_bool(value)
            else:
                ref = c_int(value)
            rows.append([c_text(key), c_text(pos), ref])
    check_table(ctx.tally, fmt, name, head, got, [label, "index", "value"], rows, Rules(), ctx.self_test)


def run_mat(ctx):
    import hdf5storage
    import numpy as np
    import scipy.io as io

    for version in ("4", "6", "7", "7.3"):
        name = f"workspace-{version}.mat"
        path = os.path.join(ctx.folder, name)
        a = np.arange(24, dtype="f8").reshape(6, 4) / 7
        data = dict(a=a, z=a-2j*a, label=np.array(["delta", "alpha"]))
        if version != "4":
            data["count"] = np.array([[2**53 + 1, 2**64 - 1]], "u8")
            data["cube"] = np.arange(60, dtype="i2").reshape(5, 4, 3)
        if version == "7.3":
            hdf5storage.savemat(path, data, store_python_metadata=False)
            saved = hdf5storage.loadmat(path)
        else:
            io.savemat(path, data, format="4" if version == "4" else "5",
                       do_compression=version == "7")
            saved = io.loadmat(path)
        arrays = [(k, saved[k]) for k in data if k not in ("z", "label")]
        arrays += [("z.real", saved["z"].real), ("z.imag", saved["z"].imag),
                   ("label", saved["label"].reshape(-1))]
        check_stack(ctx, "mat", name, sorted(arrays))


def run_hdf5(ctx):
    import h5py
    import hdf5plugin
    import numpy as np

    for layout in ["earliest", "latest"]:
        name = f"groups-{layout}.h5"
        path = os.path.join(ctx.folder, name)
        # Put the superblock beyond the first disk buffer in one fixture.
        block = 512 * 1024 if layout == "latest" else None
        with h5py.File(path, "w", libver=layout, userblock_size=block) as f:
            f["time"] = np.arange(8, dtype=">i4")
            f.create_dataset("not_yet_measured", dtype="f4")
            f.create_dataset("no_samples", shape=(0, 3), dtype="f4")
            f["labels"] = ["north", "south"]
            f.create_dataset("packed", data=np.arange(128, dtype="i4") % 7, compression="lzf", shuffle=True)
            f.create_dataset("blocks", data=np.arange(128, dtype="i4") % 7, **hdf5plugin.LZ4(nbytes=64))
            f.create_dataset("zstd", data=np.arange(128, dtype="i4") % 7, **hdf5plugin.Zstd())
            f["ok"] = np.array([True, False])
            f["records"] = np.array([(2, 1.25), (3, 4.5)], dtype=[("x", ">i4"), ("y", "<f8")])
            f["run/scale"] = np.float64(-0.25)
            f["run/count"] = np.array([2**53 + 1, 2**64 - 1], dtype=">u8")
            samples = np.arange(120, dtype="f4").reshape(8, 5, 3) / 7
            f.create_dataset("run/samples", data=samples, chunks=(3, 3, 2), compression="gzip", shuffle=True)
        with h5py.File(path) as f:
            arrays = []
            def collect(key, item):
                if isinstance(item, h5py.Dataset):
                    if item.shape is None:
                        return
                    if item.dtype.names:
                        arrays.extend((f"/{key}.{field}", item[field]) for field in item.dtype.names)
                    elif h5py.check_string_dtype(item.dtype):
                        arrays.append(("/" + key, np.asarray(item.asstr()[()], dtype=str)))
                    else:
                        arrays.append(("/" + key, np.asarray(item[()])))
            f.visititems(collect)
            check_stack(ctx, "hdf5", name, sorted(arrays))


def run_netcdf(ctx):
    import netCDF4
    import numpy as np

    for fmt in ["NETCDF3_CLASSIC", "NETCDF3_64BIT_OFFSET", "NETCDF3_64BIT_DATA", "NETCDF4", "NETCDF4_CLASSIC"]:
        name = f"grid-{fmt}.nc"
        path = os.path.join(ctx.folder, name)
        with netCDF4.Dataset(path, "w", format=fmt) as f:
            f.createDimension("time", None)
            f.createDimension("x", 7)
            f.createVariable("time", "i4", ("time",))[:] = np.arange(12)
            options = {"zlib": True} if fmt.startswith("NETCDF4") else {}
            f.createVariable("field", "f8", ("time", "x"), **options)[:] = np.arange(84).reshape(12, 7) / 11
            f.createVariable("quality", "i2", ("time",))[:] = np.arange(12) - 5
            packed = f.createVariable("packed", "i2", ("x",), fill_value=-99)
            packed[:] = [10, 0, -15, 23, 34, -99, 8]
            packed.missing_value = np.array([-15, 34], dtype="i2")
            packed.scale_factor = 0.25
            packed.add_offset = 5.
            single = f.createVariable("single", "i2", ("x",))
            single[:] = [0, 3, -47, 1456, -951, -5, 111]
            single.scale_factor = np.float32(0.1)
            single.add_offset = np.float32(0.2)
            # Unpacking multiplies first. A double offset widens the sum,
            # while a 32-bit count already needs a double for the product.
            for key, kind in [("mixed", "i2"), ("wide", "i4")]:
                v = f.createVariable(key, kind, ("x",))
                v[:] = [-47, 3, 7, -951, -5, 11, 20]
                v.scale_factor = np.float32(0.1)
                v.add_offset = np.float64(0.2) if key == "mixed" else np.float32(0.2)
            flags = f.createVariable("flags", "i2", ("x",))
            flags[:] = [-1, 8, -2, -3, 3, 4, 5]
            flags.missing_value = np.array([-1, -2], dtype="i2")
            flags.setncattr("_Unsigned", "true")
            depth = f.createVariable("depth", "f4", ("x",))
            depth[:] = [0., -0., -1., 1., -2., np.nan, 3.]
            depth.missing_value = np.array([0., -2., np.nan], dtype="f4")
            if fmt in ["NETCDF4", "NETCDF3_64BIT_DATA"]:
                counts = f.createVariable("counts", "u8", ("x",))
                counts[:] = np.arange(7, dtype="u8") + 2**53
                counts.missing_value = np.array([2**53 + 1, 2**53 + 5], dtype="u8")
        with netCDF4.Dataset(path) as f:
            arrays = [(key, v[:]) for key, v in sorted(f.variables.items())]
            check_stack(ctx, "netcdf", name, arrays)


def run_fits(ctx):
    import numpy as np
    from astropy.io import fits

    for dtype in ["u1", "i2", "u2", "i4", "u4", "i8", "u8", "f4", "f8"]:
        name = f"image-{dtype}.fits"
        path = os.path.join(ctx.folder, name)
        image = np.arange(120).reshape(3, 5, 8).astype(dtype)
        if dtype.startswith("f"):
            image /= 7
        else:
            image[0, 0, :2] = [np.iinfo(dtype).min, np.iinfo(dtype).max]
        fits.writeto(path, image)
        check_array(ctx, "fits", name, fits.getdata(path), False)

    name = "extensions.fits"
    path = os.path.join(ctx.folder, name)
    science = fits.ImageHDU(np.arange(24, dtype="i2").reshape(4, 6), name="SCI")
    science.header["BSCALE"] = 0.5
    science.header["BZERO"] = 10
    mask = fits.ImageHDU(np.eye(4, dtype="u1"), name="MASK")
    fits.HDUList([fits.PrimaryHDU(), science, fits.BinTableHDU(), mask]).writeto(path)
    with fits.open(path) as f:
        check_stack(ctx, "fits", name, [(h.name, h.data) for h in f if isinstance(h, fits.ImageHDU)])

    for codec in ("RICE_1", "GZIP_1", "GZIP_2", "PLIO_1", "HCOMPRESS_1"):
        name = f"sky-{codec}.fits"
        path = os.path.join(ctx.folder, name)
        a = np.arange(20*20, dtype="i4").reshape(20, 20)
        image = fits.CompImageHDU(a, compression_type=codec, name="SCI")
        fits.HDUList([fits.PrimaryHDU(), image]).writeto(path)
        check_array(ctx, "fits", name, fits.getdata(path), False)

    name = "groups.fits"
    path = os.path.join(ctx.folder, name)
    data = np.arange(24, dtype="f4").reshape(2, 3, 4)
    groups = fits.GroupData(data, bitpix=-32, parnames=["UU", "VV"],
                            pardata=[np.array([1, 2]), np.array([3, 4])])
    fits.GroupsHDU(groups).writeto(path)
    with fits.open(path) as f:
        g = f[0].data
        check_stack(ctx, "fits", name, [("PRIMARY.UU[1]", g.par("UU")),
                                        ("PRIMARY.VV[2]", g.par("VV")), ("PRIMARY.data", g.data)], "array")

    name = "catalog.fits.gz"
    path = os.path.join(ctx.folder, name)
    cat = fits.TableHDU.from_columns([
        fits.Column(name="star", format="A8", array=["Vega", "Sirius"]),
        fits.Column(name="flux", format="F8.2", array=[2.75, 3.5]),
    ], name="CAT")
    run = fits.BinTableHDU.from_columns([
        fits.Column(name="id", format="K", array=[2**53+1, 2**53+2]),
        fits.Column(name="ok", format="L", array=[False, True]),
    ], name="RUN")
    fits.HDUList([fits.PrimaryHDU(), cat, run]).writeto(path)
    with fits.open(path) as f:
        check_stack(ctx, "fits", name, [(h.name + "." + c, h.data[c]) for h in f[1:] for c in h.columns.names], "array")


def run_nifti(ctx):
    import nibabel as nib
    import numpy as np

    for dtype in ["i1", "u1", "i2", "u2", "i4", "u4", "i8", "u8", "f4", "f8"]:
        name = f"volume-{dtype}.nii"
        path = os.path.join(ctx.folder, name)
        data = np.arange(120).reshape(3, 4, 5, 2).astype(dtype)
        header = nib.Nifti1Header(endianness=">" if dtype.startswith("u") else "<")
        header.set_data_dtype(dtype)
        nib.save(nib.Nifti1Image(data, np.eye(4), header), path)
        check_array(ctx, "nifti", name, np.asarray(nib.load(path).dataobj), True)

    for suffix in ["nii", "nii.gz"]:
        name = f"scaled.{suffix}"
        path = os.path.join(ctx.folder, name)
        image = nib.Nifti1Image(np.arange(120, dtype="i2").reshape(3, 4, 10), np.eye(4))
        image.header.set_slope_inter(-0.25, 5.5)
        nib.save(image, path)
        check_array(ctx, "nifti", name, np.asarray(nib.load(path).dataobj), True)


    for dtype in ("c8", "c16"):
        name = f"complex-{dtype}.nii.gz"
        path = os.path.join(ctx.folder, name)
        a = np.arange(24).reshape(2, 3, 4)
        image = nib.Nifti2Image((a + 1j * a).astype(dtype), np.eye(4))
        image.header.set_slope_inter(0.5, 2)
        nib.save(image, path)
        a = np.asarray(nib.load(path).dataobj)
        check_stack(ctx, "nifti", name, [("real", a.real), ("imag", a.imag)])


def run_mrc(ctx):
    import mrcfile
    import numpy as np

    for dtype in ["i1", "i2", "u2", "f2", "f4", "c8"]:
        name = f"map-{dtype}.mrc"
        path = os.path.join(ctx.folder, name)
        data = np.arange(120).reshape(3, 5, 8).astype(dtype)
        if dtype.startswith("i"):
            data -= 60
        if dtype == "c8":
            data.imag = data.real - 42
        with mrcfile.new(path) as image:
            image.set_data(data)
        with mrcfile.open(path) as image:
            if dtype == "c8":
                check_stack(ctx, "mrc", name, [("real", image.data.real), ("imag", image.data.imag)])
            else:
                check_array(ctx, "mrc", name, image.data, False)
