/// Разделы, с которых агент начинает. Человек волен переименовать, убрать и добавить свои.
pub const SECTIONS: [&str; 8] =
    ["Бизнес", "Товары", "Стиль", "Как говорит", "Посты", "Отзывы", "Конкуренты", "Даты"];
const NOT_YET: &str = "Ещё не смотрел";

pub fn blank(name: &str) -> String {
    let mut text = format!("# {name}\n");
    for section in SECTIONS {
        text += &format!("\n## {section}\n{NOT_YET}\n");
    }
    text
}

fn heading(line: &str) -> Option<&str> {
    line.strip_prefix("## ").map(str::trim)
}

fn is_same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub fn section(text: &str, name: &str) -> Option<String> {
    let mut lines = text.lines().skip_while(|line| !heading(line).is_some_and(|h| is_same(h, name)));
    lines.next()?;
    let body: Vec<&str> = lines.take_while(|line| heading(line).is_none()).collect();
    Some(body.join("\n").trim().to_owned())
}

/// Документ в три части: до раздела, сам раздел с заголовком и после него.
pub fn around(text: &str, name: &str) -> Option<(String, String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|line| heading(line).is_some_and(|h| is_same(h, name)))?;
    let rest = &lines[start + 1..];
    let end = start + 1 + rest.iter().position(|line| heading(line).is_some()).unwrap_or(rest.len());
    Some((lines[..start].join("\n"), lines[start..end].join("\n"), lines[end..].join("\n")))
}

/// Из пустого раздела возвращать нечего.
pub fn is_empty(body: &str) -> bool {
    let body = body.trim().trim_end_matches('.');
    body.is_empty() || body == NOT_YET || body == "Не нашёл" || body == "Пришлите удачные подписи, добавлю"
}

pub fn is_known(text: &str) -> bool {
    text.lines().filter_map(heading).any(|name| section(text, name).is_some_and(|body| !is_empty(&body)))
}

pub fn set_section(text: &str, name: &str, body: &str) -> String {
    // Заголовок второго уровня внутри текста расколол бы раздел надвое.
    let body: Vec<String> = body
        .trim()
        .lines()
        .map(|line| match heading(line) {
            Some(title) => format!("### {title}"),
            None => line.to_owned(),
        })
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut is_found = false;
    let mut is_inside = false;
    for line in text.lines() {
        if let Some(title) = heading(line) {
            is_inside = !is_found && is_same(title, name);
            if is_inside {
                is_found = true;
                out.push(line.to_owned());
                out.extend(body.iter().cloned());
                out.push(String::new());
                continue;
            }
        }
        if !is_inside {
            out.push(line.to_owned());
        }
    }
    if !is_found {
        if out.last().is_some_and(|line| !line.trim().is_empty()) {
            out.push(String::new());
        }
        out.push(format!("## {}", name.trim()));
        out.extend(body);
    }
    format!("{}\n", out.join("\n").trim_end())
}

/// Строки, которые добавил каждый, остаются, а то, что один из двоих убрал, уходит.
fn join(base: &str, first: &str, second: &str) -> String {
    let has = |text: &str, line: &str| text.lines().any(|other| other.trim() == line.trim());
    let kept = first.lines().filter(|line| !has(base, line) || has(second, line));
    let added = second.lines().filter(|line| !has(base, line) && !has(first, line));
    kept.chain(added).collect::<Vec<_>>().join("\n").trim().to_owned()
}

