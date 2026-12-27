"""One FITS file with both kinds of table and a tile-compressed image."""
from pathlib import Path

import numpy as np
from astropy.io import fits

primary = fits.PrimaryHDU(np.array([[1, 2]], dtype="i2"))
image = fits.CompImageHDU(np.arange(20, dtype="i2").reshape(4, 5), name="SCI")
text = fits.TableHDU.from_columns([
    fits.Column(name="star", format="A8", array=["Vega", "Sirius"]),
    fits.Column(name="flux", format="F8.2", array=[2.75, 3.5]),
], name="CAT")
binary = fits.BinTableHDU.from_columns([
    fits.Column(name="id", format="K", array=[2**53 + 1, 2**53 + 2]),
    fits.Column(name="ok", format="L", array=[False, True]),
    fits.Column(name="pair", format="2E", array=[[1, 2], [3, 4]]),
    fits.Column(name="count", format="I", null=-999, array=[3, -999]),
    fits.Column(name="values", format="PJ()", array=np.array([np.arange(2), np.arange(3)], object)),
], name="RUN")
binary.header["TSCAL4"] = 0.5
binary.header["TZERO4"] = 10
fits.HDUList([primary, image, text, binary]).writeto(Path(__file__).with_name("sky.fits"), overwrite=True)
