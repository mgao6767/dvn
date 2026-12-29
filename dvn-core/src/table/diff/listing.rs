//! Number the first batch before publishing a summary. Later batches may
//! be formatted in parallel but must reach the report in row order.
use super::{
    super::show::{self, Left, Mark},
    Answer, Crew, Numbers, Rows, Tables, Tally,
    display::{Batch, Listed, Places, Projection, Unread, not_readable},
    own,
};
use crate::{
    Result, bad,
    list::{Entry, Kept},
    report::{self, Report},
    rows::{self, EXAMPLES},
};
use std::ops::Range;

#[derive(Default)]
struct Output {
    left: Left,
    stored: bool,
    unread: Unread,
}

impl Output {
    fn write(
        &mut self,
        tables: &mut Tables<'_>,
        shown: &Projection,
        (entries, places, label): (&[Entry], Places, &str),
        crew: Option<&Crew<'_>>,
        written: report::Form,
        report: &mut Report<'_>,
    ) -> Result<()> {
        let opts = report.opts;
        let look = report.look;
        if !opts.json && !opts.full {
            let mut table = Listed::new(tables, shown, entries, places);
            let some = show::print(&mut table, label, &look, report.out)?;
            self.stored |= table.stored;
            self.unread.extend(tables.unread());
            self.left.values += some.values;
            self.left.columns = self.left.columns.max(some.columns)
        } else {
            let width = (tables.old.width() + tables.new.width()) as u64;
            let jobs = report::jobs(entries.len(), |_| width);
            let columns = tables.columns;
            let part = |tables: &mut Tables<'_>, part: Range<usize>| {
                let places = places.part(part.clone());
                let mut table = Listed::new(tables, shown, &entries[part], places);
                let text = report::write(&mut table, label, (written, &look))?;
                let stored = table.stored;
                Ok::<_, crate::Error>((text, stored, tables.unread()))
            };
            let mut take = |(rows, some, names): (report::Made, bool, Unread)| {
                self.stored |= some;
                self.unread.extend(names);
                report::put(report.out, rows)
            };
            match crew {
                None => jobs
                    .into_iter()
                    .try_for_each(|job| take(part(tables, job)?))?,
                Some(crew) => crate::parallel::ordered(
                    crew.limits,
                    |job: &Range<usize>| {
                        let (a, b) = (&entries[job.start], &entries[job.end - 1]);
                        let hull = (a.old.start..b.old.end, a.new.start..b.new.end);
                        (crew.cost)(&hull) + 4 * width as usize * job.len()
                    },
                    |job| {
                        let mut done = None;
                        (crew.run)(&mut |old, new| {
                            let mut tables = Tables { old, new, columns };
                            done = Some(part(&mut tables, job.clone())?);
                            Ok(true)
                        })?;
                        done.ok_or_else(|| bad("rows were not read again"))
                    },
                    take,
                    |push| jobs.into_iter().try_for_each(push),
                )?,
            }
        }
        Ok(())
    }

    fn notes(self, report: &mut Report<'_>) -> Result<()> {
        let look = report.look;
        let opts = report.opts;
        if self.stored && !opts.json {
            look.note(
                report.out,
                "values that read the same before and after an arrow are equal, but stored in another way",
            )?
        }
        if !opts.json {
            not_readable(self.unread, &mut |note| look.note(report.out, note))?
        }
        Ok(())
    }
}

