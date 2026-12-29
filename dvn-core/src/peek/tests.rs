use super::*;

/// The prefix is backed by memory. The remainder of this logical file
/// must not be read by a limited preview, even to count rows.
struct Prefix<'a>(&'a [u8]);

impl Text for Prefix<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        assert!(at < self.0.len() as u64, "preview scanned past the prefix");
        Ok(&self.0[at as usize..self.0.len().min(end as usize)])
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, _: u64) -> (Id, u64, u64) {
        unreachable!()
    }
}

#[test]
fn a_large_ipac_preview_does_not_count_the_rest_of_the_file() {
    let mut bytes = b"|id  |flux  |\n|char|double|\n|    |Jy    |\n|null|null  |\n".to_vec();
    bytes.extend(" 0012 1.250  \n".repeat(80).as_bytes());
    // The signature probe also inspects power-of-two offsets for HDF5.
    bytes.resize(1 << 20, b' ');
    let size = COUNTED + 1;
    for limit in [0, 20] {
        let opts = ShowOptions {
            json: true,
            limit: Some(limit),
            ..ShowOptions::default()
        };
        let page = Page {
            name: "stars.tbl",
            size,
            opts: &opts,
            workers: 1,
        };
        let mut out = Vec::new();
        page.read(
            &|_| Ok(Prefix(&bytes)),
            (1, 32 << 20),
            Reading::Show(&mut Written(&mut out)),
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        let file = text.lines().next().unwrap();
        assert!(
            file.contains("\"format\":\"ipac\"") && !file.contains("\"rows\":20"),
            "{text}"
        );
        assert_eq!(text.matches("[\"0012\",\"1.250\"]").count(), limit as usize);
        assert!(text.contains("\"complete\":false"), "{text}");
    }
}
