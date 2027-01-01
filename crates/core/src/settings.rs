use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;

use anyhow::{Result, bail};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::store::write_whole;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub services: Vec<Service>,
    pub agent: Option<Model>,
    pub images: Option<Model>,
    /// Вида здесь нет — рисует общая модель для картинок.
    pub images_by: BTreeMap<ImageKind, Model>,
    /// Модель картинок выбрана в чате и фото не принимает.
    #[serde(skip)]
    pub is_images_blind: bool,
    pub video: Option<Model>,
    pub music: Option<Model>,
    /// Разбирает надиктованное.
    pub voice: Option<Model>,
    pub search: Search,
    /// Агент, который отвечает в чате. Поиск, темы и память всё равно делает `agent`.
    pub acp: Option<AcpKind>,
    /// Модель самого агента; нет записи — решает он.
    pub acp_models: BTreeMap<AcpKind, AcpModel>,
    /// Выключено — в расписании напоминания, посты человек выкладывает сам.
    pub publishes: bool,
    /// Выключено — из разговоров ничего само не запоминается.
    pub forgets: bool,
    /// Адрес своего сервера публикации.
    pub server: Option<String>,
    pub theme: Theme,
    pub last_client: Option<i64>,
    /// Ширина панелей, если её меняли.
    pub side_width: Option<f32>,
    pub chat_width: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    pub name: String,
    /// Он же имя ключа в хранилище: поменялся адрес — старый ключ на новый не уйдёт.
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub service: String,
    pub id: String,
    pub name: String,
}