impl Tables<'_> {
    /// Say what was found. Nothing was written if the rows cannot be numbered.
    pub(super) fn print(
        &mut self,
        (tally, mut kept): (Tally<'_>, Kept),
        (outside, numbers): ((bool, bool), &mut Numbers<'_>),
        crew: Option<&Crew<'_>>,
        report: &mut Report<'_>,
    ) -> Result<Answer<()>> {
        let opts = report.opts;
        let throughout = self.throughout(&tally);
        // A few examples do if every row changed in the same columns.
        let condensed = throughout && opts.usual();
        let all = self.columns.all(self.old, self.new);
        let summary = self.summary(&tally, outside, &all, throughout, opts.json);
        let chosen = report.choose(&summary.columns);
        let shown = Projection::new(&all, &chosen);
        let wanted: Vec<usize> = shown.columns.iter().filter_map(|c| c.old).collect();
        let last = kept.list.last.take();
        let mut listed = report::Listed::new(&kept, rows::silent(opts, tally.endings));
        let count = kept.list.len();
        let matching = kept.matching;
        // The first numbers may show that the tables cannot be compared after all.
        let mut reading = kept.list.read()?;
        let batch = self.old.batch().min(self.new.batch());
        let batch = if condensed {
            batch.max(EXAMPLES)
        } else {
            batch
        };
        let mut next = |most: usize| -> Result<Answer<Batch>> {
            let mut entries = reading.next(batch)?;
            entries.truncate(most);
            let Some(last) = &last else {
                return Ok(Ok((entries, Some(Vec::new()))));
            };
            let last = if condensed {
                entries.last()
            } else {
                Some(last)
            };
            Ok(match last {
                Some(last) => numbers(&entries, last)?.map(|numbers| (entries, numbers)),
                None => Ok((entries, Some(Vec::new()))),
            })
        };
        let most = if condensed { EXAMPLES } else { usize::MAX };
        let mut batch = match next(most)? {
            Ok(batch) => Some(batch),
            Err(why) => return Ok(Err(why)),
        };
        report.begin(&summary, &chosen, (matching, count))?;
        let written = report.form();
        let mut output = Output::default();
        // Without rows, the head of the table still says where the columns are.
        let moved = shown.columns.iter().any(|c| c.moved);
        let differ = shown.columns.iter().any(|c| c.differs());
        let mut first = differ && (tally.rows() == 0 || moved) && !opts.json && !opts.full;
        while let Some((entries, before)) = batch.take() {
            if entries.is_empty() && !first {
                break;
            }
            first = false;
            listed.add(&entries);
            let (label, places) = self.places(&entries, before, &wanted, opts.json)?;
            output.write(
                self,
                &shown,
                (&entries, places, label),
                crew,
                written,
                report,
            )?;
            if !condensed {
                batch = Some(next(most)?.map_err(bad)?)
            }
        }
        let left = output.left;
        output.notes(report)?;
        listed.more += count - listed.shown;
        listed.condensed = condensed;
        report.finish(tally.rows(), listed, left)?;
        Ok(Ok(()))
    }

    fn places(
        &mut self,
        entries: &[Entry],
        before: Option<Vec<u64>>,
        wanted: &[usize],
        json: bool,
    ) -> Result<(&'static str, Places)> {
        let mut rows: Vec<u64> = entries
            .iter()
            .filter(|e| e.mark != Mark::Added)
            .map(|e| e.old.start)
            .collect();
        rows.sort_unstable();
        if !self.old.ahead(&rows, wanted, json)? {
            return Err(bad("a row cannot be read again"));
        }
        Ok(match before {
            _ if self.new.coding().0.lines() => ("line", Places::Lines(self.lines(entries)?)),
            Some(before) => ("row", Places::Rows(before)),
            None => ("byte", Places::Bytes(self.offsets(entries)?)),
        })
    }
    fn unread(&self) -> Unread {
        let both = [self.old.unread(), self.new.unread()];
        both.into_iter().flatten().collect()
    }
    /// The lines of the old and of the new row of each change.
    fn lines(&mut self, entries: &[Entry]) -> Result<Vec<(u64, u64)>> {
        let mut all = Vec::with_capacity(entries.len());
        for entry in entries {
            let line = |from: &mut dyn Rows, row: &Range<u64>| match row.is_empty() {
                true => Ok(0),
                false => {
                    let line = from.line(row.start)?;
                    line.ok_or_else(|| bad("a row cannot be read again"))
                }
            };
            all.push((line(self.old, &entry.old)?, line(self.new, &entry.new)?))
        }
        Ok(all)
    }
    fn offsets(&mut self, entries: &[Entry]) -> Result<Vec<u64>> {
        let offset = |entry: &Entry| {
            let from = match entry.mark {
                Mark::Removed => &mut *self.old,
                _ => &mut *self.new,
            };
            let offset = from.offset(own(entry))?;
            offset.ok_or_else(|| bad("a row cannot be read again"))
        };
        entries.iter().map(offset).collect()
    }
}
