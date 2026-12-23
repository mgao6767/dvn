"""Compile rdv-cuda/src/kernel.cu to PTX with NVRTC. Needs only the NVRTC library, not the CUDA toolkit.

usage: python scripts/build-ptx.py PATH_TO_NVRTC_LIBRARY
"""
import ctypes
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "rdv-cuda/src/kernel.cu"
# The oldest target that NVRTC 13 accepts. The driver compiles PTX for newer devices.
OPTIONS = [b"--gpu-architecture=compute_75"]


def main():
    library = Path(sys.argv[1]).resolve()
    if os.name == "nt":
        os.add_dll_directory(str(library.parent))
        # NVRTC opens this by bare name, which finds a copy that is already loaded.
        for builtins in library.parent.glob("nvrtc-builtins*.dll"):
            ctypes.CDLL(str(builtins))
    rtc = ctypes.CDLL(str(library))
    rtc.nvrtcGetErrorString.restype = ctypes.c_char_p

    def check(result):
        if result:
            raise RuntimeError(rtc.nvrtcGetErrorString(result).decode())

    major, minor = ctypes.c_int(), ctypes.c_int()
    check(rtc.nvrtcVersion(ctypes.byref(major), ctypes.byref(minor)))
    program = ctypes.c_void_p()
    source = SOURCE.read_bytes()
    check(rtc.nvrtcCreateProgram(ctypes.byref(program), source, b"kernel.cu", 0, None, None))
    options = (ctypes.c_char_p * len(OPTIONS))(*OPTIONS)
    result = rtc.nvrtcCompileProgram(program, len(OPTIONS), options)
    size = ctypes.c_size_t()
    check(rtc.nvrtcGetProgramLogSize(program, ctypes.byref(size)))
    log = ctypes.create_string_buffer(size.value + 1)
    check(rtc.nvrtcGetProgramLog(program, log))
    if log.value.strip():
        print(log.value.decode(), file=sys.stderr)
    check(result)
    check(rtc.nvrtcGetPTXSize(program, ctypes.byref(size)))
    ptx = ctypes.create_string_buffer(size.value)
    check(rtc.nvrtcGetPTX(program, ptx))
    check(rtc.nvrtcDestroyProgram(ctypes.byref(program)))
    SOURCE.with_suffix(".ptx").write_bytes(ptx.value)
    print(f"NVRTC {major.value}.{minor.value}: {len(ptx.value)} bytes of PTX")


if __name__ == "__main__":
    main()
