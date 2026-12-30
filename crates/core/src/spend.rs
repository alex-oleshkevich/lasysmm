use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Chat, Client};
use crate::release::new_id;
use crate::store::Store;

/// Дороже не стоит ни один запрос: большее — ошибка или обман.
const MAX_COST: f64 = 1000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Agent,
    Images,
    Video,
    Music,
    Speech,
    Search,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Agent => "Агент",
            Self::Images => "Картинки",
            Self::Video => "Видео",
            Self::Music => "Музыка",
            Self::Speech => "Диктовка",
            Self::Search => "Поиск",
        }
    }
}

/// Один платный запрос.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub at: i64,
    pub kind: Kind,
    pub model: String,
    /// Адрес сервиса моделей или название поиска.
    pub service: String,
    /// Пусто, если сервис цену не сообщил.
    pub usd: Option<f64>,
    pub client_id: Option<i64>,
    /// Имя на случай, если клиента уберут.
    pub client: String,
    /// Метка чата: переживает его повторное открытие из папки.
    pub tag: String,
}

pub(crate) fn cost(value: &Value) -> Option<f64> {
    value.as_f64().filter(|usd| (0.0..MAX_COST).contains(usd))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub usd: f64,
    pub count: u32,
    /// Запросы без цены: в `usd` их нет.
    pub unknown: u32,
}

impl Sum {
    fn add(&mut self, usd: Option<f64>) {
        self.count += 1;
        match usd {
            Some(usd) => self.usd += usd,
            None => self.unknown += 1,
        }
    }

    /// Неполная сумма не выдаётся за полную.
    pub fn money(&self) -> String {
        if self.count > 0 && self.count == self.unknown {
            return "без цены".into();
        }
        let from = if self.unknown > 0 { "от " } else { "" };
        if self.usd > 0.0 && self.usd < 0.005 {
            format!("{from}<$0.01")
        } else {
            format!("{from}${:.2}", self.usd)
        }
    }
}

/// Кому записать расход.
#[derive(Clone)]
pub struct Meter {
    store: Arc<Store>,
    entry: Entry,
}

impl Meter {
    pub fn chat(store: &Arc<Store>, chat_id: i64) -> Self {
        let mut meter = Self { store: store.clone(), entry: Entry::default() };
        let tagged = store.edit_chat(chat_id, |chat| {
            if chat.tag.is_empty() {
                chat.tag = new_id(chat_id);
            }
            (chat.tag.clone(), chat.client_id)
        });
        match tagged {
            Ok((tag, client_id)) => {
                meter.entry.tag = tag;
                meter.owned_by(client_id);
            }
            Err(error) => tracing::warn!(error = format!("{error:#}"), "расход без чата"),
        }
        meter
    }

    /// Запрос не из чата: темы, расписание, диктовка до первого сообщения.
    pub fn client(store: &Arc<Store>, client_id: Option<i64>) -> Self {
        let mut meter = Self { store: store.clone(), entry: Entry::default() };
        if let Some(id) = client_id {
            meter.owned_by(id);
        }
        meter
    }

    fn owned_by(&mut self, client_id: i64) {
        self.entry.client_id = Some(client_id);
        self.entry.client = self.store.client(client_id).map(|client| client.name).unwrap_or_default();
    }

    /// Пусто у расходов не из чата.
    pub(crate) fn tag(&self) -> &str {
        &self.entry.tag
    }

    pub(crate) fn charge(&self, kind: Kind, model: &str, service: &str) -> Charge {
        let reference = new_id(0);
        let entry = self.entry(kind, model, service);
        record(&self.store, &reference, &entry);
        Charge(Some((self.store.clone(), reference, entry)))
    }

    /// Дописывает цену заказа, сделанного раньше.
    pub(crate) fn settle(&self, reference: &str, kind: Kind, model: &str, service: &str, usd: Option<f64>) {
        record(&self.store, reference, &Entry { usd, ..self.entry(kind, model, service) });
    }

    fn entry(&self, kind: Kind, model: &str, service: &str) -> Entry {
        let at = Local::now().timestamp();
        Entry { at, kind, model: model.into(), service: service.into(), ..self.entry.clone() }
    }
}

