//! Compare readers that decode their own rows and keep the file's row numbers.
use super::{
    super::reader::{Opens, Step, answer},
    Answer, Plan, Rows, compare, counted, filled,
};
use crate::{Result, diff::Span, report::Report};

/// A reader can decline a comparison with an explanation. An I/O error
/// still fails the command, even when the other version was unreadable.
pub(in crate::table) type Comparison<T> = Result<std::result::Result<T, String>>;

pub(in crate::table) fn open_pair<T, V: Send>(
    format: &str,
    sizes: (u64, u64),
    open: &Opens<'_, T>,
    threads: usize,
    read: impl Fn(u64, T) -> Step<V> + Sync,
) -> Comparison<(V, V)> {
    let versions = [(false, sizes.0), (true, sizes.1)];
    let results = crate::parallel::map(threads, &versions, |&(new, size)| {
        answer(read(size, open(new)?))
    });
    let Ok([old, new]) = <[_; 2]>::try_from(results) else {
        unreachable!("parallel map returns one result per version")
    };
    let refusal =
        |which, why| format!("the {which} version is {format} file that cannot be read: {why}");
    Ok(match (old?, new?) {
        (Ok(a), Ok(b)) => Ok((a, b)),
        (Err(why), _) => Err(refusal("old", why)),
        (_, Err(why)) => Err(refusal("new", why)),
    })
}

pub(in crate::table) fn all_rows(old: u64, new: u64) -> Vec<Span> {
    vec![(0..old, 0..new)]
}

/// A key can match rows anywhere, so only ask for changed ranges when
/// comparing by position. Keep the reader's explanation if decoding fails.
pub(in crate::table) fn compare_decoded(
    old: &mut dyn Rows,
    new: &mut dyn Rows,
    ranges: impl FnOnce(u64, u64) -> Vec<Span>,
    memory: usize,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    if let Err(why) = filled(old, new) {
        return Ok(Err(why));
    }
    let plan = Plan {
        parts: if report.opts.key.is_empty() {
            ranges(old.count(), new.count())
        } else {
            Vec::new()
        },
        outside: (false, false),
        numbers: &mut counted,
    };
    let told = compare(old, new, plan, memory, None, report)?;
    Ok(told.map_err(|why| old.read_error().or_else(|| new.read_error()).unwrap_or(why)))
}
