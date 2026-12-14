//! The month view: one row per week, a chip per entry, the details of an entry or of a day, and days picked by click,
//! drag or Shift-click to open the form on them.

use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    SharedString, div, hsla, prelude::*, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _};
use jiff::civil::Date;

use gpui::relative;
use gpui_kit::component::skeleton::Skeleton;

use super::{
    Dialog, Leave, MainView, REFRESHING_OPACITY, entry_hours_tag, entry_meta, issue_label,
};
use crate::domain::TimeEntry;
use crate::domain::calendar::{
    IsoDay, WeekInfo, days, is_business_day, iso_day, iso_week_number, today, weeks_in_month,
};
use crate::domain::entries::{DayGroup, hours_on};
use crate::i18n;
use crate::ui::theme::{RADIUS_LG, RADIUS_SM, Theme, Typography as _, language, tr, trf};
use crate::ui::widgets::{
    ButtonKind, button, dialog_actions, dialog_title, icon_button, modal, tooltip,
};

const WEEK_GUTTER: f32 = 36.;
const ROW_MIN_HEIGHT: f32 = 96.;
// Room for the day number and the day's details button.
const NON_WORKING_COLUMN: f32 = 64.;

/// Working days share the width; the others keep a narrow column.
fn day_column(column: Div, working: bool) -> Div {
    if working {
        column.flex_1().min_w_0()
    } else {
        column.flex_none().w(px(NON_WORKING_COLUMN))
    }
}