fn record(store: &Store, reference: &str, entry: &Entry) {
    if let Err(error) = store.record_spend(reference, entry) {
        tracing::warn!(error = format!("{error:#}"), "расход не записался");
    }
}

/// Записан без цены ещё до отправки: закрытое приложение и оборванный запрос из счёта не выпадают.
pub(crate) struct Charge(Option<(Arc<Store>, String, Entry)>);

impl Charge {
    /// Для запроса без счётчика: так бывает только в тестах.
    pub(crate) fn none() -> Self {
        Self(None)
    }

    pub(crate) fn price(&mut self, usd: Option<f64>) {
        if let (Some((store, reference, entry)), Some(usd)) = (&mut self.0, usd) {
            entry.usd = Some(usd);
            record(store, reference, entry);
        }
    }

    /// Повторная запись под тем же номером только дописывает цену.
    pub(crate) fn name(&mut self, reference: String) {
        if let Some((store, own, _)) = &mut self.0 {
            if let Err(error) = store.rename_spend(own, &reference) {
                tracing::warn!(error = format!("{error:#}"), "расход не переименовался");
            }
            *own = reference;
        }
    }

    /// Отказ, который точно ничего не стоил.
    pub(crate) fn free(self) {
        if let Some((store, reference, _)) = self.0
            && let Err(error) = store.forget_spend(&reference)
        {
            tracing::warn!(error = format!("{error:#}"), "расход не убрался");
        }
    }
}

/// «1 запрос», «3 запроса», «13 запросов».
pub fn requests(n: u32) -> String {
    let word = match (n % 10, n % 100) {
        (_, 11..=14) => "запросов",
        (1, _) => "запрос",
        (2..=4, _) => "запроса",
        _ => "запросов",
    };
    format!("{n} {word}")
}

