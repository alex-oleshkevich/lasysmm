use std::sync::LazyLock;

use regex::Regex;

const MAX_CAPTION: usize = 2200;
const MAX_HASHTAGS: usize = 30;
const MAX_MENTIONS: usize = 20;

pub const VIDEO_QUESTION: &str = "Снять видео? Это платно.";
pub const IMAGE_QUESTION: &str = "Нарисовать картинку? Это платно.";
pub const EDIT_QUESTION: &str = "Изменить картинку? Это платно.";
pub const MUSIC_QUESTION: &str = "Сочинить музыку? Это платно.";
pub const OFFLINE: &str = "Нет связи, жду";
pub const NOT_ORDERED: &str = "Заказа не было, деньги не списаны.";

static TELLS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)не просто [^.!?\n]{2,60}[,—–-]\s*(?:а|но|это) ",
        r"(?i)это не (?:про|о|об) [^.!?\n]{2,60}[.,—–]\s*(?:это|а) (?:про|о|об)?",
        r"(?i)не столько [^.!?\n]{2,60},? сколько",
        r"(?i)(?:важно|стоит|следует|необходимо|нужно) (?:отметить|учесть|подчеркнуть|понимать|помнить)",
        r"(?i)давайте (?:разбер[её]мся|разбер[её]м|рассмотрим|посмотрим|погрузимся)",
        r"(?i)в (?:современном|сегодняшнем|динамично\S*)(?: \S+){0,2} мире|в наше время|в эпоху ",
        r"(?i)ни для кого не секрет|как известно",
        r"(?i)игра\S+ (?:ключевую|важную|решающую|немаловажную) роль",
        r"(?i)подвед[её]м итог|подводя итог|в заключение|главный вывод|в конечном сч[её]те",
        r"(?i)вот в ч[её]м дело|честно говоря|скажу честно|спойлер:",
        r"(?i)\bявля(?:ет|ют)ся|осуществля\S+|в рамках|на сегодняшний день",
        r"(?i)уникальн\S+|инновационн\S+|революционн\S+|непревзойд[её]нн\S+|настоящ\S+ (?:прорыв|находка)",
        r"(?i)открыва\S+ новые (?:горизонты|возможности)|неизгладимый след",
        r"(?i)окунитесь в|погрузитесь в|подарите себе|побалуйте себя|идеальн\S+ (?:выбор|решение)",
    ]
    .iter()
    .filter_map(|text| Regex::new(text).ok())
    .collect()
});

/// Что не так с подписью. Обороты, которые есть в документе клиента, штампом не считаются.
pub fn problems(caption: &str, comment: &str, about: &str) -> Vec<String> {
    let own = about.to_lowercase();
    let mut found: Vec<String> = Vec::new();
    for text in [caption, comment] {
        for tell in TELLS.iter().flat_map(|tell| tell.find_iter(text)) {
            let tell = tell.as_str().trim();
            if !own.contains(&tell.to_lowercase()) {
                found.push(format!("штамп «{tell}»"));
            }
        }
    }
    found.extend(limits(caption));
    found.dedup();
    found
}

/// Чего Инстаграм не примет.
pub fn limits(caption: &str) -> Vec<String> {
    let mut found = Vec::new();
    let length = caption.encode_utf16().count();
    if length > MAX_CAPTION {
        found.push(format!("в подписи {length} знаков, а можно {MAX_CAPTION}"));
    }
    let words = |mark: char| {
        caption.split_whitespace().filter(|word| word.starts_with(mark) && word.len() > 1).count()
    };
    if words('#') > MAX_HASHTAGS {
        found.push(format!("хештегов {}, а можно {MAX_HASHTAGS}", words('#')));
    }
    if words('@') > MAX_MENTIONS {
        found.push(format!("упоминаний {}, а можно {MAX_MENTIONS}", words('@')));
    }
    found
}

/// Согласие на платный заказ — только короткое «да» на вопрос приложения. По словам просьбы его не угадать:
/// «оживи подпись» — не про видео, а уговорить модель на трату могла и чужая страница.
pub fn agrees_to_pay(said: &str, question: &str) -> bool {
    let said = said.to_lowercase();
    // Вопросительный знак бывает разным, поэтому перечислены знаки, которые согласию не мешают.
    let is_plain = said.chars().all(|c| c.is_alphanumeric() || c.is_whitespace() || ",.!…)-—".contains(c));
    let mut words = said.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).peekable();
    let agrees = ["да", "ага", "угу", "давай", "ок", "конечно"];
    let own = match question {
        VIDEO_QUESTION => "снимай",
        IMAGE_QUESTION => "рисуй",
        EDIT_QUESTION => "меняй",
        MUSIC_QUESTION => "сочиняй",
        _ => return false,
    };
    is_plain && words.peek().is_some() && words.all(|word| word == own || agrees.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::{EDIT_QUESTION, IMAGE_QUESTION, MUSIC_QUESTION, VIDEO_QUESTION, agrees_to_pay, problems};

    #[test]
    fn a_paid_order_needs_a_plain_yes_to_the_apps_question() {
        for question in [VIDEO_QUESTION, IMAGE_QUESTION, EDIT_QUESTION, MUSIC_QUESTION] {
            assert!(agrees_to_pay("Да, давай!", question));
        }
        for (said, question) in [
            ("да", "Поправить подпись и снять видео?"),
            ("да", "Нарисовать картинку?"),
            ("рисуй", MUSIC_QUESTION),
            ("да, но сначала поправь подпись", VIDEO_QUESTION),
            ("не надо", VIDEO_QUESTION),
            ("оживи подпись", VIDEO_QUESTION),
            ("", VIDEO_QUESTION),
        ] {
            assert!(!agrees_to_pay(said, question), "{said}");
        }
    }

    #[test]
    fn a_cliche_is_a_problem_unless_the_client_says_so() {
        let caption = "Это не просто шарф, а тепло.";
        assert_eq!(problems(caption, "", "").len(), 1);
        assert!(problems(caption, "", "## Посты\nУ нас не просто шарф, а тепло рук").is_empty());
        assert!(problems("Вяжем сами. Два вечера на шарф.", "Есть белый.", "").is_empty());
        assert_eq!(problems(&"#шарф ".repeat(31), "", "").len(), 1);
    }
}