/// Человек и агент правили документ одновременно: остаётся работа обоих.
/// `None` — раздел, с которого начинали, из чужой правки пропал.
pub fn merge(base: &str, mine: &str, theirs: &str) -> Option<String> {
    let has = |text: &str, name: &str| text.lines().filter_map(heading).any(|other| is_same(other, name));
    let head = |text: &str| -> String {
        text.lines().take_while(|line| heading(line).is_none()).collect::<Vec<_>>().join("\n").trim().into()
    };
    if base.lines().filter_map(heading).any(|name| !has(theirs, name)) {
        return None;
    }
    let mut merged = mine.to_owned();
    if head(theirs) != head(base) {
        let start = mine.lines().position(|line| heading(line).is_some())?;
        let rest: Vec<&str> = mine.lines().skip(start).collect();
        // Название стоит первой строкой, поэтому начинаем с чужой правки: имя даёт агент.
        let head = join(&head(base), &head(theirs), &head(mine));
        merged = format!("{head}\n\n{}\n", rest.join("\n"));
    }
    for name in theirs.lines().filter_map(heading) {
        let (old, new) = (section(base, name), section(theirs, name)?);
        if old.as_ref() == Some(&new) {
            continue;
        }
        let ours = section(mine, name);
        let new = match (&old, &ours) {
            _ if ours == old => new,
            (Some(old), Some(ours)) => join(old, ours, &new),
            (None, Some(ours)) => join("", ours, &new),
            // Человек раздел удалил, агент его дополнил: работу агента не теряем.
            (_, None) => new,
        };
        merged = set_section(&merged, name, &new);
    }
    Some(merged)
}

pub fn set_title(text: &str, name: &str) -> String {
    match text.split_once('\n') {
        Some((first, rest)) if first.starts_with("# ") => format!("# {name}\n{rest}"),
        _ => format!("# {name}\n\n{text}"),
    }
}

/// «Запомни»: дописывает строку в раздел, ничего не трогая.
pub fn remember(text: &str, name: &str, rule: &str) -> String {
    let old = section(text, name).unwrap_or_default();
    let rule = format!("- {}", rule.trim().trim_start_matches("- "));
    if is_empty(&old) {
        set_section(text, name, &rule)
    } else {
        set_section(text, name, &format!("{old}\n{rule}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_and_the_agent_can_write_at_the_same_time() {
        let base = blank("Петля");
        let mine = set_section(&base, "Даты", "3 марта");
        let theirs = set_title(&set_section(&base, "Бизнес", "Вяжем."), "Петля и Ко");
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert!(merged.starts_with("# Петля и Ко\n"));
        assert_eq!(section(&merged, "Даты").unwrap(), "3 марта");
        assert_eq!(section(&merged, "Бизнес").unwrap(), "Вяжем.");
        let both =
            merge(&base, &format!("{mine}\nпо средам"), &set_section(&theirs, "Даты", "8 марта")).unwrap();
        assert_eq!(section(&both, "Даты").unwrap(), "3 марта\n\nпо средам\n8 марта");
        assert_eq!(section(&both, "Бизнес").unwrap(), "Вяжем.");
        let noted = base.replacen("# Петля\n", "# Петля\nпишем на вы\n", 1);
        assert!(merge(&base, &noted, &theirs).unwrap().starts_with("# Петля и Ко\nпишем на вы\n"));
        let mine = set_section(&base, "Съёмка", "По средам.");
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert_eq!(section(&merged, "Съёмка").unwrap(), "По средам.");
        assert_eq!(section(&merged, "Бизнес").unwrap(), "Вяжем.");
    }

    #[test]
    fn writing_one_section_keeps_everything_the_person_wrote() {
        let text = "# Петля\n@petlya.wool\n\n## Бизнес\nВяжем.\n\n## Съёмка\nПо средам, Оля.\n\n## Даты\nЕщё не смотрел\n";
        let new = set_section(text, "даты", "- 3 марта: день рождения\n## Ложный раздел\nхвост");
        assert_eq!(section(&new, "Съёмка").unwrap(), "По средам, Оля.");
        assert_eq!(section(&new, "Бизнес").unwrap(), "Вяжем.");
        assert!(section(&new, "Даты").unwrap().contains("### Ложный раздел\nхвост"));
        assert!(new.starts_with("# Петля\n@petlya.wool\n"));
        let added = set_section(&new, "Отзывы", "Не нашёл");
        assert_eq!(set_section(&added, "Отзывы", "Не нашёл"), added);
        assert_eq!(section(&remember(&added, "Как говорит", "на вы"), "Как говорит").unwrap(), "- на вы");
    }
}
