use jiff::civil::Date;

use super::calendar::{
    IsoDay, YearMonth, add_days, days, is_business_day, next_business_day, today,
};
use super::work_hours::{hours_kept, is_day_full};
use super::{Hours, TimeEntry};

/// The list once `saved` is written: it replaces its old row, and only stays if it belongs to `month`.
pub fn with_saved_entry(
    entries: &[TimeEntry],
    saved: &TimeEntry,
    month: YearMonth,
) -> Vec<TimeEntry> {
    let mut list: Vec<TimeEntry> = entries
        .iter()
        .filter(|entry| entry.id != saved.id)
        .cloned()
        .collect();
    if month.contains(saved.date) {
        list.push(saved.clone());
    }
    list
}

pub fn hours_on(entries: &[TimeEntry], day: Date) -> Hours {
    entries
        .iter()
        .filter(|entry| entry.date == day)
        .map(|entry| entry.hours)
        .sum()
}

/// The earliest working day of `month` that is not full, else its first working day, else today.
pub fn first_incomplete_date(
    month: YearMonth,
    entries: &[TimeEntry],
    excluded_iso_days: &[IsoDay],
    daily_hours: Hours,
) -> Date {
    let mut working_days = days(month.first_day(), month.last_day())
        .filter(|&day| is_business_day(day, excluded_iso_days))
        .peekable();
    let first_working_day = working_days.peek().copied();
    working_days
        .find(|&day| !is_day_full(hours_on(entries, day), daily_hours))
        .or(first_working_day)
        .unwrap_or_else(today)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DuplicateTarget {
    SameDay,
    On(Date),
    NextDay,
    Range { from: Date, to: Date },
}

/// The days a duplicate of `entry` goes to; a range keeps only its working days.
pub fn duplicate_dates(
    entry: &TimeEntry,
    target: &DuplicateTarget,
    non_working_iso_days: &[IsoDay],
) -> Vec<Date> {
    match target {
        DuplicateTarget::SameDay => vec![entry.date],
        DuplicateTarget::On(date) => vec![*date],
        DuplicateTarget::NextDay => vec![next_business_day(entry.date, non_working_iso_days)],
        DuplicateTarget::Range { from, to } => days(*from, *to)
            .filter(|&day| is_business_day(day, non_working_iso_days))
            .collect(),
    }
}

/// The days of `from..=to` an entry typed for the range goes to: working days that are not full yet, since Redmine
/// keeps nothing on a full day.
pub fn range_entry_dates(
    from: Date,
    to: Date,
    entries: &[TimeEntry],
    non_working_iso_days: &[IsoDay],
    daily_hours: Hours,
) -> Vec<Date> {
    days(from, to)
        .filter(|&day| is_business_day(day, non_working_iso_days))
        .filter(|&day| !is_day_full(hours_on(entries, day), daily_hours))
        .collect()
}

/// One new copy of `entry` per date, each with only the hours its day has room for: what Redmine would keep of it.
pub fn range_entries(
    entry: &TimeEntry,
    dates: &[Date],
    entries: &[TimeEntry],
    daily_hours: Hours,
) -> Vec<TimeEntry> {
    dates
        .iter()
        .map(|&date| TimeEntry {
            id: None,
            date,
            hours: hours_kept(entry.hours, hours_on(entries, date), daily_hours),
            ..entry.clone()
        })
        .collect()
}

/// The first weekday after `date`, ignoring the configured non-working days: the range dialog's default.
pub fn next_weekday(date: Date) -> Date {
    next_business_day(date, &[])
}

/// One day of the list, newest first, with its entries in their list order.
#[derive(Clone, Debug, PartialEq)]
pub struct DayGroup {
    pub date: Date,
    pub entries: Vec<TimeEntry>,
}

impl DayGroup {
    pub fn total(&self) -> Hours {
        self.entries.iter().map(|entry| entry.hours).sum()
    }
}

pub fn group_by_day_descending(entries: &[TimeEntry]) -> Vec<DayGroup> {
    let mut dates: Vec<Date> = entries.iter().map(|entry| entry.date).collect();
    dates.sort_unstable_by(|a, b| b.cmp(a));
    dates.dedup();
    dates
        .into_iter()
        .map(|date| DayGroup {
            date,
            entries: entries
                .iter()
                .filter(|entry| entry.date == date)
                .cloned()
                .collect(),
        })
        .collect()
}

/// List positions inside one week's block of rows, where each day is a header row followed by its entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeekAnchors {
    /// The block's last row; the list is newest first, so it belongs to the week's first day.
    pub last_item: usize,
    /// The header of the newest day at or before the selected one, `None` when every day of the block is newer.
    pub selected_day_header: Option<usize>,
    pub header_count: usize,
    pub entry_count: usize,
}

