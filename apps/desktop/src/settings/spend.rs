use std::collections::BTreeSet;

use chrono::{Datelike, Local, Months, NaiveDate, TimeZone};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px};
use lasysmm_core::spend::{self, Line, Owner, Report, Sum};

use super::{SettingsView, service_name};
use crate::hub::hub;
use crate::theme::colors;
use crate::ui;

const MONTHS: [&str; 12] = [
    "Январь",
    "Февраль",
    "Март",
    "Апрель",
    "Май",
    "Июнь",
    "Июль",
    "Август",
    "Сентябрь",
    "Октябрь",
    "Ноябрь",
    "Декабрь",
];
/// Столько чатов клиента видно, пока не попросили все.
const SHOWN: usize = 3;

pub struct View {
    /// Первое число открытого месяца.
    month: NaiveDate,
    /// Месяц первой записи: раньше листать нечего.
    first: NaiveDate,
    report: Report,
    /// Журнал не прочитался: ноль вместо суммы был бы неправдой.
    is_broken: bool,
    open: BTreeSet<Option<i64>>,
    full: BTreeSet<Option<i64>>,
}

impl View {
    pub fn now() -> Self {
        let month = this_month();
        Self {
            month,
            first: month,
            report: Report::default(),
            is_broken: false,
            open: BTreeSet::new(),
            full: BTreeSet::new(),
        }
    }
}

fn start_of(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap_or(date)
}

fn this_month() -> NaiveDate {
    start_of(Local::now().date_naive())
}

impl SettingsView {
    pub(super) fn refresh_spend(&mut self, cx: &mut Context<Self>) {
        let store = &hub(cx).store;
        let spent = store.spent();
        self.spend.is_broken = spent.is_err();
        let entries = spent.unwrap_or_else(|error| {
            tracing::warn!(error = format!("{error:#}"), "расходы не прочитались");
            Vec::new()
        });
        let first = entries.first().and_then(|entry| Local.timestamp_opt(entry.at, 0).single());
        self.spend.first = first.map_or_else(this_month, |at| start_of(at.date_naive()));
        self.spend.report = spend::report(
            &entries,
            &store.chats().unwrap_or_default(),
            &store.clients().unwrap_or_default(),
            self.spend.month,
            Local::now().date_naive(),
        );
        cx.notify();
    }

    fn turn_month(&mut self, is_back: bool, cx: &mut Context<Self>) {
        let month = self.spend.month;
        let turned = if is_back {
            month.checked_sub_months(Months::new(1))
        } else {
            month.checked_add_months(Months::new(1))
        };
        self.spend.month = turned.unwrap_or(month);
        self.refresh_spend(cx);
    }

