//! The ID of a table: of its column names and its values, and of nothing else.
//!
//! The ID of a file follows from its bytes, so the same table has another one after it was
//! saved again, sorted otherwise or written in another format. This ID stays. Two files
//! with the same one hold the same columns and the same rows, whatever the order of
//! either. `FORMAT.md` has the definition, which the scheme at the front of an ID names
//! and which does not change under that name.
//!
//! Errors go one way only. Tables that a person takes for the same may have two IDs,
//! because a format wrote a value in another way. Tables with one ID are the same.
use super::*;

/// The definition that these IDs follow.
pub(crate) const SCHEME: &str = "t1";
/// Numbers of 64 bits that the rows add up to. A sum forgets the order of what it adds,
/// and it counts a row that is there twice. No table has as many rows as would bring a
/// number of 64 bits back to where it was, so equal rows never cancel.
const WORDS: usize = 256;
/// A thread is not started for fewer rows than this.
const SHARE: usize = 64;
/// Bytes of rows that are read at a time.
const BATCH: usize = 8 << 20;
/// A number is written out in full up to this many zeros.
const ZEROS: i64 = 4096;

/// A number as plain decimal digits, the same for every way of writing it: no sign of
/// plus, no power of ten, no zeros that say nothing, and 0 for both zeros. Nothing for
/// text that is no number, or one of more zeros than anybody writes.
fn decimal(text: &[u8]) -> Option<Vec<u8>> {
    let (minus, digits, power) = values::parts(text)?;
    if digits.is_empty() {
        return Some(b"0".to_vec());
    }
    let len = digits.len() as i64;
    if !(-ZEROS..=ZEROS).contains(&power) {
        return None;
    }
    let mut out = Vec::new();
    if minus {
        out.push(b'-')
    }
    match power {
        0.. => {
            out.extend(&digits);
            out.extend(std::iter::repeat_n(b'0', power as usize))
        }
        _ if len > -power => {
            let whole = (len + power) as usize;
            out.extend(&digits[..whole]);
            out.push(b'.');
            out.extend(&digits[whole..])
        }
        _ => {
            out.extend(b"0.");
            out.extend(std::iter::repeat_n(b'0', (-power - len) as usize));
            out.extend(&digits)
        }
    }
    Some(out)
}
/// A number of 32 bits, written as the same number of 64 bits.
fn wide(text: &[u8]) -> Option<Vec<u8>> {
    let narrow: f32 = str::from_utf8(text).ok()?.parse().ok()?;
    narrow
        .is_finite()
        .then(|| f64::from(narrow).to_string().into_bytes())
}
fn sized(into: &mut Vec<u8>, bytes: &[u8]) {
    into.extend((bytes.len() as u64).to_le_bytes());
    into.extend(bytes);
}
/// A column for the ID.
struct Named {
    /// What it is called, or its number if it has no name.
    name: Vec<u8>,
    /// Where it stands in the table.
    column: usize,
    /// Where its cell is in a row.
    place: Range<usize>,
    /// Whether it holds numbers, and whether those have 32 bits.
    number: bool,
    narrow: bool,
}
/// The ID of all rows of a table, with the scheme at its front. Why not, if the table has
/// values that are not read: an ID of a part of a table would stand for the whole.
///
/// Reading the values takes one thread, as a table is read in its order. Their hashes
/// take most of the time and all `workers`, which changes nothing in a sum.
pub(crate) fn of(rows: &mut dyn Rows, workers: usize) -> Result<Answer<String>> {
    let named = rows.named();
    let columns: Vec<Named> = rows
        .columns()
        .iter()
        .enumerate()
        .map(|(n, column)| {
            let name = match named {
                true => column.name.clone().into_bytes(),
                false => (n + 1).to_string().into_bytes(),
            };
            let number = rows.holds(n) == "number";
            Named {
                name,
                column: n,
                place: place(column),
                number,
                narrow: number && rows.narrow(n),
            }
        })
        .collect();
    // By name, so that the order of the columns says nothing. Columns of one name keep
    // their order among themselves.
    let mut order: Vec<usize> = (0..columns.len()).collect();
    order.sort_by(|&a, &b| columns[a].name.cmp(&columns[b].name).then(a.cmp(&b)));
    let count = rows.count();
    let width = rows.width();
    let most = (BATCH / width.max(1)).max(1) as u64;
    let mut bytes = Vec::new();
    let mut sum = vec![0u64; WORDS];
    // What the hash of each row of a batch is of, one after another, and where each ends.
    let (mut input, mut ends) = (Vec::new(), Vec::new());
    let mut at = 0;
    while at < count {
        crate::watch::check()?;
        let next = at..count.min(at + most);
        // Every row is counted, also one of a format that keeps nothing of it here.
        if !rows.read(next.clone(), &mut bytes)?
            || bytes.len() as u64 != (next.end - next.start) * width as u64
        {
            return Ok(Err(ASTRAY));
        }
        for at in next.clone() {
            let row = &bytes[(at - next.start) as usize * width..][..width];
            let hash = &mut input;
            for &k in &order {
                let Named {
                    name,
                    column,
                    place,
                    number,
                    narrow,
                } = &columns[k];
                let Some(cell) = row.get(place.clone()) else {
                    return Ok(Err(ASTRAY));
                };
                let value = match rows.full(at, *column, cell)? {
                    Value::NotRead(_) => return Ok(Err(UNREAD)),
                    Value::Missing => None,
                    // Text between delimiters comes with its quotes, and goes without.
                    Value::Text(_) if rows.holds(*column).is_empty() => {
                        rows.written(at, *column, cell)?
                    }
                    Value::Text(text) => Some(text),
                };
                // A format of text cannot tell a missing value from an empty one, so
                // nothing here does.
                let value = value.filter(|value| !value.is_empty());
                // A number of 32 bits is not the number of 64 bits that is written with the
                // same few digits, so it goes in with all the digits that it has there.
                let value = match narrow {
                    true => value.map(|text| wide(&text).unwrap_or(text)),
                    false => value,
                };
                let value = match number {
                    true => value.map(|text| decimal(&text).unwrap_or(text)),
                    false => value,
                };
                sized(hash, name);
                hash.push(u8::from(value.is_some()));
                if let Some(value) = value {
                    sized(hash, &value)
                }
            }
            ends.push(input.len());
            // References can expand to much more text than fits in the rows themselves.
            if input.len() >= BATCH || at + 1 == next.end {
                add_rows(&mut sum, &input, &ends, workers);
                input.clear();
                ends.clear()
            }
        }
        at = next.end
    }
    if rows.marked() {
        return Ok(Err(MARKED));
    }
    let mut hash = blake3::Hasher::new_derive_key("dvn table ID t1: a table");
    hash.update(&count.to_le_bytes());
    // Columns without names are not columns that are named by their numbers.
    hash.update(&[u8::from(named)]);
    hash.update(&(order.len() as u64).to_le_bytes());
    let mut names = Vec::new();
    for &k in &order {
        sized(&mut names, &columns[k].name)
    }
    hash.update(&names);
    for word in &sum {
        hash.update(&word.to_le_bytes());
    }
    Ok(Ok(format!("{SCHEME}:{}", hash.finalize().to_hex())))
}
const UNREAD: &str = "the table has values that dvn does not read";
const MARKED: &str = "the file marks rows as deleted, and dvn cannot tell which";