/// Locates the week starting at `week_start` in `groups`, or `None` when that week holds no entry.
pub fn week_anchors(
    groups: &[DayGroup],
    week_start: Date,
    selected_date: Date,
) -> Option<WeekAnchors> {
    let week_end = add_days(week_start, 6);
    let mut index = 0;
    let mut last_item = None;
    let mut selected_day_header = None;
    let (mut header_count, mut entry_count) = (0, 0);
    for group in groups {
        if group.date < week_start {
            break;
        }
        if group.date <= week_end {
            if selected_day_header.is_none() && group.date <= selected_date {
                selected_day_header = Some(index);
            }
            if selected_day_header.is_some() {
                header_count += 1;
                entry_count += group.entries.len();
            }
            last_item = Some(index + group.entries.len());
        }
        index += 1 + group.entries.len();
    }
    last_item.map(|last_item| WeekAnchors {
        last_item,
        selected_day_header,
        header_count,
        entry_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Activity, Issue, Project};
    use jiff::civil::date;

    fn entry(id: i32, date: Date, hours: f64) -> TimeEntry {
        TimeEntry {
            id: Some(id),
            date,
            hours: Hours::of(hours),
            activity: Activity {
                id: 1,
                name: "Dev".into(),
            },
            project: Project {
                id: 1,
                name: "Project".into(),
            },
            issue: Issue {
                id: 1,
                subject: "Issue".into(),
            },
            comments: None,
        }
    }

    fn moved(entry: &TimeEntry, date: Date) -> TimeEntry {
        TimeEntry {
            date,
            ..entry.clone()
        }
    }

    const NOVEMBER: YearMonth = YearMonth {
        year: 2026,
        month: 11,
    };

    #[test]
    fn a_range_skips_weekends_non_working_days_and_full_days() {
        let entries = [
            entry(1, date(2026, 11, 3), 7.5),
            entry(2, date(2026, 11, 4), 3.0),
        ];
        let wednesdays_off = [3];
        assert_eq!(
            vec![date(2026, 11, 2), date(2026, 11, 5), date(2026, 11, 6)],
            range_entry_dates(
                date(2026, 11, 1),
                date(2026, 11, 8),
                &entries,
                &wednesdays_off,
                Hours::of(7.5)
            )
        );
    }

    #[test]
    fn a_range_entry_keeps_only_the_room_left_on_a_started_day() {
        let started = entry(1, date(2026, 11, 4), 3.0);
        let typed = entry(0, date(2026, 11, 3), 7.5);
        let hours: Vec<Hours> = range_entries(
            &typed,
            &[date(2026, 11, 3), date(2026, 11, 4)],
            &[started],
            Hours::of(7.5),
        )
        .into_iter()
        .map(|entry| entry.hours)
        .collect();
        assert_eq!(vec![Hours::of(7.5), Hours::of(4.5)], hours);
    }

    #[test]
    fn a_moved_entry_replaces_its_old_row() {
        let monday = entry(1, date(2026, 11, 2), 7.5);
        let other = entry(2, date(2026, 11, 3), 7.5);
        let saved = moved(&monday, date(2026, 11, 4));
        assert_eq!(
            vec![other.clone(), saved.clone()],
            with_saved_entry(&[monday, other], &saved, NOVEMBER)
        );
    }

    #[test]
    fn a_copy_is_added_next_to_its_original() {
        let original = entry(1, date(2026, 11, 2), 7.5);
        let copy = entry(3, date(2026, 11, 4), 7.5);
        assert_eq!(
            vec![original.clone(), copy.clone()],
            with_saved_entry(&[original], &copy, NOVEMBER)
        );
    }

    #[test]
    fn an_entry_moved_to_another_month_leaves_the_list() {
        let monday = entry(1, date(2026, 11, 2), 7.5);
        let saved = moved(&monday, date(2026, 12, 1));
        assert!(with_saved_entry(&[monday], &saved, NOVEMBER).is_empty());
    }

    #[test]
    fn an_entry_created_in_another_month_is_not_added() {
        let monday = entry(1, date(2026, 11, 2), 7.5);
        let december = entry(3, date(2026, 12, 1), 7.5);
        assert_eq!(
            vec![monday.clone()],
            with_saved_entry(&[monday], &december, NOVEMBER)
        );
    }

    #[test]
    fn the_first_incomplete_day_skips_full_days() {
        // 2026-11-02 is a Monday.
        let entries = [
            entry(1, date(2026, 11, 2), 7.5),
            entry(2, date(2026, 11, 3), 3.0),
        ];
        assert_eq!(
            date(2026, 11, 3),
            first_incomplete_date(NOVEMBER, &entries, &[], Hours::of(7.5))
        );
        assert_eq!(
            date(2026, 11, 3),
            first_incomplete_date(NOVEMBER, &entries[..1], &[], Hours::of(7.5))
        );
    }

    #[test]
    fn a_complete_month_falls_back_to_its_first_working_day() {
        let entries: Vec<TimeEntry> = days(NOVEMBER.first_day(), NOVEMBER.last_day())
            .enumerate()
            .map(|(index, day)| entry(index as i32, day, 7.5))
            .collect();
        assert_eq!(
            date(2026, 11, 2),
            first_incomplete_date(NOVEMBER, &entries, &[], Hours::of(7.5))
        );
    }

    #[test]
    fn duplicates_go_to_working_days_only() {
        let friday = entry(1, date(2026, 11, 6), 7.5);
        assert_eq!(
            vec![date(2026, 11, 6)],
            duplicate_dates(&friday, &DuplicateTarget::SameDay, &[])
        );
        assert_eq!(
            vec![date(2026, 11, 9)],
            duplicate_dates(&friday, &DuplicateTarget::NextDay, &[])
        );
        assert_eq!(
            vec![date(2026, 11, 10)],
            duplicate_dates(&friday, &DuplicateTarget::NextDay, &[1])
        );
        let range = DuplicateTarget::Range {
            from: date(2026, 11, 6),
            to: date(2026, 11, 10),
        };
        assert_eq!(
            vec![date(2026, 11, 6), date(2026, 11, 10)],
            duplicate_dates(&friday, &range, &[1])
        );
        let weekend = DuplicateTarget::Range {
            from: date(2026, 11, 7),
            to: date(2026, 11, 8),
        };
        assert!(duplicate_dates(&friday, &weekend, &[]).is_empty());
    }

    #[test]
    fn a_duplicate_to_a_specific_day_keeps_that_date_even_on_a_non_working_day() {
        let source = entry(1, date(2026, 11, 6), 7.5);
        let saturday = date(2026, 12, 5);
        assert_eq!(
            vec![saturday],
            duplicate_dates(&source, &DuplicateTarget::On(saturday), &[6])
        );
    }

    fn groups(days_with_count: &[(Date, usize)]) -> Vec<DayGroup> {
        let mut next_id = 1;
        let mut entries = Vec::new();
        for &(day, count) in days_with_count {
            for _ in 0..count {
                entries.push(entry(next_id, day, 1.0));
                next_id += 1;
            }
        }
        group_by_day_descending(&entries)
    }

    fn week_of_july_7() -> Vec<DayGroup> {
        groups(&[
            (date(2025, 7, 11), 1),
            (date(2025, 7, 10), 2),
            (date(2025, 7, 9), 1),
            (date(2025, 7, 8), 1),
            (date(2025, 7, 7), 3),
        ])
    }

    #[test]
    fn last_item_is_the_last_row_of_the_weeks_first_day() {
        let anchors = week_anchors(&week_of_july_7(), date(2025, 7, 7), date(2025, 7, 7)).unwrap();
        assert_eq!(12, anchors.last_item);
    }

    #[test]
    fn selected_day_anchors_on_its_own_header_and_spans_down_to_the_blocks_end() {
        let anchors = week_anchors(&week_of_july_7(), date(2025, 7, 7), date(2025, 7, 9)).unwrap();
        assert_eq!(Some(5), anchors.selected_day_header);
        assert_eq!(3, anchors.header_count);
        assert_eq!(5, anchors.entry_count);
    }

    #[test]
    fn a_selected_day_without_entries_anchors_on_the_next_day_below() {
        let list = groups(&[
            (date(2025, 7, 11), 1),
            (date(2025, 7, 9), 1),
            (date(2025, 7, 7), 1),
        ]);
        let anchors = week_anchors(&list, date(2025, 7, 7), date(2025, 7, 10)).unwrap();
        assert_eq!(Some(2), anchors.selected_day_header);
    }

    #[test]
    fn no_anchor_when_every_day_of_the_block_is_newer_than_the_selected_day() {
        let list = groups(&[(date(2025, 7, 11), 1), (date(2025, 7, 10), 1)]);
        let anchors = week_anchors(&list, date(2025, 7, 7), date(2025, 7, 7)).unwrap();
        assert_eq!(None, anchors.selected_day_header);
        assert_eq!(3, anchors.last_item);
    }

    #[test]
    fn ignores_days_outside_the_week() {
        let list = groups(&[
            (date(2025, 7, 14), 1),
            (date(2025, 7, 11), 1),
            (date(2025, 7, 7), 1),
            (date(2025, 7, 4), 1),
        ]);
        let anchors = week_anchors(&list, date(2025, 7, 7), date(2025, 7, 7)).unwrap();
        assert_eq!(5, anchors.last_item);
        assert_eq!(Some(4), anchors.selected_day_header);
    }

    #[test]
    fn handles_a_week_partially_covered_by_the_month() {
        let list = groups(&[(date(2025, 8, 4), 1), (date(2025, 8, 1), 2)]);
        let anchors = week_anchors(&list, date(2025, 7, 28), date(2025, 8, 1)).unwrap();
        assert_eq!(4, anchors.last_item);
        assert_eq!(Some(2), anchors.selected_day_header);
    }

    #[test]
    fn returns_none_when_the_week_has_no_entry() {
        let list = groups(&[(date(2025, 7, 14), 1), (date(2025, 7, 4), 1)]);
        assert_eq!(
            None,
            week_anchors(&list, date(2025, 7, 7), date(2025, 7, 7))
        );
    }
}
