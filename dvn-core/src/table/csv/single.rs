//! A workbook sheet, an existing table ID or a lookup by key.
use super::{Lines, Sheet, Side, Start, Step, unquoted};
use crate::{
    Result, bad,
    report::names_among,
    rows::Text,
    table::{
        diff::{Rows, Value},
        layout::Format,
        lookup::Query,
    },
};

pub(crate) enum Job<'a, 'q> {
    Rows(&'a mut dyn FnMut(&mut dyn Rows) -> Result<()>),
    Lookup(&'a mut Query<'q>),
}
pub(crate) fn single<T: Text>(
    (size, format): (u64, Option<Format>),
    open: &dyn Fn() -> Result<T>,
    wanted: &[String],
    job: Job<'_, '_>,
) -> Step<()> {
    // A t1 ID counts every quote and uses physical lines for the header.
    // A key lookup follows the same records as show and diff.
    let table_id = format.is_none() && matches!(job, Job::Rows(_));
    let mut lines = Lines::new(open()?, size, table_id);
    let start = match Start::read(&mut lines)? {
        Ok(start) => start,
        Err(why) => return Ok(Err(why)),
    };
    let named = start.names || names_among(wanted.iter(), &start.first);
    let mut sheet = Sheet::new(&lines, &start, named);
    drop(start);
    sheet.book = format;
    match job {
        Job::Rows(visit) => {
            let sheet = match sheet.index(&mut lines, false)? {
                Ok(sheet) => sheet,
                Err(why) => return Ok(Err(why)),
            };
            drop(lines);
            visit(&mut Side::new(&sheet, open()?)).map(Ok)
        }
        Job::Lookup(query) => {
            let (mut key, selected) = query.resolve(&sheet.names)?;
            let read = sheet.scan(&mut lines, false, |at, _, fields| {
                let mut parts = fields.clone();
                let mut next = 0;
                for field in &key.fields {
                    let value = parts
                        .nth(field.column - next)
                        .ok_or_else(|| bad("a cell cannot be read"))?;
                    if unquoted(value) != field.text {
                        return Ok(());
                    }
                    next = field.column + 1;
                }
                key.found(at)?;
                let all: Vec<_> = fields.collect();
                let values = selected
                    .iter()
                    .map(|(name, &n)| (name.clone(), Value::Text(unquoted(all[n]).into_owned())));
                query.found = Some(values.collect());
                Ok(())
            })?;
            Ok(read.map(|_| ()))
        }
    }
}
