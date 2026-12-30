use anyhow::{Context, Result};

type Skill = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

macro_rules! skill {
    ($name:literal $(, $file:literal)*) => {
        (
            $name,
            include_str!(concat!("../skills/", $name, "/SKILL.md")),
            &[$(($file, include_str!(concat!("../skills/", $name, "/references/", $file, ".md")))),*],
        )
    };
}

const SKILLS: &[Skill] = &[
    skill!(
        "image",
        "golden-rules",
        "creative-direction",
        "de-slop",
        "editing",
        "ecommerce",
        "food-beverage",
        "fashion-editorial",
        "portrait-cinema",
        "poster-illustration"
    ),
    skill!(
        "video",
        "dramaturgy",
        "universal-rules",
        "camera-lighting-vocabulary",
        "patterns-and-genres",
        "retention"
    ),
    skill!("lighting-direction"),
    skill!("ig-reel"),
    skill!("ig-story"),
    skill!("carousel-writer", "architecture", "slide-craft", "examples"),
    skill!("editing-montage"),
    skill!("music-supervision-scoring"),
    skill!("viral-hooks", "hook-archetypes", "hook-tactics", "hook-anti-patterns", "three-layer-hook"),
    skill!("caption-writer", "first-line", "formats", "frameworks", "examples", "platforms"),
    skill!("humanizer-ru"),
];

/// `image` или файл, на который скилл ссылается: `image/editing`.
pub fn open(name: &str) -> Result<String> {
    let (skill, file) = name.split_once('/').unwrap_or((name, ""));
    let file = file.trim_start_matches("references/").trim_end_matches(".md");
    let text = SKILLS
        .iter()
        .find(|(known, ..)| *known == skill)
        .and_then(|(_, text, files)| match file {
            "" => Some(*text),
            _ => files.iter().find(|(known, _)| *known == file).map(|(_, text)| *text),
        })
        .with_context(|| format!("скилла «{name}» нет, есть: {}", names("").join(", ")))?;
    let files = names(&format!("{skill}/"));
    if files.is_empty() {
        return Ok(text.to_owned());
    }
    Ok(format!("{text}\n\nФайлы этого скилла для open_skill: {}", files.join(", ")))
}

fn names(start: &str) -> Vec<String> {
    SKILLS
        .iter()
        .flat_map(|(skill, _, files)| {
            std::iter::once((*skill).to_owned())
                .chain(files.iter().map(move |(file, _)| format!("{skill}/{file}")))
        })
        .filter(|name| name.starts_with(start))
        .collect()
}
