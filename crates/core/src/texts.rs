use std::sync::LazyLock;

use regex::Regex;

const MAX_CAPTION: usize = 2200;
const MAX_HASHTAGS: usize = 30;
const MAX_MENTIONS: usize = 20;

/// Задаёт код, а не модель: «да» на её собственные слова согласием не считается.
pub const VIDEO_QUESTION: &str = "Снять видео? Это платно.";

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

/// Сколько видео человек разрешил заказать. Уговорить модель на трату могла чужая страница,
/// поэтому при любом отрицании ответ — ноль, и человека спросят.
pub fn videos_allowed(said: &str, question: &str) -> usize {
    let said = said.to_lowercase();
    let words: Vec<&str> =
        said.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let has = |list: &[&str]| words.iter().any(|word| list.contains(word));
    if has(&["не", "нет", "нельзя", "незачем", "потом", "передумал", "передумала", "отмена", "стоп"])
    {
        return 0;
    }
    let verbs = ["сними", "снять", "сделай", "сгенерируй"];
    let asks = words.windows(2).any(|pair| verbs.contains(&pair[0]) && pair[1] == "видео");
    if asks || has(&["оживи", "оживить", "анимируй"]) {
        return 3;
    }
    let agrees = ["да", "ага", "угу", "давай", "ок", "конечно", "снимай", "можно"];
    let is_yes = !words.is_empty() && words.iter().all(|word| agrees.contains(word));
    usize::from(is_yes && question == VIDEO_QUESTION)
}

#[cfg(test)]
mod tests {
    use super::{VIDEO_QUESTION, problems, videos_allowed};

    #[test]
    fn a_paid_video_needs_the_persons_own_consent() {
        assert_eq!(videos_allowed("Оживи этот снимок", ""), 3);
        assert_eq!(videos_allowed("сними видео про шарф", ""), 3);
        assert_eq!(videos_allowed("Да, давай!", VIDEO_QUESTION), 1);
        for (said, question) in [
            ("не надо, оживи потом", ""),
            ("нет", VIDEO_QUESTION),
            ("да, но сначала поправь подпись", VIDEO_QUESTION),
            ("да", "Поправить подпись и снять видео?"),
            ("сгенерируй картинку", ""),
            ("собери ролик из этого видео", ""),
            ("", VIDEO_QUESTION),
        ] {
            assert_eq!(videos_allowed(said, question), 0, "{said}");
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