/// Add the hashes of a batch of whole rows, whatever its size.
fn add_rows(sum: &mut [u64], input: &[u8], ends: &[usize], workers: usize) {
    let share = ends.len().div_ceil(workers.max(1)).max(SHARE);
    let shares: Vec<Range<usize>> = (0..ends.len())
        .step_by(share)
        .map(|from| from..ends.len().min(from + share))
        .collect();
    let parts = crate::parallel::map(workers, &shares, |share| {
        let mut part = vec![0u64; WORDS];
        let mut spread = vec![0u8; 8 * WORDS];
        for row in share.clone() {
            let from = row.checked_sub(1).map_or(0, |before| ends[before]);
            let mut hash = blake3::Hasher::new_derive_key("dvn table ID t1: a row");
            hash.update(&input[from..ends[row]]);
            hash.finalize_xof().fill(&mut spread);
            for (word, bytes) in part.iter_mut().zip(spread.as_chunks::<8>().0) {
                *word = word.wrapping_add(u64::from_le_bytes(*bytes))
            }
        }
        part
    });
    for part in parts {
        for (word, more) in sum.iter_mut().zip(part) {
            *word = word.wrapping_add(more)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{decimal, wide};

    #[test]
    fn a_number_of_32_bits_is_not_its_short_form_in_64() {
        assert_eq!(wide(b"0.1"), Some(b"0.10000000149011612".to_vec()));
        assert_eq!(wide(b"0.5"), Some(b"0.5".to_vec()));
        assert_eq!(wide(b"-3e10"), Some(b"-30000001024".to_vec()));
        for none in ["NaN", "inf", ".a", ""] {
            assert_eq!(wide(none.as_bytes()), None, "{none}")
        }
    }

    #[test]
    fn a_number_has_one_plain_form() {
        for (written, plain) in [
            ("7", "7"),
            ("007.0", "7"),
            ("+7e0", "7"),
            ("1e5", "100000"),
            ("1.5e3", "1500"),
            ("-0.0", "0"),
            ("0.10", "0.1"),
            (".5", "0.5"),
            ("-12.345", "-12.345"),
            ("1e-3", "0.001"),
            ("123e-2", "1.23"),
            ("123e-3", "0.123"),
            (
                "1.7976931348623157e308",
                &format!("17976931348623157{}", "0".repeat(292)),
            ),
            ("90071992547409931", "90071992547409931"),
        ] {
            let found = decimal(written.as_bytes()).map(String::from_utf8);
            assert_eq!(found, Some(Ok(plain.to_string())), "{written}")
        }
        for none in [
            "", "x", "1e99999", "NaN", "inf", "1.2.3", "0x10", "1e", "--1",
        ] {
            assert_eq!(decimal(none.as_bytes()), None, "{none}")
        }
    }
}