/// Модели, выбранные в чате. Пусто — как в настройках.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Models {
    pub images: Option<Model>,
    /// Та же, что для картинок, если она принимает фото.
    pub edit: Option<Model>,
    pub video: Option<Model>,
    pub music: Option<Model>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageKind {
    Photo,
    Illustration,
    Art,
    Poster,
    Edit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Search {
    /// Ищет сам сервис модели.
    #[default]
    Usual,
    Brave,
    Exa,
}

impl Search {
    pub fn key_name(self) -> Option<&'static str> {
        match self {
            Self::Usual => None,
            Self::Brave => Some("search:brave"),
            Self::Exa => Some("search:exa"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpModel {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpKind {
    Claude,
    Codex,
    Antigravity,
    Grok,
    Muse,
}

impl AcpKind {
    pub const ALL: [Self; 5] = [Self::Claude, Self::Codex, Self::Antigravity, Self::Grok, Self::Muse];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Grok => "Grok",
            Self::Muse => "Muse",
        }
    }

    pub(crate) fn program(self) -> &'static str {
        match self {
            Self::Claude => "npx",
            Self::Codex => "codex-acp",
            Self::Antigravity => "agy",
            Self::Grok => "grok",
            Self::Muse => "muse",
        }
    }
}

impl Settings {
    pub fn load(root: &Path) -> Self {
        let read = std::fs::read(root.join("settings.json")).ok();
        let mut settings: Self =
            read.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        // Адрес прежнего сервера ещё нужен для постов, которые уже ждут там.
        settings.publishes &= settings.server.as_deref() == Some(cloud().as_str());
        settings
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        write_whole(&root.join("settings.json"), &serde_json::to_vec_pretty(self)?)
    }
}

/// Другой адрес нужен проверкам; в выпуске ключ уходит только самому сервису.
pub(crate) fn address(name: &str, real: &str) -> String {
    if cfg!(debug_assertions) { std::env::var(name).unwrap_or_else(|_| real.into()) } else { real.into() }
}

pub fn cloud() -> String {
    address("LASYSMM_CLOUD_URL", "https://lasysmm.alex-oleshkevich7377.workers.dev")
}

pub fn openrouter() -> String {
    address("LASYSMM_OPENROUTER_URL", "https://openrouter.ai/api/v1")
}

impl Settings {
    pub fn image_model(&self, kind: ImageKind, has_photos: bool) -> Option<&Model> {
        if self.is_images_blind && (has_photos || kind == ImageKind::Edit) {
            return self.images_by.get(&ImageKind::Edit);
        }
        self.images_by.get(&kind).or(self.images.as_ref())
    }

    /// Настройки для одного чата. Модель убранного сервиса не в счёт.
    pub fn with(&self, chosen: &Models) -> Self {
        let own = |model: &Option<Model>| {
            model.clone().filter(|model| self.services.iter().any(|service| service.url == model.service))
        };
        let mut settings = self.clone();
        settings.video = own(&chosen.video).or(settings.video);
        settings.music = own(&chosen.music).or(settings.music);
        if let Some(images) = own(&chosen.images) {
            settings.is_images_blind = chosen.edit.is_none();
            // Та же модель могла стоять и в настройках: фото она не примет и оттуда.
            let edit = own(&chosen.edit).or_else(|| {
                self.image_model(ImageKind::Edit, true)
                    .filter(|model| (&model.service, &model.id) != (&images.service, &images.id))
                    .cloned()
            });
            settings.images = Some(images);
            settings.images_by = edit.map(|model| (ImageKind::Edit, model)).into_iter().collect();
        }
        settings
    }

    /// Обычный поиск умеет только OpenRouter: другой сервис может молча его не выполнить, и модель сочинит ответ.
    pub fn has_usual_search(&self) -> bool {
        self.agent.as_ref().is_some_and(|model| model.service == openrouter())
    }
}

/// Ключ уходит только по https или внутри своей сети.
pub fn service_url(text: &str) -> Result<String> {
    let text = text.trim().trim_end_matches('/');
    let with_scheme = if text.contains("://") {
        text.to_owned()
    } else if is_local(text.split(['/', ':']).next().unwrap_or_default()) {
        format!("http://{text}")
    } else {
        format!("https://{text}")
    };
    let Ok(url) = Url::parse(&with_scheme) else {
        bail!("Такого адреса не бывает");
    };
    let host = url.host_str().unwrap_or_default();
    match url.scheme() {
        "https" => {}
        "http" if is_local(host) => {}
        "http" => bail!("Нужен https: иначе ключ уйдёт открытым текстом"),
        _ => bail!("Такого адреса не бывает"),
    }
    if host.is_empty() || !url.username().is_empty() || url.password().is_some() {
        bail!("Такого адреса не бывает");
    }
    Ok(with_scheme)
}

fn is_local(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".local") {
        return true;
    }
    match host.trim_matches(['[', ']']).parse() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{ImageKind, Model, Models, Service, Settings, cloud, service_url};

    #[test]
    fn прежний_сервер_остаётся_для_ожидающих_постов() {
        let root = std::env::temp_dir().join(format!("lasysmm-publishing-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut settings =
            Settings { server: Some("https://old.example".into()), publishes: true, ..Settings::default() };
        settings.save(&root).unwrap();
        let legacy = Settings::load(&root);
        assert_eq!(legacy.server, settings.server);
        assert!(!legacy.publishes);

        settings.server = Some(cloud());
        settings.save(&root).unwrap();
        assert!(Settings::load(&root).publishes);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_image_kind_without_its_own_model_uses_the_common_one() {
        let model = |id: &str| Model { id: id.into(), ..Model::default() };
        let mut settings = Settings { images: Some(model("common")), ..Settings::default() };
        settings.images_by.insert(ImageKind::Edit, model("editor"));
        let saved = serde_json::to_vec(&settings).unwrap();
        let settings: Settings = serde_json::from_slice(&saved).unwrap();
        assert_eq!(settings.image_model(ImageKind::Edit, false).unwrap().id, "editor");
        assert_eq!(settings.image_model(ImageKind::Art, false).unwrap().id, "common");
    }

    #[test]
    fn a_choice_in_a_chat_covers_the_settings_only_where_it_can_work() {
        let model = |service: &str, id: &str| {
            Some(Model { service: service.into(), id: id.into(), ..Model::default() })
        };
        let mut settings = Settings {
            services: vec![Service { url: "here".into(), ..Service::default() }],
            agent: model("here", "agent"),
            images: model("here", "common"),
            video: model("here", "video"),
            ..Settings::default()
        };
        settings.images_by.extend(model("here", "poster").map(|model| (ImageKind::Poster, model)));
        settings.images_by.extend(model("here", "editor").map(|model| (ImageKind::Edit, model)));
        assert_eq!(settings.with(&Models::default()), settings);

        let mut chosen =
            Models { images: model("here", "new"), video: model("gone", "dear"), ..Models::default() };
        let mixed = settings.with(&chosen);
        assert_eq!((&mixed.agent, &mixed.video), (&settings.agent, &settings.video));
        assert_eq!(mixed.image_model(ImageKind::Poster, false).unwrap().id, "new");
        assert_eq!(mixed.image_model(ImageKind::Poster, true).unwrap().id, "editor");
        assert_eq!(mixed.image_model(ImageKind::Edit, true).unwrap().id, "editor");
        let bare = Settings { images: None, images_by: Default::default(), ..settings.clone() };
        assert_eq!(bare.with(&chosen).image_model(ImageKind::Photo, true), None);
        let same = Settings { images: chosen.images.clone(), ..bare };
        assert_eq!(same.with(&chosen).image_model(ImageKind::Edit, true), None);
        chosen.edit = chosen.images.clone();
        assert_eq!(settings.with(&chosen).image_model(ImageKind::Edit, true).unwrap().id, "new");
    }

    #[test]
    fn a_key_never_goes_over_open_http_outside_the_local_network() {
        assert_eq!(service_url("openrouter.ai/api/v1/").unwrap(), "https://openrouter.ai/api/v1");
        assert_eq!(service_url("192.168.1.20:8000/v1").unwrap(), "http://192.168.1.20:8000/v1");
        for bad in ["http://example.com/v1", "http://8.8.8.8", "ftp://a.b", "https://u:p@a.b", ""] {
            assert!(service_url(bad).is_err(), "{bad}");
        }
    }
}