/// Расходы одного чата по видам, самые дорогие сверху.
pub fn by_kind(entries: &[Entry]) -> (Sum, Vec<(Kind, Sum)>) {
    let mut total = Sum::default();
    let mut kinds: BTreeMap<Kind, Sum> = BTreeMap::new();
    for entry in entries {
        total.add(entry.usd);
        kinds.entry(entry.kind).or_default().add(entry.usd);
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by(|a, b| b.1.usd.total_cmp(&a.1.usd));
    (total, kinds)
}

pub struct Line {
    pub kind: Kind,
    pub model: String,
    pub service: String,
    pub sum: Sum,
}

pub struct Owner {
    /// Различает одноимённых; `None` у расходов без клиента.
    pub id: Option<i64>,
    /// Пусто у расходов, не привязанных к клиенту, и у убранного клиента.
    pub client: Option<Client>,
    pub name: String,
    /// Название и сумма, самые дорогие сверху.
    pub chats: Vec<(String, Sum)>,
    /// Сколько чатов из них ещё на месте.
    pub count: usize,
    pub sum: Sum,
}

#[derive(Default)]
pub struct Report {
    pub total: Sum,
    pub today: Sum,
    pub lines: Vec<Line>,
    pub owners: Vec<Owner>,
}

fn day(at: i64) -> Option<NaiveDate> {
    Local.timestamp_opt(at, 0).single().map(|at| at.date_naive())
}

/// Расходы за месяц, в котором лежит `month`.
pub fn report(
    entries: &[Entry],
    chats: &[Chat],
    clients: &[Client],
    month: NaiveDate,
    today: NaiveDate,
) -> Report {
    let mut report = Report::default();
    let mut lines: BTreeMap<(Kind, &str, &str), Sum> = BTreeMap::new();
    // Внутри клиента расходы складываются по метке: у двух чатов бывает одно название.
    type Chats = BTreeMap<String, (String, Sum)>;
    // Номера клиентов не переиспользуются, а имя меняется и повторяется.
    let mut owners: BTreeMap<Option<i64>, (&str, Sum, Chats)> = BTreeMap::new();
    for entry in entries {
        let Some(date) = day(entry.at) else { continue };
        if date == today {
            report.today.add(entry.usd);
        }
        if (date.year(), date.month()) != (month.year(), month.month()) {
            continue;
        }
        report.total.add(entry.usd);
        lines.entry((entry.kind, &entry.model, &entry.service)).or_default().add(entry.usd);
        let chat = chats.iter().find(|chat| !entry.tag.is_empty() && chat.tag == entry.tag);
        let id = chat.map(|chat| chat.client_id).or(entry.client_id);
        let (tag, title) = match chat {
            Some(chat) if !chat.title.is_empty() => (chat.tag.as_str(), chat.title.as_str()),
            Some(chat) => (chat.tag.as_str(), "Без названия"),
            None if entry.tag.is_empty() => ("", "Не из чата"),
            None => ("-", "Удалённые чаты"),
        };
        let (name, sum, own) = owners.entry(id).or_default();
        *name = &entry.client;
        sum.add(entry.usd);
        own.entry(tag.into()).or_insert_with(|| (title.into(), Sum::default())).1.add(entry.usd);
    }
    report.lines = lines
        .into_iter()
        .map(|((kind, model, service), sum)| Line { kind, model: model.into(), service: service.into(), sum })
        .collect();
    // Строки без единой цены уходят вниз.
    let rank = |sum: &Sum| (sum.count == sum.unknown, -sum.usd);
    let order = |a: &Sum, b: &Sum| rank(a).partial_cmp(&rank(b)).unwrap_or(std::cmp::Ordering::Equal);
    report.lines.sort_by(|a, b| order(&a.sum, &b.sum));
    report.owners = owners
        .into_iter()
        .map(|(id, (gone, sum, chats))| {
            let client = clients.iter().find(|client| Some(client.id) == id).cloned();
            let name = match &client {
                Some(client) => client.name.clone(),
                None if gone.is_empty() => "Без клиента".into(),
                None => gone.into(),
            };
            let count = chats.keys().filter(|tag| !matches!(tag.as_str(), "" | "-")).count();
            let mut chats: Vec<_> = chats.into_values().collect();
            chats.sort_by(|a, b| order(&a.1, &b.1));
            Owner { id, client, name, chats, count, sum }
        })
        .collect();
    report.owners.sort_by(|a, b| order(&a.sum, &b.sum));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_request_stays_in_the_month_and_is_not_shown_as_priced() {
        let root = std::env::temp_dir().join(format!("lasysmm-spend-{}", std::process::id()));
        let store = Arc::new(Store::open(root.clone()).unwrap());
        let client = store.add_client("Петля").unwrap();
        let chat = store.add_chat(client.id, Default::default(), "Шарф").unwrap();
        let meter = Meter::chat(&store, chat);

        meter.charge(Kind::Images, "Nano", "url").price(Some(0.25));
        // Остановили посреди ответа: цена так и не пришла.
        let _stopped = meter.charge(Kind::Agent, "Gemini", "url");
        meter.charge(Kind::Agent, "Gemini", "url").free();
        // Видео: цена приходит позже под тем же номером и не заводит второй строки.
        meter.charge(Kind::Video, "Omni", "url").name("video:job".into());
        for usd in [None, Some(1.0), None] {
            meter.settle("video:job", Kind::Video, "Omni", "url", usd);
        }
        // Сервис повторил номер заказа: первый заказ и его цена не пропадают.
        meter.charge(Kind::Video, "Omni", "url").name("video:job".into());
        meter.settle("video:job", Kind::Video, "Omni", "url", Some(1.0));
        store.delete_chat(chat).unwrap();

        let entries = store.spent().unwrap();
        let today = Local::now().date_naive();
        let report = report(&entries, &[], &store.clients().unwrap(), today, today);
        assert_eq!(report.total, Sum { usd: 2.25, count: 4, unknown: 1 });
        assert_eq!(report.total.money(), "от $2.25");
        assert_eq!(report.owners[0].name, "Петля");
        assert_eq!(report.owners[0].chats[0].0, "Удалённые чаты");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_made_up_price_is_not_counted() {
        for bad in [serde_json::json!(-1), serde_json::json!(1e12), serde_json::json!("5")] {
            assert_eq!(cost(&bad), None, "{bad}");
        }
        assert_eq!(cost(&serde_json::json!(0)), Some(0.0));
    }
}
