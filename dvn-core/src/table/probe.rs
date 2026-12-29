//! Read signatures at file offsets. A storage chunk or a disk buffer can
//! end anywhere, including in the middle of the signature.
use crate::{
    Result,
    rows::{self, Text},
    table,
};

pub(crate) struct Probe {
    pub format: Option<Known>,
    pub ipac: Option<Box<table::ipac::Header>>,
    pub workbook: Option<&'static str>,
    pub text: bool,
    pub delimited: bool,
}

// A ZIP local header can have a 65535-byte name. Look far enough to
// distinguish NumPy archives from workbooks before opening either.
const PREFIX: u64 = 30 + u16::MAX as u64;
pub(crate) const LIMIT: u64 = 1 << 20;

pub(crate) fn probe(text: &mut impl Text, size: u64) -> Result<Probe> {
    let end = size.min(PREFIX);
    let mut head = Vec::with_capacity(end as usize);
    rows::read(text, 0..end, &mut head)?;
    let workbook = if table::excel::old(&head) {
        Some("xls")
    } else if table::excel::zipped(&head) {
        Some("xlsx")
    } else {
        None
    };
    let mut format = known(&head);
    // A long optional gzip field may precede the compressed header.
    if format.is_none() && head.starts_with(b"\x1f\x8b\x08") && size > end {
        rows::read(text, 0..size.min(LIMIT), &mut head)?;
        format = known(&head);
    }
    // HDF5 permits an arbitrary user block before the superblock. Only
    // the signature at each power of two is needed, never the whole gap.
    if format.is_none() && workbook.is_none() {
        let signature = table::array::HDF5;
        let mut at = 512;
        let mut bytes = Vec::new();
        while at + signature.len() as u64 <= size.min(LIMIT) {
            let found = match head.get(at as usize..at as usize + signature.len()) {
                Some(part) => part == signature,
                None => {
                    rows::read(text, at..at + signature.len() as u64, &mut bytes)?;
                    bytes == signature
                }
            };
            if found {
                format = Some(Known::Array(table::layout::Format::Hdf5));
                break;
            }
            at *= 2;
        }
    }
    let sample = &head[..head.len().min(64 << 10)];
    let plain = !sample.contains(&0);
    let delimited = plain && rows::may_be_delimited(sample);
    let ipac = if plain && format.is_none() && workbook.is_none() {
        table::ipac::header(sample, size)
    } else {
        None
    };
    Ok(Probe {
        format,
        ipac,
        workbook,
        text: plain,
        delimited,
    })
}

/// Formats of tables that are no text.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Known {
    Sas,
    Xpt,
    Stata,
    Parquet,
    Rds,
    Spss,
    Feather,
    Array(table::layout::Format),
}

impl Known {
    /// Whether it can only be compared with its own kind.
    pub(crate) fn alone(self) -> bool {
        matches!(
            self,
            Self::Parquet | Self::Rds | Self::Spss | Self::Feather | Self::Array(_)
        )
    }
}

/// What the first bytes of a file say it is.
fn known(head: &[u8]) -> Option<Known> {
    if head.starts_with(b"\0\0\0\0\0\0\0\0\0\0\0\0\xc2\xea\x81\x60") {
        Some(Known::Sas)
    } else if head.starts_with(table::xpt::LIBRARY) || head.starts_with(table::xpt::LIBRARY_8) {
        Some(Known::Xpt)
    } else if head.starts_with(b"<stata_dta>")
        || matches!(head, [113..=115, 1 | 2, 1, ..])
        || table::stata::early(head)
    {
        Some(Known::Stata)
    } else if head.starts_with(b"PAR1") {
        Some(Known::Parquet)
    } else if table::spss::starts(head) {
        Some(Known::Spss)
    } else if table::feather::starts(head) {
        Some(Known::Feather)
    } else if let Some(format) = table::array::starts(head) {
        Some(Known::Array(format))
    } else if table::r::is_r(head) {
        Some(Known::Rds)
    } else {
        None
    }
}

#[test]
fn signatures_do_not_depend_on_the_size_of_a_piece() {
    use super::{layout::Format, test_data::Mem};
    let mut file = Mem(vec![b'a'; 2 << 20], 0);
    let size = file.0.len() as u64;
    for at in [0, 512, 65536, 131072, 262144, 524288] {
        file.0[at..at + 8].copy_from_slice(table::array::HDF5);
        file.1 = 0;
        let head = probe(&mut file, size).unwrap();
        assert_eq!(head.format, Some(Known::Array(Format::Hdf5)));
        assert!(file.1 <= PREFIX as usize + 3 * 8);
        file.0[at..at + 8].fill(b'a');
    }
    file.0[999..1007].copy_from_slice(table::array::HDF5);
    assert!(probe(&mut file, size).unwrap().format.is_none());
    file.0[..4].copy_from_slice(b"PK\x03\x04");
    file.0[26..28].copy_from_slice(&u16::MAX.to_le_bytes());
    file.0[PREFIX as usize - 4..PREFIX as usize].copy_from_slice(b".npy");
    let head = probe(&mut file, size).unwrap();
    assert_eq!(head.format, Some(Known::Array(Format::Npz)));
    assert_eq!(head.workbook, None);
}

#[test]
fn only_first_bytes_make_a_table() {
    let sas = [&[0; 12][..], b"\xc2\xea\x81\x60\xb3\x14"].concat();
    for (head, format) in [
        (&sas[..], Some(Known::Sas)),
        (b"<stata_dta><header>", Some(Known::Stata)),
        (table::xpt::LIBRARY, Some(Known::Xpt)),
        (table::xpt::LIBRARY_8, Some(Known::Xpt)),
        (&table::xpt::LIBRARY[..40], None),
        (b"\x72\x02\x01\x00", Some(Known::Stata)),
        (b"\x66\x00\x01\x00", Some(Known::Stata)),
        (b"\x6e\x01\x01\x00", Some(Known::Stata)),
        (b"\x70\x01\x01\x00", None),
        (b"\x66\x01\x01\x00", None),
        (b"PAR1\x15", Some(Known::Parquet)),
        (b"X\n\0\0\0\x03\0", Some(Known::Rds)),
        (b"RDX3\nX\n", Some(Known::Rds)),
        (b"rst,uvw\n1,2\n", None),
        (b"r", None),
        (b"", None),
        (&[0; 64], None),
    ] {
        assert_eq!(known(head), format, "{head:?}");
    }
}
