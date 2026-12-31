use std::time::Duration;

use reqwest::{Client, Method};
use serde_json::{Value, json};

use crate::store::Account;

const VERSION: &str = "v27.0";
const READ: &str = "instagram_basic,pages_show_list,pages_read_engagement,business_management";
const PUBLISH: &str = "instagram_content_publish,instagram_manage_comments";

#[derive(Clone, Debug, PartialEq)]
pub enum MetaError {
    /// Доступ отозван или истёк.
    Login,
    /// Можно попробовать ещё раз позже.
    Later(String),
    Refused(String),
}

impl MetaError {
    pub fn text(&self) -> String {
        match self {
            Self::Login => "Инстаграм просит войти заново".into(),
            Self::Later(text) | Self::Refused(text) => text.clone(),
        }
    }
}

type Answer<T> = Result<T, MetaError>;

pub struct Meta {
    http: Client,
    graph: String,
    dialog: String,
    app_id: String,
    app_secret: String,
    config_id: String,
    redirect: String,
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.into())
}

impl Meta {
    pub fn from_env(public_url: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: Client::builder().timeout(Duration::from_secs(60)).build()?,
            graph: env("GRAPH_URL", "https://graph.facebook.com"),
            dialog: env("DIALOG_URL", "https://www.facebook.com"),
            app_id: env("META_APP_ID", ""),
            app_secret: env("META_APP_SECRET", ""),
            config_id: env("META_CONFIG_ID", ""),
            redirect: format!("{public_url}/callback"),
        })
    }

    pub fn login_url(&self, state: &str, can_publish: bool) -> String {
        let scope = if can_publish { format!("{READ},{PUBLISH}") } else { READ.into() };
        // Новые приложения Meta принимают вместо списка прав номер конфигурации входа.
        let access = if self.config_id.is_empty() {
            ("scope", scope.as_str())
        } else {
            ("config_id", self.config_id.as_str())
        };
        let mut query = vec![
            ("client_id", self.app_id.as_str()),
            ("redirect_uri", &self.redirect),
            ("state", state),
            access,
            ("response_type", "code"),
        ];
        // Без этого конфигурация может вернуть ключ после «#», и `/callback` его не увидит.
        if !self.config_id.is_empty() {
            query.push(("override_default_response_type", "true"));
        }
        reqwest::Url::parse_with_params(&format!("{}/{VERSION}/dialog/oauth", self.dialog), query)
            .map(String::from)
            .unwrap_or_default()
    }

    async fn call(&self, method: Method, path: &str, token: &str, fields: &[(&str, &str)]) -> Answer<Value> {
        let url = format!("{}/{VERSION}/{path}", self.graph);
        let mut request = self.http.request(method.clone(), url);
        if !token.is_empty() {
            request = request.bearer_auth(token);
        }
        let request = if method == Method::GET {
            request.query(fields)
        } else {
            request.json(&fields.iter().copied().collect::<std::collections::HashMap<_, _>>())
        };
        let response = request.send().await.map_err(|_| MetaError::Later("Инстаграм не отвечает".into()))?;
        let is_ok = response.status().is_success();
        let answer: Value =
            response.json().await.map_err(|_| MetaError::Later("Инстаграм ответил непонятно".into()))?;
        if is_ok && answer.get("error").is_none() { Ok(answer) } else { Err(refusal(&answer["error"])) }
    }

    pub async fn accounts(&self, code: &str, can_publish: bool) -> Answer<Vec<Account>> {
        let short = self
            .call(
                Method::GET,
                "oauth/access_token",
                "",
                &[
                    ("client_id", &self.app_id),
                    ("client_secret", &self.app_secret),
                    ("redirect_uri", &self.redirect),
                    ("code", code),
                ],
            )
            .await?;
        let long = self
            .call(
                Method::GET,
                "oauth/access_token",
                "",
                &[
                    ("grant_type", "fb_exchange_token"),
                    ("client_id", &self.app_id),
                    ("client_secret", &self.app_secret),
                    ("fb_exchange_token", short["access_token"].as_str().unwrap_or_default()),
                ],
            )
            .await?;
        let pages = self
            .call(
                Method::GET,
                "me/accounts",
                long["access_token"].as_str().unwrap_or_default(),
                &[
                    ("fields", "access_token,instagram_business_account{id,username,profile_picture_url}"),
                    ("limit", "100"),
                ],
            )
            .await?;
        // Ключ страницы, взятый по долгому ключу, сам не истекает: продлевать нечего.
        Ok(pages["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|page| {
                let account = &page["instagram_business_account"];
                Some(Account {
                    id: account["id"].as_str()?.into(),
                    username: account["username"].as_str()?.into(),
                    picture: account["profile_picture_url"].as_str().unwrap_or_default().into(),
                    token: page["access_token"].as_str()?.into(),
                    can_publish,
                })
            })
            .collect())
    }

    pub async fn container(&self, account: &Account, fields: &[(&str, &str)]) -> Answer<String> {
        let made = self.call(Method::POST, &format!("{}/media", account.id), &account.token, fields).await?;
        id_of(&made)
    }

    pub async fn status(&self, account: &Account, container: &str) -> Answer<String> {
        let answer = self.call(Method::GET, container, &account.token, &[("fields", "status_code")]).await?;
        Ok(answer["status_code"].as_str().unwrap_or_default().into())
    }

    pub async fn publish(&self, account: &Account, container: &str) -> Answer<String> {
        let path = format!("{}/media_publish", account.id);
        let made = self.call(Method::POST, &path, &account.token, &[("creation_id", container)]).await?;
        id_of(&made)
    }

    pub async fn link(&self, account: &Account, media: &str) -> String {
        let found = self.call(Method::GET, media, &account.token, &[("fields", "permalink")]).await;
        found.ok().and_then(|found| found["permalink"].as_str().map(str::to_owned)).unwrap_or_default()
    }

    /// Пост вышел, а ответ потерялся: последние посты с такой же подписью.
    pub async fn same_caption(&self, account: &Account, caption: &str) -> Vec<String> {
        let path = format!("{}/media", account.id);
        let recent = self
            .call(Method::GET, &path, &account.token, &[("fields", "id,caption"), ("limit", "10")])
            .await
            .unwrap_or_default();
        recent["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|media| media["caption"].as_str().unwrap_or_default().trim() == caption.trim())
            .filter_map(|media| media["id"].as_str().map(str::to_owned))
            .collect()
    }

    pub async fn has_comment(&self, account: &Account, media: &str, text: &str) -> Answer<bool> {
        let path = format!("{media}/comments");
        let found =
            self.call(Method::GET, &path, &account.token, &[("fields", "text"), ("limit", "50")]).await?;
        Ok(found["data"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|comment| comment["text"].as_str().unwrap_or_default().trim() == text.trim()))
    }

    pub async fn comment(&self, account: &Account, media: &str, text: &str) -> Answer<()> {
        let path = format!("{media}/comments");
        self.call(Method::POST, &path, &account.token, &[("message", text)]).await.map(|_| ())
    }

    pub async fn discover(&self, account: &Account, username: &str) -> Answer<Value> {
        let fields = format!(
            "business_discovery.username({username}){{username,name,biography,website,followers_count,\
             media_count,media.limit(25){{caption,like_count,comments_count,media_type,media_url,\
             permalink,timestamp}}}}"
        );
        let found = self.call(Method::GET, &account.id, &account.token, &[("fields", &fields)]).await?;
        Ok(found.get("business_discovery").cloned().unwrap_or(json!({})))
    }
}

fn id_of(answer: &Value) -> Answer<String> {
    match answer["id"].as_str() {
        Some(id) => Ok(id.into()),
        None => Err(MetaError::Later("Инстаграм ответил непонятно".into())),
    }
}

fn refusal(error: &Value) -> MetaError {
    let text = error["error_user_msg"]
        .as_str()
        .or(error["message"].as_str())
        .unwrap_or("Инстаграм отказал без объяснений")
        .to_owned();
    match error["code"].as_i64().unwrap_or(0) {
        102 | 190 => MetaError::Login,
        1 | 2 | 4 | 17 | 32 | 341 | 613 => MetaError::Later(text),
        _ if error["is_transient"].as_bool() == Some(true) => MetaError::Later(text),
        _ => MetaError::Refused(text),
    }
}
