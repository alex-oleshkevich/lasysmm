use serde::{Deserialize, Serialize};

use crate::settings::{Model, Models};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Client {
    pub id: i64,
    /// Вся работа по клиенту: файлы человека, about.md, готовые посты, а в `.lasysmm` — служебное.
    pub folder: std::path::PathBuf,
    pub name: String,
    pub color: u32,
    pub avatar: Option<String>,
    /// Имя в Инстаграме без «@», только для показа.
    pub handle: String,
    /// Аккаунт, куда выходят посты.
    pub account: Option<Account>,
    /// Пишет только человек: агент и страницы из сети этот текст не меняют.
    pub instructions: String,
    pub topics: Vec<Topic>,
    pub topics_day: Option<chrono::NaiveDate>,
    pub rejected_topics: Vec<String>,
    /// Имя уже выбрано: дальше его меняет только человек.
    pub is_named: bool,
    /// Недописанное в новом чате: самого чата ещё нет.
    pub draft: Draft,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub id: String,
    pub username: String,
    pub can_publish: bool,
}

/// Утверждённый комплект: выйдет именно он, что бы ни меняли в чате потом.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kit {
    pub post_id: String,
    /// Метка отправки: по ней видно, какой из комплектов дошёл до сервера.
    pub rev: String,
    pub version: u32,
    /// Метка утверждённой сборки: у коллеги под тем же номером могла быть другая картинка.
    pub build: String,
    pub caption: String,
    pub comment: String,
    pub account: Account,
    pub at: i64,
    /// Выложит сам человек: в это время придёт напоминание.
    pub is_manual: bool,
}

