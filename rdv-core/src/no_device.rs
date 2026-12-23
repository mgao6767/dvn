//! Stands in for the CUDA backend in builds without the `cuda` feature.
use crate::{Error, Result, repo::Device};

/// No value of this type exists, so every scan uses the CPU.
pub(crate) enum Gpu {}
impl Gpu {
    pub(crate) fn open(device: Device) -> Result<Option<Self>> {
        if let Device::Cuda { required: true, .. } = device {
            return Err(Error::unsupported("CUDA backend unavailable in this build"));
        }
        Ok(None)
    }
}