    pub(super) fn spend_page(&self, cx: &mut Context<Self>) -> Div {
        let c = colors(cx);
        if self.spend.is_broken {
            return div().text_color(c.dim).child(ui::text("Расходы не прочитались."));
        }
        let report = &self.spend.report;
        let month = self.spend.month;
        let is_now = month == this_month();
        let year = (month.year() != this_month().year()).then(|| format!(" {}", month.year()));
        let title = format!("{}{}", MONTHS[month.month0() as usize], year.unwrap_or_default());
        let arrow = |id: &'static str, icon: &'static str, label: &'static str, is_on: bool| {
            ui::icon_button(id, icon, label, cx).when(!is_on, |arrow| arrow.opacity(0.3))
        };
        let can_back = month > self.spend.first;
        let back = arrow("month-back", "chevron-left", "Прошлый месяц", can_back);
        let next = arrow("month-next", "chevron-right", "Следующий месяц", !is_now);
        let months = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(back.when(can_back, |arrow| {
                arrow.on_click(cx.listener(|view, _, _, cx| view.turn_month(true, cx)))
            }))
            .child(
                div()
                    .min_w(px(122.0))
                    .flex()
                    .justify_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(ui::text(title)),
            )
            .child(next.when(!is_now, |arrow| {
                arrow.on_click(cx.listener(|view, _, _, cx| view.turn_month(false, cx)))
            }));
        let total = if report.total.count == 0 { "$0.00".to_owned() } else { report.total.money() };
        let mut note = Vec::new();
        if is_now && report.today.count > 0 {
            note.push(format!("Сегодня {}", report.today.money()));
        }
        if report.total.unknown > 0 {
            let left = spend::requests(report.total.unknown);
            note.push(format!("{left} без цены, они в сумму не вошли"));
        }
        if report.total.count == 0 {
            note.push(if is_now {
                "В этом месяце платных запросов ещё не было".into()
            } else {
                "Платных запросов не было".into()
            });
        }
        let part = |name: &'static str| {
            div()
                .pt(px(24.0))
                .pb(px(6.0))
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.dim)
                .child(ui::text(name))
        };
        let lines: Vec<_> = report
            .lines
            .iter()
            .enumerate()
            .map(|(i, line)| self.spend_line(line, cx).id(("spend-line", i)))
            .collect();
        let owners: Vec<AnyElement> =
            report.owners.iter().enumerate().flat_map(|(i, owner)| self.spend_owner(i, owner, cx)).collect();
        div()
            .flex()
            .flex_col()
            .child(months)
            .child(
                div()
                    .pt(px(18.0))
                    .text_size(px(40.0))
                    .line_height(px(48.0))
                    .font_weight(FontWeight::BOLD)
                    .child(ui::text(total)),
            )
            .child(div().text_size(px(13.0)).text_color(c.dim).child(ui::text(note.join(" · "))))
            .when(!lines.is_empty(), |page| page.child(part("На что")).children(lines))
            .when(!owners.is_empty(), |page| page.child(part("По клиентам")).children(owners))
    }

    fn spend_line(&self, line: &Line, cx: &mut Context<Self>) -> Div {
        let service = service_name(&line.service);
        let by = if line.model.is_empty() { service } else { format!("{} · {service}", line.model) };
        let c = colors(cx);
        row(cx)
            .child(div().flex_none().child(ui::text(line.kind.title())))
            .child(
                div().flex_1().min_w_0().truncate().text_size(px(13.0)).text_color(c.dim).child(ui::text(by)),
            )
            .child(amount(&line.sum, cx))
    }

    /// Строка клиента и, если она раскрыта, его чаты.
    fn spend_owner(&self, i: usize, owner: &Owner, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = colors(cx);
        let id = owner.id;
        let is_open = self.spend.open.contains(&id);
        let avatar = owner.client.as_ref().map(|client| ui::avatar(client, &hub(cx).store, 22.0));
        let chevron = if is_open { "chevron-up" } else { "chevron-down" };
        let count = (owner.count > 0).then(|| format!("Чатов: {}", owner.count));
        let head = row(cx)
            .id(("spend-client", i))
            .cursor_pointer()
            .hover(|style| style.bg(c.stage))
            .child(ui::icon(chevron, 16.0, c.ink))
            .children(avatar)
            .child(div().min_w_0().truncate().child(ui::text(owner.name.clone())))
            .child(div().flex_1().text_size(px(13.0)).text_color(c.dim).children(count.map(ui::text)))
            .child(amount(&owner.sum, cx))
            .on_click(cx.listener(move |view, _, _, cx| {
                if !view.spend.open.remove(&id) {
                    view.spend.open.insert(id);
                }
                cx.notify();
            }));
        let mut rows = vec![head.into_any_element()];
        if !is_open {
            return rows;
        }
        let is_full = self.spend.full.contains(&id);
        let shown = if is_full { owner.chats.len() } else { SHOWN };
        let chat = || div().flex_none().h(px(30.0)).pl(px(50.0)).flex().items_center().gap(px(12.0));
        rows.extend(owner.chats.iter().take(shown).enumerate().map(|(n, (title, sum))| {
            chat()
                .id(SharedString::from(format!("spend-chat-{i}-{n}")))
                .text_size(px(13.0))
                .child(div().flex_1().min_w_0().truncate().child(ui::text(title.clone())))
                .child(amount(sum, cx))
                .into_any_element()
        }));
        if owner.chats.len() > shown {
            let rest = format!("Ещё {}", owner.chats.len() - shown);
            rows.push(
                chat()
                    .id(("spend-more", i))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .text_color(c.dim)
                    .child(ui::text(rest))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.spend.full.insert(id);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        rows
    }
}

fn row(cx: &mut Context<SettingsView>) -> Div {
    div()
        .flex_none()
        .min_h(px(34.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .border_b_1()
        .border_color(colors(cx).line)
}

fn amount(sum: &Sum, cx: &mut Context<SettingsView>) -> Div {
    let c = colors(cx);
    // Без единой цены вместо суммы — сколько таких запросов было.
    let is_unknown = sum.count == sum.unknown;
    let text =
        if is_unknown { format!("{} без цены", spend::requests(sum.unknown)) } else { sum.money() };
    div().flex_none().when(is_unknown, |amount| amount.text_color(c.dim)).child(ui::text(text))
}