impl Kit {
    /// У поста, утверждённого до появления меток, сверять нечего.
    pub fn is_of(&self, version: &Version) -> bool {
        self.build.is_empty() || self.build == version.key
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trouble {
    pub text: String,
    pub needs_login: bool,
    pub is_late: bool,
    /// Сервер отвечает, но такого поста у него нет.
    pub is_lost: bool,
    /// Срок прошёл, а сервер молчит.
    pub is_silent: bool,
    /// Команда ушла в Инстаграм, а вышел ли пост, сервер не узнал. Второй раз выкладывает только человек.
    pub is_unknown: bool,
    /// Пора выкладывать самому.
    pub is_due: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    #[default]
    None,
    Waiting,
    Done,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Topic {
    pub title: String,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Post,
    Carousel,
    Story,
    Reel,
}

impl Format {
    pub fn title(self) -> &'static str {
        match self {
            Self::Post => "Пост",
            Self::Carousel => "Карусель",
            Self::Story => "Сторис",
            Self::Reel => "Reels",
        }
    }

    pub fn size(self) -> (u32, u32) {
        match self {
            Self::Post | Self::Carousel => (1080, 1350),
            Self::Story | Self::Reel => (1080, 1920),
        }
    }

    pub fn has_caption(self) -> bool {
        self != Self::Story
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Draft,
    Scheduled,
    Published,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    #[default]
    Post,
    /// Разведка клиента. Один на клиента, в списке чатов не виден.
    About,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub id: i64,
    pub client_id: i64,
    pub kind: ChatKind,
    pub title: String,
    /// По ней расходы находят свой чат. Пусто, пока платных запросов не было.
    pub tag: String,
    /// Имя папки в `posts`. Пусто, пока у чата нет готовой версии.
    pub folder: String,
    /// Этот же ключ лежит меткой в папке поста: по нему её узнают под любым именем.
    pub post_key: String,
    /// Номер, который уже был у утверждённой версии: новой картинке он не достанется, даже если сама версия не приехала.
    pub last_version: u32,
    pub messages: Vec<Message>,
    /// Столько первых сообщений пришло вместе с папкой: просьбами человека они не считаются.
    pub foreign: usize,
    /// На столько первых сообщений человека агент уже ответил.
    pub answered: usize,
    /// Платный заказ, о котором приложение спросило, или согласие на него, пока заказ не ушёл.
    pub asked: Option<Asked>,
    /// Столько первых сообщений память уже разобрала.
    pub noted: usize,
    /// Когда в чате последний раз писали. Ноль — чат старше памяти, прошлое в нём не разбирается.
    pub said_at: i64,
    /// Когда из него последний раз просили модель выписать факты.
    pub noted_at: i64,
    /// Прежняя граница разбора на время запроса: к ней возвращаются, если сервис отказал до ответа.
    pub noting: usize,
    /// Сколько разборов подряд сервис сорвал своей ошибкой. Новые слова человека возвращают счёт к одному, удачный разбор — к нулю.
    pub failed_notes: u32,
    /// Пост подтверждён к выпуску: разобрать сразу.
    pub is_released: bool,
    /// Отправлено приложением, а не набрано человеком.
    pub auto: Vec<Message>,
    /// Выписано, но ещё не записано в память.
    pub learned: Option<Learned>,
    pub caption: String,
    pub comment: String,
    pub version: Option<u32>,
    pub draft: Draft,
    pub busy: bool,
    pub status: Status,
    /// Время в карточке выпуска, пока её не подтвердили.
    pub release_at: Option<i64>,
    pub release_error: Option<String>,
    pub post_id: String,
    pub kit: Option<Kit>,
    /// Записан до отправки: ответ сервера мог потеряться, а пост уже принят.
    pub sent: Option<Kit>,
    /// Платная работа, после которой ответа ещё не было. При повторе она не заказывается заново.
    pub made: Vec<String>,
    /// Кому заказано видео, которое ещё не забрали: модель в чате уже могли сменить.
    pub video_by: Option<Model>,
    /// Адреса из поиска и с прочитанных страниц: их агент может открыть и позже.
    pub seen: Vec<String>,
    pub comment_status: CommentStatus,
    pub link: String,
    pub trouble: Option<Trouble>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Learned {
    pub client: Vec<String>,
    pub everyone: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub text: String,
    pub marks: Vec<Mark>,
    pub files: Vec<String>,
    /// Метки других версий: ждут, пока человек к ним вернётся.
    pub parked: Vec<(u32, Vec<Mark>)>,
    /// Остаётся и после отправки.
    pub models: Models,
}

/// Вызов инструмента целиком: после «да» уходит ровно то, о чём спросили.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Asked {
    pub question: String,
    pub tool: String,
    pub arguments: String,
    /// Сервис и модель: у другой и цена другая.
    pub model: String,
    /// Отпечаток исходных снимков: под тем же именем может оказаться другой.
    pub sources: String,
    /// Каким по счёту сообщением человек согласился: после следующего согласия уже нет.
    pub agreed_at: Option<usize>,
}

impl Chat {
    /// Название для человека: у чата из одних файлов своего ещё нет.
    pub fn name(&self) -> &str {
        if self.title.is_empty() { "Без названия" } else { &self.title }
    }

    /// Человек что-то сделал в чате. Всё, что было в старом чате до памяти, считается разобранным.
    pub fn stamp(&mut self) {
        if self.said_at == 0 {
            self.noted = self.messages.len();
        }
        self.said_at = chrono::Utc::now().timestamp();
    }

    /// Граница чужой переписки сдвигается вместе с сообщениями, иначе за неё попадут слова человека.
    pub fn drop_messages(&mut self, is_gone: impl Fn(&Message) -> bool) {
        self.foreign = self.messages.iter().take(self.foreign).filter(|message| !is_gone(message)).count();
        self.noted = self.messages.iter().take(self.noted).filter(|message| !is_gone(message)).count();
        self.noting = self.messages.iter().take(self.noting).filter(|message| !is_gone(message)).count();
        self.messages.retain(|message| !is_gone(message));
    }

    pub fn park_marks(&mut self) {
        let marks = std::mem::take(&mut self.draft.marks);
        if let Some(n) = self.version.filter(|_| !marks.is_empty()) {
            self.draft.parked.push((n, marks));
        }
    }

    pub fn open_version(&mut self, version: &Version) {
        self.show_version(version.n);
        if let Some((caption, comment)) = version.texts.clone() {
            (self.caption, self.comment) = (caption, comment);
        }
    }

    fn show_version(&mut self, n: u32) {
        if self.version == Some(n) {
            return;
        }
        self.park_marks();
        self.version = Some(n);
        if let Some(i) = self.draft.parked.iter().position(|(version, _)| *version == n) {
            self.draft.marks = self.draft.parked.remove(i).1;
        }
    }
}

impl Chat {
    /// Человек сам поправил текст. Правки подряд — одна запись, если агент не успел прочесть первую.
    pub fn rewrite(&mut self, part: Part, now: String) {
        let own = match part {
            Part::Caption => &mut self.caption,
            Part::Comment => &mut self.comment,
        };
        let was = std::mem::replace(own, now.clone());
        if was == now {
            return;
        }
        self.stamp();
        self.failed_notes = self.failed_notes.min(1);
        // У другой версии свой текст: правки двух версий в одну запись не складываются.
        let version = self.version;
        let is_same = |message: &Message| match message {
            Message::Edited { part: other, version: of, .. } => (*other, *of) == (part, version),
            _ => false,
        };
        let is_edit = |message: &&Message| matches!(message, Message::Edited { .. });
        let fresh = self.messages.iter().rev().take_while(is_edit).position(is_same);
        let fresh = fresh.filter(|_| !self.busy).map(|back| self.messages.len() - 1 - back);
        // Правка из присланной папки чужая: свою в неё не вливаем.
        // Разобранную памятью правку тоже: иначе новые слова она не увидит.
        let Some(at) = fresh.filter(|at| *at >= self.foreign.max(self.noted)) else {
            self.messages.push(Message::Edited { part, version, was, now });
            return;
        };
        if let Message::Edited { was, .. } = self.messages.remove(at)
            && was != now
        {
            self.messages.insert(at, Message::Edited { part, version, was, now });
        }
    }
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.marks.is_empty() && self.files.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub at_ms: Option<u64>,
    pub to_ms: Option<u64>,
    pub slide: Option<u32>,
    pub layer: Option<String>,
    pub text: String,
}

/// Строка хода работы: слова агента или сделанное приложением.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Line {
    Said(String),
    Did {
        did: String,
        #[serde(default)]
        failed: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Message {
    User {
        text: String,
        #[serde(default)]
        marks: Vec<Mark>,
        #[serde(default)]
        version: Option<u32>,
        #[serde(default)]
        files: Vec<String>,
    },
    /// Человек сам поправил текст поста.
    Edited {
        part: Part,
        #[serde(default)]
        version: Option<u32>,
        was: String,
        now: String,
    },
    Agent {
        text: String,
    },
    Steps {
        lines: Vec<Line>,
    },
    Ideas {
        ideas: Vec<Idea>,
        chosen: Option<usize>,
    },
    References {
        items: Vec<Reference>,
        chosen: Option<usize>,
    },
    Version {
        n: u32,
        note: String,
        /// Поправил человек, а не агент.
        #[serde(default)]
        by_hand: bool,
    },
    /// Агент переписал заполненный раздел. `other` — второй текст: прежний или, после возврата, новый.
    Rewritten {
        section: String,
        other: String,
        is_returned: bool,
        /// Текст из документа, пока обмен не закончен.
        #[serde(default)]
        kept: Option<String>,
    },
    /// Встречается только в старых чатах: раньше агент спрашивал, прежде чем менять документ.
    Proposal {
        section: String,
        text: String,
        accepted: Option<bool>,
    },
    Offer {
        text: String,
        fix: Fix,
    },
    /// Карточка выпуска. Всё, что в ней, живёт в самом чате.
    Release,
    Failure {
        text: String,
        fix: Fix,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Caption,
    Comment,
}

impl Part {
    pub fn title(self) -> &'static str {
        match self {
            Self::Caption => "Подпись",
            Self::Comment => "Первый комментарий",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fix {
    Retry,
    Settings,
    /// Ключ, счёт или поиск: другой раздел настроек.
    Connections,
    Publishing,
    Resume,
    Login,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Idea {
    pub title: String,
    pub scene: Scene,
    pub caption: String,
    pub comment: String,
    /// Папка с готовым превью внутри папки чата.
    pub dir: String,
}

/// Чужой снимок лежит отдельно от материалов клиента: берём приём, а не картинку.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reference {
    /// Имя файла в папке `references` чата.
    pub file: String,
    pub trick: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Version {
    pub n: u32,
    pub parent: Option<u32>,
    pub note: String,
    pub scene: Scene,
    /// Подпись и первый комментарий, с которыми версию оставили.
    #[serde(default)]
    pub texts: Option<(String, String)>,
    /// Отличает сборку от чужой с тем же номером.
    pub key: String,
    /// Удаляют только эти файлы: рядом человек мог положить свои.
    pub files: Vec<String>,
    /// Размер и отпечаток каждого файла из `files`: переписанный человеком не удаляют.
    #[serde(default)]
    pub stamps: Vec<(u64, u64)>,
    /// Утверждали в расписание: правки руками её не убирают.
    #[serde(default)]
    pub is_approved: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scene {
    pub format: Format,
    pub slides: Vec<Slide>,
    /// Куски ролика по порядку. Есть хотя бы один — это видео, а не кадры.
    pub clips: Vec<Clip>,
    pub subtitles: Vec<Subtitle>,
    pub subtitle_style: SubtitleStyle,
    pub music: Option<Music>,
}

impl Scene {
    pub fn is_video(&self) -> bool {
        !self.clips.is_empty()
    }

    /// Инстаграм откажет такой сборке уже после «Поставить в расписание», поэтому проверяем до неё.
    pub fn misfit(&self) -> Option<&'static str> {
        match (self.format, self.is_video(), self.slides.len()) {
            (Format::Reel, false, _) => Some("ролику нужны куски clips, снимок тоже может быть куском"),
            (Format::Post | Format::Carousel, true, _) => Some("видео бывает только в reel и story"),
            (Format::Carousel, _, 0 | 1) => Some("в карусели нужно хотя бы два кадра, для одного есть post"),
            (Format::Post | Format::Story, false, 2..) => {
                Some("здесь один кадр, для нескольких есть carousel")
            }
            _ => None,
        }
    }

    /// Что уходит в Инстаграм, по порядку.
    /// Повторный `id` внутри кадра правил бы два текста сразу.
    pub fn part_ids(&mut self) {
        crate::cut::number(&mut self.clips);
        for slide in &mut self.slides {
            for at in 1..slide.texts.len() {
                let (before, rest) = slide.texts.split_at_mut(at);
                let id = rest[0].id.clone();
                let mut n = 1;
                while before.iter().any(|text| text.id == rest[0].id) {
                    n += 1;
                    rest[0].id = format!("{id}-{n}");
                }
            }
        }
    }

    pub fn files(&self) -> Vec<String> {
        if self.is_video() {
            return vec!["video.mp4".into()];
        }
        (1..=self.slides.len()).map(|i| format!("{i}.jpg")).collect()
    }

    pub fn duration_ms(&self) -> u64 {
        self.clips.iter().map(Clip::length_ms).fold(0, u64::saturating_add)
    }
}

/// Кусок снятого ролика или неподвижный снимок. Время — внутри исходного файла.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clip {
    /// Различает одинаковые куски; 0 — номер ещё не дан.
    #[serde(skip_serializing_if = "is_unnumbered", deserialize_with = "number_or_none")]
    pub id: u32,
    pub file: String,
    pub from_ms: u64,
    pub to_ms: u64,
    pub volume: f32,
    pub focus_x: f32,
    pub focus_y: f32,
    pub zoom: f32,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            id: 0,
            file: String::new(),
            from_ms: 0,
            to_ms: 0,
            volume: 1.0,
            focus_x: 0.5,
            focus_y: 0.5,
            zoom: 1.0,
        }
    }
}

fn is_unnumbered(id: &u32) -> bool {
    *id == 0
}

/// Модель может прислать в `id` что угодно: это не повод отказывать в сборке.
fn number_or_none<'de, D: serde::Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
    let value = serde_json::Value::deserialize(from)?;
    Ok(value.as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0))
}

impl Clip {
    pub fn length_ms(&self) -> u64 {
        self.to_ms.saturating_sub(self.from_ms)
    }
}

/// Время — внутри готового ролика.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Subtitle {
    pub from_ms: u64,
    pub to_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubtitleStyle {
    pub y: f32,
    pub size: f32,
    pub font: String,
    pub color: String,
    pub box_color: Option<String>,
    /// Фраза коротко «выпрыгивает» при появлении.
    pub pop: bool,
}

impl Default for SubtitleStyle {
    fn default() -> Self {
        Self {
            y: 0.66,
            size: 0.065,
            font: "Montserrat".into(),
            color: "#ffffff".into(),
            box_color: None,
            pop: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Music {
    pub file: String,
    pub from_ms: u64,
    pub volume: f32,
    /// Известный темп двигает склейки на долю такта.
    pub bpm: Option<f32>,
}

impl Default for Music {
    fn default() -> Self {
        Self { file: String::new(), from_ms: 0, volume: 0.6, bpm: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Slide {
    /// Имя файла в материалах клиента.
    pub image: Option<String>,
    pub focus_x: f32,
    pub focus_y: f32,
    pub zoom: f32,
    pub background: String,
    pub shade: f32,
    pub texts: Vec<Text>,
}

impl Default for Slide {
    fn default() -> Self {
        Self {
            image: None,
            focus_x: 0.5,
            focus_y: 0.5,
            zoom: 1.0,
            background: "#f1f3f4".into(),
            shade: 0.0,
            texts: Vec::new(),
        }
    }
}

/// Место и размеры в долях ширины и высоты кадра, `x` и `y` — середина блока.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Text {
    pub id: String,
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub size: f32,
    pub font: String,
    pub color: String,
    pub align: Align,
    pub box_color: Option<String>,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            id: String::new(),
            text: String::new(),
            x: 0.5,
            y: 0.12,
            width: 0.86,
            size: 0.07,
            font: "Inter".into(),
            color: "#ffffff".into(),
            align: Align::Center,
            box_color: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

/// Рамка нашего слоя на готовом кадре, в долях.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layer {
    pub id: String,
    pub slide: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// У субтитров в ролике: когда слой на экране.
    pub from_ms: Option<u64>,
    pub to_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_saved_as_plain_text_still_open() {
        let saved = r#"["Нашёл шарф",{"did":"Поискал в сети"}]"#;
        let lines: Vec<Line> = serde_json::from_str(saved).unwrap();
        assert_eq!(
            lines,
            [Line::Said("Нашёл шарф".into()), Line::Did { did: "Поискал в сети".into(), failed: false }]
        );
    }

    #[test]
    fn edits_in_a_row_are_one_note_until_the_agent_may_have_read_it() {
        let mut chat = Chat { caption: "а".into(), ..Chat::default() };
        chat.rewrite(Part::Caption, "б".into());
        chat.rewrite(Part::Comment, "к".into());
        chat.rewrite(Part::Caption, "в".into());
        let edited = |part, was: &str, now: &str| Message::Edited {
            part,
            version: None,
            was: was.into(),
            now: now.into(),
        };
        assert_eq!(chat.messages, [edited(Part::Caption, "а", "в"), edited(Part::Comment, "", "к")]);
        chat.rewrite(Part::Caption, "а".into());
        assert_eq!(chat.messages, [edited(Part::Comment, "", "к")]);
        chat.version = Some(2);
        chat.rewrite(Part::Comment, "".into());
        let other =
            Message::Edited { part: Part::Comment, version: Some(2), was: "к".into(), now: "".into() };
        assert_eq!(chat.messages, [edited(Part::Comment, "", "к"), other]);
        chat.busy = true;
        chat.rewrite(Part::Comment, "ещё".into());
        assert_eq!(chat.messages.len(), 3);
        assert_eq!((chat.caption.as_str(), chat.comment.as_str()), ("а", "ещё"));
    }
}