impl MainView {
    pub(super) fn render_month_grid(&self, palette: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let lang = language(cx);
        let weekdays = div()
            .flex()
            .pl(px(WEEK_GUTTER))
            .py_1()
            .children((1..=7).map(|day| {
                day_column(div(), self.is_working_weekday(day))
                    .text_center()
                    .caption()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_muted)
                    .child(i18n::weekday_name(lang, day, false).to_uppercase())
            }));
        let today = today();
        let rows: Vec<Div> = weeks_in_month(self.month)
            .into_iter()
            .map(|week| self.render_week_row(week, today, palette, cx))
            .collect();
        div()
            .id("month-grid")
            .when(self.refresh_shown, |grid| grid.opacity(REFRESHING_OPACITY))
            .flex_1()
            .min_h_0()
            .mt_2()
            .border_t_1()
            .border_color(palette.border)
            .overflow_y_scroll()
            // Here rather than on the days: a drag may end on a day that cannot be picked.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_day_selection(cx)),
            )
            .flex()
            .flex_col()
            .child(weekdays)
            .children(rows)
            .into_any_element()
    }

    fn render_week_row(
        &self,
        week: WeekInfo,
        today: Date,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let number = div()
            .flex_none()
            .w(px(WEEK_GUTTER))
            .pt_1p5()
            .text_center()
            .caption()
            .text_color(palette.text_muted)
            .child(iso_week_number(week.start).to_string());
        let cells: Vec<Div> = days(week.start, week.end)
            .map(|date| self.render_day_cell(date, today, palette, cx))
            .collect();
        div()
            .flex()
            .flex_1()
            .min_h(px(ROW_MIN_HEIGHT))
            .border_t_1()
            .border_color(palette.border)
            .child(number)
            .children(cells)
    }

    fn render_day_cell(
        &self,
        date: Date,
        today: Date,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = language(cx);
        let in_month = self.month.contains(date);
        let entries: Vec<&TimeEntry> = self
            .entries
            .iter()
            .filter(|entry| in_month && entry.date == date)
            .collect();
        let working = self.is_working_weekday(iso_day(date));
        let stale = in_month && working && self.shows_stale_month();
        let pickable = self.is_pickable(date);
        let number = div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(24.))
            .rounded_full()
            .caption()
            .font_weight(FontWeight::MEDIUM)
            .map(|number| {
                if date == today {
                    number.bg(palette.accent).text_color(palette.on_accent)
                } else if in_month {
                    number.text_color(palette.text)
                } else {
                    number.text_color(palette.text_muted)
                }
            })
            .child(date.day().to_string());
        let total = (!entries.is_empty() && !stale).then(|| {
            div()
                .flex()
                .items_center()
                .caption()
                .text_color(palette.text_muted)
                // A narrow column keeps only the button.
                .when(working, |row| {
                    row.child(trf(
                        cx,
                        "hours_short",
                        &[hours_on(&self.entries, date).format(lang).into()],
                    ))
                })
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(icon_button(
                            ("day-details", date.day() as usize),
                            Icon::new(IconName::Eye).xsmall(),
                            tr(cx, "day_details"),
                            true,
                            cx.listener(move |this, _, _, cx| {
                                this.dialog = Some(Dialog::DayDetails(date));
                                cx.notify();
                            }),
                        )),
                )
        });
        let chips: Vec<AnyElement> = if stale {
            chip_skeletons()
        } else {
            entries
                .into_iter()
                .map(|entry| self.render_entry_chip(entry, palette, cx))
                .collect()
        };
        let selected = pickable
            && self
                .shown_day_selection()
                .is_some_and(|(from, to)| from <= date && date <= to);
        day_column(div(), working)
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .border_l_1()
            .border_color(palette.border)
            .when(!pickable, |cell| cell.bg(palette.surface))
            .when(selected, |cell| cell.bg(palette.accent_soft))
            .when(pickable, |cell| {
                cell.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.start_day_selection(date, event.modifiers.shift, cx)
                    }),
                )
                .on_mouse_move(cx.listener(
                    move |this, event: &MouseMoveEvent, _, cx| {
                        let pressed = event.pressed_button == Some(MouseButton::Left);
                        this.extend_day_selection(date, pressed, cx)
                    },
                ))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(number)
                    .children(total),
            )
            .children(chips)
    }

    fn is_working_weekday(&self, day: IsoDay) -> bool {
        day < 6 && !self.config.non_working_iso_days.contains(&day)
    }

    fn is_pickable(&self, date: Date) -> bool {
        self.month.contains(date) && is_business_day(date, &self.config.non_working_iso_days)
    }

    /// The days drawn as picked: those under the mouse while picking, else those the form is open for.
    fn shown_day_selection(&self) -> Option<(Date, Date)> {
        if !self.selecting_days {
            return self.days_panel;
        }
        self.month_selection
            .map(|(anchor, end)| (anchor.min(end), anchor.max(end)))
    }

    pub(super) fn start_day_selection(&mut self, date: Date, extend: bool, cx: &mut Context<Self>) {
        if self.loading || self.global_loading || self.dialog_shown(cx) || !self.is_pickable(date) {
            return;
        }
        let anchor = match self.month_selection {
            Some((anchor, _)) if extend && self.days_panel.is_some() => anchor,
            _ => date,
        };
        self.month_selection = Some((anchor, date));
        self.selecting_days = true;
        cx.notify();
    }

    // A button released outside the grid is noticed at the next move over it.
    pub(super) fn extend_day_selection(
        &mut self,
        date: Date,
        pressed: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting_days {
            return;
        }
        if !pressed {
            return self.finish_day_selection(cx);
        }
        if !self.is_pickable(date) {
            return;
        }
        if let Some((anchor, end)) = self.month_selection
            && end != date
        {
            self.month_selection = Some((anchor, date));
            cx.notify();
        }
    }

    pub(super) fn finish_day_selection(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.selecting_days) {
            return;
        }
        let Some((anchor, end)) = self.month_selection else {
            return;
        };
        self.leave(Leave::Days(anchor.min(end), anchor.max(end)), cx);
        cx.notify();
    }

    pub(super) fn render_day_details(
        &self,
        date: Date,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = DayGroup {
            date,
            entries: self
                .entries
                .iter()
                .filter(|entry| entry.date == date)
                .cloned()
                .collect(),
        };
        let last = group.entries.len().saturating_sub(1);
        let rows: Vec<Div> = group
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let comments = entry.comments.clone().unwrap_or_default();
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .border_x_1()
                    .border_b_1()
                    .border_color(palette.border)
                    .when(index == 0, |row| row.border_t_1().rounded_t(RADIUS_LG))
                    .when(index == last, |row| row.rounded_b(RADIUS_LG))
                    .bg(palette.card)
                    .child(
                        div()
                            .flex_none()
                            .size(px(10.))
                            .rounded_full()
                            .bg(project_color(entry.project.id, palette)),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .flex()
                            .child(entry_hours_tag(entry, false, palette, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .body()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(issue_label(entry, cx)),
                            )
                            .child(
                                div()
                                    .caption()
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(entry_meta(entry, palette.highlight)),
                            )
                            .when(!comments.is_empty(), |column| {
                                column.child(div().caption().child(comments))
                            }),
                    )
            })
            .collect();
        modal(
            "day-details",
            600.,
            palette,
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(dialog_title(tr(cx, "day_details")))
                .child(self.render_day_header(&group, cx).pt_0())
                .child(
                    div()
                        .id("day-details-entries")
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .child(dialog_actions([button(
                    "day-details-close",
                    tr(cx, "close"),
                    ButtonKind::Filled,
                    true,
                    cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }),
                )
                .into_any_element()])),
        )
    }

    fn render_entry_chip(
        &self,
        entry: &TimeEntry,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = language(cx);
        let color = project_color(entry.project.id, palette);
        let tint = color.opacity(chip_tint(palette));
        let hours = trf(cx, "hours_short", &[entry.hours.format(lang).into()]);
        let issue = issue_label(entry, cx);
        let shown = entry.clone();
        div()
            .id(("month-entry", entry.id.unwrap_or_default() as usize))
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .px_1p5()
            .py_0p5()
            .rounded(RADIUS_SM)
            .border_l_2()
            .border_color(color)
            .bg(tint)
            .hover(|chip| chip.bg(color.opacity(chip_tint(palette) * 2.)))
            .cursor_pointer()
            .caption()
            .tooltip(tooltip(issue))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dialog = Some(Dialog::EntryDetails(shown.clone()));
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(hours),
            )
            .child(div().min_w_0().truncate().child(entry.project.name.clone()))
            .into_any_element()
    }

    pub(super) fn render_entry_details(
        &self,
        entry: &TimeEntry,
        palette: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = language(cx);
        let mut fields: Vec<(SharedString, SharedString)> = vec![
            (
                tr(cx, "date_label"),
                i18n::format_full(lang, entry.date).into(),
            ),
            (
                tr(cx, "hours_label"),
                trf(cx, "hours_short", &[entry.hours.format(lang).into()]),
            ),
            (tr(cx, "project_label"), entry.project.name.clone().into()),
            (tr(cx, "issue_label"), issue_label(entry, cx)),
            (tr(cx, "activity_label"), entry.activity.name.clone().into()),
        ];
        if let Some(comments) = entry
            .comments
            .as_ref()
            .filter(|text| !text.trim().is_empty())
        {
            fields.push((tr(cx, "comments_label"), comments.clone().into()));
        }
        let color = project_color(entry.project.id, palette);
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_none().size(px(12.)).rounded_full().bg(color))
            .child(dialog_title(tr(cx, "entry_details_title")));
        let rows = fields.into_iter().map(|(label, value)| {
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().caption().text_color(palette.text_muted).child(label))
                .child(div().body().child(value))
        });
        modal(
            "entry-details",
            440.,
            palette,
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(title)
                .children(rows)
                .child(dialog_actions([button(
                    "entry-details-close",
                    tr(cx, "close"),
                    ButtonKind::Filled,
                    true,
                    cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }),
                )
                .into_any_element()])),
        )
    }
}

fn chip_skeletons() -> Vec<AnyElement> {
    [relative(1.), relative(0.6)]
        .map(|width| {
            Skeleton::new()
                .h(px(22.))
                .w(width)
                .rounded(RADIUS_SM)
                .into_any_element()
        })
        .into()
}

fn chip_tint(palette: &Theme) -> f32 {
    if palette.dark { 0.25 } else { 0.15 }
}

// Golden-ratio steps keep projects with neighbouring ids on distant hues.
fn project_color(project_id: i32, palette: &Theme) -> Hsla {
    let hue = (project_id as f32 * 0.618_034).rem_euclid(1.);
    let lightness = if palette.dark { 0.65 } else { 0.45 };
    hsla(hue, 0.65, lightness, 1.)
}
