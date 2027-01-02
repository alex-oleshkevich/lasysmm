use std::collections::{HashMap, HashSet};
use std::error::Error as StdError;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures::future::join_all;
use regex::Regex;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{LOCATION, USER_AGENT};
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use serde_json::{Value, json};

use crate::keys;
use crate::llm::{Llm, was_free};
use crate::settings::{Search, Settings, address};
use crate::spend::{Kind, Meter, cost};

pub const MAX_PICTURES: usize = 10;
const MAX_PAGE_BYTES: usize = 6 << 20;
const MAX_PICTURE_BYTES: usize = 25 << 20;
const MAX_PAGE_CHARS: usize = 40_000;
const MAX_REDIRECTS: usize = 6;
const MAX_LINKS: usize = 30;
const TIMEOUT: Duration = Duration::from_secs(30);
const OWN_NAME: &str = "lasysmm";
const BROWSER: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0 Safari/537.36";

struct Hit {
    title: String,
    url: String,
    text: String,
    picture: Option<String>,
}

pub struct Found {
    pub text: String,
    /// Только эти адреса дал поиск, остальные в тексте могла сочинить модель.
    pub links: Vec<String>,
}

pub struct Picture {
    pub page: String,
    pub bytes: Vec<u8>,
}

fn key(search: Search) -> Option<String> {
    keys::read(search.key_name()?).ok().flatten()
}

pub fn is_ready(settings: &Settings) -> bool {
    key(settings.search).is_some() || settings.has_usual_search()
}

#[cfg(test)]
fn retold(query: &str, text: &str, cited: Vec<String>) -> Found {
    retold_with(query, text, cited, &[])
}

fn retold_with(query: &str, text: &str, cited: Vec<String>, allowed: &[String]) -> Found {
    let mut links: Vec<String> = Vec::new();
    for link in cited {
        if addresses(&link).eq([link.as_str()]) && !is_echo(query, &link, allowed) && !links.contains(&link) {
            links.push(link);
        }
        if links.len() == MAX_LINKS {
            break;
        }
    }
    let note = if links.is_empty() {
        "Адресов страниц поиск не дал: открыть найденное нельзя, адреса из текста выше не проверены. Если страница нужна, скажи об этом человеку.".into()
    } else {
        format!("Открывать можно только эти страницы:\n{}", links.join("\n"))
    };
    Found { text: format!("{text}\n\n{note}"), links }
}

/// Сайт из запроса узнаём, даже если точки и косые в нём заменили.
fn is_echo(query: &str, address: &str, allowed: &[String]) -> bool {
    let plain = |text: &str| -> String {
        text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let Some((host, ..)) = target(address) else { return false };
    if host == "instagram.com" || allowed.iter().any(|known| known == &host) {
        return false;
    }
    let written = address.split_once("://").map_or(address, |(_, rest)| rest);
    let written = written.split(['/', '?', '#']).next().unwrap_or_default().trim_start_matches("www.");
    let query_plain = plain(query);
    targets(query).any(|named| named.0 == host)
        || [host.as_str(), written].iter().any(|site| query_plain.contains(&plain(site)))
}

pub async fn find(settings: &Settings, query: &str, meter: &Meter) -> Result<Found> {
    find_for(settings, query, meter, &[]).await
}

pub async fn find_for(settings: &Settings, query: &str, meter: &Meter, allowed: &[String]) -> Result<Found> {
    let Some(key) = key(settings.search) else {
        if !settings.has_usual_search() {
            bail!("поиск не подключён");
        }
        let (text, cited) = Llm::of(settings.agent.as_ref(), meter)?.search(query).await?;
        return Ok(retold_with(query, &text, cited, allowed));
    };
    let hits = ask(settings.search, &key, query, false, meter).await?;
    if hits.is_empty() {
        return Ok(Found { text: "Ничего не нашлось.".into(), links: Vec::new() });
    }
    let lines = hits.iter().map(|hit| format!("{}\n{}\n{}", hit.title, hit.url, hit.text));
    let text = lines.collect::<Vec<_>>().join("\n\n");
    let links = addresses(&text).map(str::to_owned).collect();
    Ok(Found { text, links })
}

pub async fn pictures(settings: &Settings, query: &str, meter: &Meter) -> Result<Vec<Picture>> {
    let found: Vec<(String, Option<String>)> = match key(settings.search) {
        Some(key) => {
            let hits = ask(settings.search, &key, query, true, meter).await?;
            hits.into_iter().map(|hit| (hit.url, hit.picture)).collect()
        }
        None => {
            let found =
                find(settings, &format!("{query}. Нужны страницы, на которых есть такие картинки"), meter)
                    .await?;
            if found.links.is_empty() {
                bail!("поиск не дал адресов страниц, картинки взять неоткуда");
            }
            found.links.into_iter().map(|page| (page, None)).collect()
        }
    };
    let loaded = join_all(found.into_iter().take(MAX_PICTURES).map(|(page, picture)| async move {
        let picture = match picture {
            Some(picture) => picture,
            None => read_page(&page).await.ok()?.pictures.into_iter().next()?,
        };
        Some(Picture { bytes: fetch_picture(&picture).await.ok()?, page })
    }));
    Ok(loaded.await.into_iter().flatten().collect())
}

async fn ask(
    search: Search,
    key: &str,
    query: &str,
    wants_pictures: bool,
    meter: &Meter,
) -> Result<Vec<Hit>> {
    let http = Client::builder().timeout(TIMEOUT).redirect(Policy::none()).build()?;
    let request = match search {
        Search::Usual | Search::Brave => {
            let path = if wants_pictures { "images/search" } else { "web/search" };
            http.get(format!(
                "{}/res/v1/{path}",
                address("LASYSMM_BRAVE_URL", "https://api.search.brave.com")
            ))
            .query(&[("q", query), ("count", "12")])
            .header("X-Subscription-Token", key)
        }
        Search::Exa => http
            .post(format!("{}/search", address("LASYSMM_EXA_URL", "https://api.exa.ai")))
            .header("x-api-key", key)
            .json(&json!({
                "query": query, "type": "auto", "numResults": 12, "contents": { "highlights": true }
            })),
    };
    let name = if search == Search::Exa { "Exa" } else { "Brave Search" };
    let mut charge = meter.charge(Kind::Search, "", name);
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            if error.is_connect() {
                charge.free();
            }
            bail!("поиск не отвечает");
        }
    };
    let refused = match response.status().as_u16() {
        200..=299 => None,
        401 | 403 => Some("ключ поиска не подошёл".to_owned()),
        402 | 429 => Some("у поиска кончились запросы".to_owned()),
        status => Some(format!("поиск ответил ошибкой {status}")),
    };
    if let Some(refused) = refused {
        if was_free(response.status()) {
            charge.free();
        }
        bail!(refused);
    }
    let answer: Value = response.json().await.map_err(|_| anyhow!("поиск ответил непонятно"))?;
    // Exa пишет цену в ответе, Brave не пишет.
    charge.price(cost(&answer["costDollars"]["total"]));
    Ok(hits(search, wants_pictures, &answer))
}

fn hits(search: Search, wants_pictures: bool, answer: &Value) -> Vec<Hit> {
    let items = match (search, wants_pictures) {
        (Search::Usual | Search::Brave, false) => &answer["web"]["results"],
        _ => &answer["results"],
    };
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    items
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| Hit {
            title: word(&item["title"]),
            url: word(&item["url"]),
            text: match search {
                Search::Usual | Search::Brave => plain(&word(&item["description"])),
                Search::Exa => item["highlights"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" … "),
            },
            picture: match search {
                Search::Usual | Search::Brave => item["properties"]["url"].as_str(),
                Search::Exa => item["image"].as_str(),
            }
            .map(str::to_owned),
        })
        .collect()
}

pub struct Page {
    pub url: String,
    pub title: String,
    pub description: String,
    pub text: String,
    pub pictures: Vec<String>,
    pub links: Vec<String>,
    pub colors: Vec<String>,
    pub fonts: Vec<String>,
}

/// Адрес выбирает модель, начитавшись чужих страниц, поэтому внутрь сети дороги нет.
pub async fn read_page(address: &str) -> Result<Page> {
    let (url, kind, bytes) = fetch(address, MAX_PAGE_BYTES).await?;
    if !kind.contains("html") && !kind.starts_with("text/") {
        bail!("это не страница, а {kind}");
    }
    Ok(page(&url, &decode(&kind, &bytes)))
}

pub async fn fetch_picture(address: &str) -> Result<Vec<u8>> {
    let (_, _, bytes) = fetch(address, MAX_PICTURE_BYTES).await?;
    Ok(bytes)
}

fn parse(address: &str) -> Option<Url> {
    let address = address.trim();
    Url::parse(&if address.contains("://") { address.into() } else { format!("https://{address}") }).ok()
}

/// Адрес таким, каким его откроет `fetch`: сайт, порт, путь и запрос.
fn target(address: &str) -> Option<(String, Option<u16>, String, Option<String>)> {
    let url = parse(address)?;
    let host = url.host_str()?.trim_start_matches("www.").to_owned();
    let is_plain = matches!(url.scheme(), "http" | "https") && url.username().is_empty();
    (is_plain && url.password().is_none() && host.contains('.')).then(|| {
        (host, url.port(), url.path().trim_end_matches('/').to_owned(), url.query().map(str::to_owned))
    })
}

fn is_utm_pair(pair: &str) -> bool {
    pair.split('=').next().unwrap_or("").to_ascii_lowercase().starts_with("utm_")
}

/// Все не-`utm_*` параметры должны совпадать; `utm_*` из `known` можно опускать, но новые или изменённые в `asked` запрещены.
fn query_matches(known: Option<&str>, asked: Option<&str>) -> bool {
    fn split(q: Option<&str>) -> (Vec<&str>, Vec<&str>) {
        let mut plain = Vec::new();
        let mut utm = Vec::new();
        for pair in q.into_iter().flat_map(|s| s.split('&')).filter(|s| !s.is_empty()) {
            if is_utm_pair(pair) {
                utm.push(pair);
            } else {
                plain.push(pair);
            }
        }
        (plain, utm)
    }
    let (known_plain, known_utm) = split(known);
    let (asked_plain, asked_utm) = split(asked);
    known_plain == asked_plain && asked_utm.iter().all(|pair| known_utm.contains(pair))
}

fn trim_url_token(mut s: &str) -> &str {
    // Отбрасываем текст и открывающую скобку перед схемой (`[текст](https://...`), не ломая `(...)` в пути.
    if let Some(scheme) = s.find("://")
        && let Some(open) = s[..scheme].rfind('(')
    {
        s = &s[open + 1..];
    }
    let punct = ['.', ',', ';', ':', '!', '?', '«', '»', '*', '`'];
    s = s.trim_start_matches(punct);
    loop {
        let trimmed = s.trim_end_matches(punct);
        if trimmed.len() != s.len() {
            s = trimmed;
            continue;
        }
        if s.ends_with(')')
            && s.bytes().filter(|&b| b == b')').count() > s.bytes().filter(|&b| b == b'(').count()
        {
            s = &s[..s.len() - 1];
            continue;
        }
        break;
    }
    s
}

enum WordSplit<'a> {
    One(std::iter::Once<&'a str>),
    Many(std::str::Split<'a, [char; 2]>),
}

impl<'a> Iterator for WordSplit<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::One(iter) => iter.next(),
            Self::Many(iter) => iter.next(),
        }
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    let punct = ['.', ',', ';', ':', '!', '?', '«', '»', '*', '`'];
    text.split(|c: char| c.is_whitespace() || "<>\"'[]".contains(c))
        .flat_map(move |token| {
            if token.contains("://") {
                WordSplit::One(std::iter::once(trim_url_token(token)))
            } else {
                WordSplit::Many(token.split(['(', ')']))
            }
        })
        .map(move |word| word.trim_matches(punct))
}

fn targets(text: &str) -> impl Iterator<Item = (String, Option<u16>, String, Option<String>)> {
    words(text).filter_map(target)
}

/// Сайты в словах человека. Разборщик и «14.02» читает как 14.0.0.2, а «т.д» как домен.
fn named(text: &str) -> impl Iterator<Item = (String, Option<u16>, String, Option<String>)> {
    words(text).filter_map(|word| {
        let site = target(word)?;
        let written = word.split(['/', ':', '?', '#']).next()?;
        let is_site = word.contains("://")
            || match site.0.parse::<Ipv4Addr>() {
                Ok(_) => written == site.0,
                Err(_) => written.rsplit('.').next()?.chars().count() > 1,
            };
        is_site.then_some(site)
    })
}

pub fn addresses(text: &str) -> impl Iterator<Item = &str> {
    words(text).filter(|word| word.contains("://") && target(word).is_some())
}

pub fn hosts(text: &str) -> impl Iterator<Item = String> + '_ {
    addresses(text).filter_map(target).map(|site| site.0)
}

pub fn named_hosts(text: &str) -> impl Iterator<Item = String> + '_ {
    named(text).map(|site| site.0)
}

/// Сайты из пользовательского файла: отсекает числа, версии, IPv4 и обычные расширения имён файлов.
pub fn file_sites(text: &str) -> Vec<(String, String)> {
    const EXTENSIONS: [&str; 22] = [
        "pdf", "docx", "doc", "txt", "md", "csv", "json", "html", "htm", "xml", "jpg", "jpeg", "png", "webp",
        "gif", "svg", "mp4", "mov", "mp3", "wav", "zip", "xlsx",
    ];
    words(text)
        .filter_map(|word| {
            let site = target(word)?;
            if word.contains("://") {
                return Some((site.0, word.to_owned()));
            }
            let written = word.split(['/', ':', '?', '#']).next()?;
            if site.0.parse::<Ipv4Addr>().is_ok() || written.parse::<Ipv4Addr>().is_ok() {
                return None;
            }
            let is_version = written
                .strip_prefix(['v', 'V'])
                .is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()));
            if is_version {
                return None;
            }
            let tld = written.rsplit('.').next()?;
            let valid_tld = tld.chars().count() >= 2
                && tld.chars().all(char::is_alphabetic)
                && !EXTENSIONS.contains(&tld.to_ascii_lowercase().as_str());
            valid_tld.then(|| (site.0.clone(), format!("https://{}/", site.0)))
        })
        .collect()
}

/// Встречался ли в прочитанном именно этот адрес, без добавок. Сайт без «https://» назвать может только человек.
pub fn is_seen(known: &str, address: &str) -> bool {
    let Some((host, port, path, asked_q)) = target(address) else { return false };
    addresses(known).filter_map(target).any(|(seen_h, seen_p, seen_path, seen_q)| {
        seen_h == host
            && seen_p == port
            && seen_path == path
            && query_matches(seen_q.as_deref(), asked_q.as_deref())
    })
}

/// Назвал ли человек этот сайт: по нему агент ходит свободно.
pub fn names_site(said: &str, address: &str) -> bool {
    target(address).is_some_and(|asked| named(said).any(|site| site.0 == asked.0))
}

/// Нажатая тема становится словами человека, поэтому сайту в ней не место.
pub fn names_any_site(text: &str) -> bool {
    named(text).any(|(host, ..)| host.parse().map_or(true, is_public_v4))
}

/// Назвал ли человек именно этот адрес, а не только сайт.
pub fn names_address(said: &str, address: &str) -> bool {
    target(address).is_some_and(|asked| named(said).any(|site| site == asked))
}

/// Профиль Instagram по имени: его агент открывает и без ссылки, дальше самого Instagram запрос не уйдёт.
pub fn is_profile(address: &str) -> bool {
    target(address).is_some_and(|(host, port, path, query)| {
        let name = path.strip_prefix('/').unwrap_or_default();
        host == "instagram.com" && port.is_none() && query.is_none() && is_ig_handle(name)
    })
}

pub fn is_ig_handle(name: &str) -> bool {
    const RESERVED: [&str; 10] =
        ["p", "reel", "reels", "tv", "stories", "explore", "accounts", "about", "legal", "direct"];
    (1..=30).contains(&name.len())
        && !name.ends_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
        && !RESERVED.contains(&name.to_ascii_lowercase().as_str())
}

pub fn profile_handle(address: &str) -> Option<String> {
    is_profile(address).then(|| instagram_handle_in(address)).flatten()
}

/// Ник профиля Instagram из любой ссылки вида `instagram.com/<handle>/...` (профиль или пост).
pub fn instagram_handle_in(address: &str) -> Option<String> {
    let (host, _, path, _) = target(address)?;
    if host != "instagram.com" {
        return None;
    }
    let seg = path.strip_prefix('/')?.split('/').next()?;
    is_ig_handle(seg).then(|| seg.to_owned())
}

async fn fetch(address: &str, max_bytes: usize) -> Result<(Url, String, Vec<u8>)> {
    let url = parse(address).context("такого адреса не бывает")?;
    if !is_allowed(&url) {
        bail!("такой адрес открывать нельзя");
    }
    let was_instagram = is_instagram(&url);
    let http = Client::builder()
        .timeout(TIMEOUT)
        .no_proxy()
        .dns_resolver(Arc::new(PublicOnly))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() > MAX_REDIRECTS || !is_allowed(attempt.url()) {
                attempt.error("перенаправление не туда")
            } else if is_instagram(attempt.url()) && !attempt.previous().last().is_some_and(is_instagram) {
                // Переход несёт прежнее имя, а в Instagram надо прийти под своим: спросим заново.
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .user_agent(if was_instagram { OWN_NAME } else { BROWSER })
        .build()?;
    let mut response = http.get(url).send().await.map_err(|error| describe_fetch_error(&error))?;
    let next = response
        .status()
        .is_redirection()
        .then(|| response.headers().get(LOCATION)?.to_str().ok())
        .flatten()
        .and_then(|to| response.url().join(to).ok())
        .filter(|to| is_instagram(to) && is_allowed(to));
    if let Some(next) = next {
        response = http
            .get(next)
            .header(USER_AGENT, OWN_NAME)
            .send()
            .await
            .map_err(|error| describe_fetch_error(&error))?;
    }
    if !response.status().is_success() {
        bail!("страница ответила ошибкой {}", response.status().as_u16());
    }
    let kind = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("text/html")
        .to_lowercase();
    let url = response.url().clone();
    let mut bytes = Vec::new();
    while let Some(piece) = response.chunk().await.map_err(|_| anyhow!("связь оборвалась"))? {
        if bytes.len() + piece.len() > max_bytes {
            bail!("файл слишком большой");
        }
        bytes.extend_from_slice(&piece);
    }
    Ok((url, kind, bytes))
}

fn describe_fetch_error(error: &reqwest::Error) -> anyhow::Error {
    let mut chain = error.to_string().to_lowercase();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push(' ');
        chain.push_str(&cause.to_string().to_lowercase());
        source = cause.source();
    }
    if error.is_timeout() {
        anyhow!("страница не ответила вовремя (таймаут)")
    } else if error.is_redirect() {
        if chain.contains("перенаправление не туда") {
            anyhow!("недопустимое перенаправление")
        } else {
            anyhow!("слишком много перенаправлений")
        }
    } else if chain.contains("адрес внутри сети") {
        anyhow!("адрес внутри сети")
    } else if chain.contains("tls")
        || chain.contains("ssl")
        || chain.contains("certificate")
        || chain.contains("handshake")
        || chain.contains("rustls")
    {
        anyhow!("ошибка TLS при подключении")
    } else if let Some(status) = error.status() {
        anyhow!("страница ответила ошибкой {}", status.as_u16())
    } else if error.is_connect() {
        anyhow!("не удалось подключиться к странице")
    } else {
        anyhow!("страница не открылась")
    }
}

/// «Браузеру» без входа Instagram отдаёт пустую страницу, а назвавшейся программе — цифры и подпись.
fn is_instagram(url: &Url) -> bool {
    url.host_str().is_some_and(|host| host.trim_start_matches("www.") == "instagram.com")
}

fn is_allowed(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host_str().map(|host| host.trim_matches(['[', ']'])) {
        None => false,
        Some(host) => {
            host.parse::<IpAddr>().is_ok_and(is_public) || {
                host.parse::<IpAddr>().is_err()
                    && (is_test() || host.contains('.') && !host.ends_with(".local"))
            }
        }
    }
}

/// Проверки ходят на поддельный сайт на этом же компьютере.
fn is_test() -> bool {
    cfg!(debug_assertions) && std::env::var_os("LASYSMM_LOCAL_PAGES").is_some()
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        _ if is_test() => true,
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4() {
            Some(ip) => is_public_v4(ip),
            None => {
                let first = ip.segments()[0];
                // 2002:: и 64:ff9b:: прячут внутри адрес IPv4.
                first & 0xe000 == 0x2000 && first != 0x2002
            }
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (18..20).contains(&b))
        || (a == 192 && b == 0))
}

struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let found = tokio::task::spawn_blocking(move || (host.as_str(), 0).to_socket_addrs())
                .await??
                .filter(|address| is_public(address.ip()))
                .collect::<Vec<SocketAddr>>();
            if found.is_empty() {
                return Err("адрес внутри сети".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

static CHARSET: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)charset\s*=\s*["']?([\w-]+)"#).ok());

fn decode(kind: &str, bytes: &[u8]) -> String {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).into_owned();
    let charset = CHARSET
        .as_ref()
        .and_then(|charset| charset.captures(kind).or_else(|| charset.captures(&head)))
        .map(|found| found[1].to_lowercase());
    match charset.as_deref().and_then(|name| encoding_rs::Encoding::for_label(name.as_bytes())) {
        Some(encoding) => encoding.decode(bytes).0.into_owned(),
        None => String::from_utf8_lossy(bytes).into_owned(),
    }
}

struct Html {
    breaks: Regex,
    tag: Regex,
    title: Regex,
    meta: Regex,
    is_description: Regex,
    is_og_image: Regex,
    content: Regex,
    img: Regex,
    src: Regex,
    data_src: Regex,
    link: Regex,
    color: Regex,
    font: Regex,
}

static HTML: LazyLock<Html> = LazyLock::new(|| {
    let regex = |text: &str| Regex::new(text).expect("выражение проверено тестом");
    Html {
        breaks: regex(r"(?i)</?(p|div|br|li|h[1-6]|tr|section|article|header|footer|ul|ol|table)\b[^>]*>"),
        tag: regex(r"(?s)<[^>]*>"),
        title: regex(r"(?is)<title[^>]*>(.*?)</title>"),
        meta: regex(r#"(?i)<meta\b(?:"[^"]*"|'[^']*'|[^>"'])*>"#),
        is_description: regex(r#"(?i)\s(?:name|property)=["'](?:og:)?description["']"#),
        is_og_image: regex(r#"(?i)\s(?:property|name)=["']og:image["']"#),
        content: regex(r#"(?i)\scontent=(?:"([^"]*)"|'([^']*)')"#),
        img: regex(r#"(?i)<img\b(?:"[^"]*"|'[^']*'|[^>"'])*>"#),
        src: regex(r#"(?i)\ssrc=(?:"([^"]*)"|'([^']*)')"#),
        data_src: regex(r#"(?i)\sdata-src=(?:"([^"]*)"|'([^']*)')"#),
        link: regex(r#"(?i)<a\b[^>]*?\shref=["']([^"'#]+)"#),
        color: regex(r"#[0-9a-fA-F]{6}\b"),
        font: regex(r#"(?i)font-family\s*:\s*["']?([^;"',}<]{2,40})"#),
    }
});

/// Удаляет комментарии и скрытые теги с учётом self-closing `/>` и вложенных `</svg>` внутри `<script>`.
fn strip_hidden(html: &str) -> String {
    const TAGS: [&str; 5] = ["script", "style", "noscript", "svg", "template"];
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    while i < bytes.len() {
        let Some(offset) = html[i..].find('<') else {
            out.push_str(&html[i..]);
            break;
        };
        out.push_str(&html[i..i + offset]);
        i += offset;
        if html[i..].starts_with("<!--") {
            match html[i + 4..].find("-->") {
                Some(end) => {
                    out.push(' ');
                    i += 4 + end + 3;
                    continue;
                }
                None => break,
            }
        }
        let matched = TAGS.iter().find(|&&tag| {
            let after = i + 1 + tag.len();
            bytes.get(i + 1..after).is_some_and(|slice| slice.eq_ignore_ascii_case(tag.as_bytes()))
                && bytes.get(after).is_some_and(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
        });
        let Some(&tag) = matched else {
            out.push('<');
            i += 1;
            continue;
        };
        let Some((open_end, self_closing)) = find_tag_end(bytes, i + 1 + tag.len()) else {
            break;
        };
        out.push(' ');
        if self_closing {
            i = open_end + 1;
            continue;
        }
        let nestable = matches!(tag, "svg" | "template");
        match find_close_tag(bytes, open_end + 1, tag, nestable) {
            Some(close_end) => i = close_end,
            None => break,
        }
    }
    out
}

fn find_tag_end(bytes: &[u8], mut j: usize) -> Option<(usize, bool)> {
    let mut quote = None;
    while j < bytes.len() {
        let b = bytes[j];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            let mut k = j;
            while k > 0 && bytes[k - 1].is_ascii_whitespace() {
                k -= 1;
            }
            return Some((j, k > 0 && bytes[k - 1] == b'/'));
        }
        j += 1;
    }
    None
}

fn find_close_tag(bytes: &[u8], mut pos: usize, tag: &str, nestable: bool) -> Option<usize> {
    let tag_bytes = tag.as_bytes();
    let mut depth = 1_usize;
    while pos < bytes.len() {
        let rel = bytes[pos..].iter().position(|&b| b == b'<')?;
        pos += rel;
        if bytes.get(pos + 1) == Some(&b'/') {
            let start = pos + 2;
            let after = start + tag_bytes.len();
            if bytes.get(start..after).is_some_and(|s| s.eq_ignore_ascii_case(tag_bytes))
                && bytes.get(after).is_some_and(|&b| b.is_ascii_whitespace() || b == b'>')
                && let Some((close_end, _)) = find_tag_end(bytes, after)
            {
                depth -= 1;
                if depth == 0 {
                    return Some(close_end + 1);
                }
                pos = close_end + 1;
                continue;
            }
        } else if nestable {
            let start = pos + 1;
            let after = start + tag_bytes.len();
            if bytes.get(start..after).is_some_and(|s| s.eq_ignore_ascii_case(tag_bytes))
                && bytes.get(after).is_some_and(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
                && let Some((open_end, self_closing)) = find_tag_end(bytes, after)
            {
                if !self_closing {
                    depth += 1;
                }
                pos = open_end + 1;
                continue;
            }
        }
        pos += 1;
    }
    None
}

fn attr_value<'a>(regex: &Regex, tag: &'a str) -> Option<&'a str> {
    let found = regex.captures(tag)?;
    found.get(1).or(found.get(2)).map(|m| m.as_str())
}

fn page(url: &Url, html: &str) -> Page {
    let regex = &*HTML;
    let title = regex.title.captures(html).map(|found| plain(&found[1])).unwrap_or_default();
    let body = strip_hidden(html);
    let body = regex.breaks.replace_all(&body, "\n");
    let description = regex
        .meta
        .find_iter(html)
        .filter(|tag| regex.is_description.is_match(tag.as_str()))
        .find_map(|tag| attr_value(&regex.content, tag.as_str()).map(plain))
        .unwrap_or_default();
    let text = format!("{description}\n{}", plain(&body));
    let text: String = text.trim().chars().take(MAX_PAGE_CHARS).collect();
    let mut seen_pics = HashSet::new();
    let mut push_pic = |raw: &str, out: &mut Vec<String>| {
        if out.len() >= 20 {
            return;
        }
        let Ok(joined) = url.join(&entities(raw.trim())) else { return };
        if matches!(joined.scheme(), "http" | "https") && !joined.path().ends_with(".svg") {
            let s = joined.to_string();
            if seen_pics.insert(s.clone()) {
                out.push(s);
            }
        }
    };
    let mut pictures = Vec::new();
    for tag in regex.meta.find_iter(html).filter(|tag| regex.is_og_image.is_match(tag.as_str())) {
        if let Some(raw) = attr_value(&regex.content, tag.as_str()) {
            push_pic(raw, &mut pictures);
        }
    }
    let is_real_url = |raw: &str| {
        let trimmed = raw.trim();
        !trimmed.is_empty() && !trimmed.to_ascii_lowercase().starts_with("data:")
    };
    for tag in regex.img.find_iter(html) {
        let s = tag.as_str();
        let raw = attr_value(&regex.data_src, s)
            .filter(|v| is_real_url(v))
            .or_else(|| attr_value(&regex.src, s).filter(|v| is_real_url(v)));
        if let Some(raw) = raw {
            push_pic(raw, &mut pictures);
        }
    }
    let addresses = |found: &Regex, count: usize| -> Vec<String> {
        let mut seen = HashSet::new();
        found
            .captures_iter(html)
            .filter_map(|found| url.join(&entities(&found[1])).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https") && !url.path().ends_with(".svg"))
            .map(String::from)
            .filter(|address| seen.insert(address.clone()))
            .take(count)
            .collect()
    };
    let common = |found: regex::Matches<'_, '_>| top(found.map(|m| m.as_str().to_lowercase()), 8);
    Page {
        url: url.to_string(),
        title,
        description,
        text,
        pictures,
        links: addresses(&regex.link, 40),
        colors: common(regex.color.find_iter(html)),
        fonts: top(regex.font.captures_iter(html).map(|found| found[1].trim().to_owned()), 4),
    }
}

fn top(words: impl Iterator<Item = String>, count: usize) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for word in words {
        *counts.entry(word).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    counts.into_iter().take(count).map(|(word, _)| word).collect()
}

fn plain(html: &str) -> String {
    let text = entities(&HTML.tag.replace_all(html, " "));
    let lines = text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "));
    lines.filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

pub(crate) fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let name = rest[1..].split_once(';').map(|(name, _)| name).filter(|name| name.len() <= 8);
        let value = name.and_then(|name| match name {
            "amp" => Some('&'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" | "laquo" | "raquo" => Some('"'),
            "nbsp" => Some(' '),
            "mdash" | "ndash" => Some('—'),
            _ => {
                let code = name.strip_prefix('#')?;
                let code = match code.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => code.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (value, name) {
            (Some(value), Some(name)) => {
                out.push(value);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_cannot_reach_inside_the_network() {
        for bad in [
            "http://127.0.0.1/",
            "http://10.0.0.5/",
            "http://169.254.169.254/latest",
            "http://[::1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://100.64.0.1/",
            "http://localhost/",
            "file:///etc/passwd",
            "http://nas.local/",
        ] {
            assert!(!is_allowed(&Url::parse(bad).unwrap()), "{bad}");
        }
        assert!(is_allowed(&Url::parse("https://petlya.example/").unwrap()));
        assert!(is_public("93.184.216.34".parse().unwrap()));
    }

    #[test]
    fn a_page_cannot_make_the_agent_carry_data_out() {
        let known = "сайт: https://www.petlya.example/shop/ и https://evil.example/a";
        assert!(is_seen(known, "http://petlya.example/shop"));
        assert!(!is_seen(known, "https://evil.example/a?said=secret"));
        assert!(!is_seen(known, "https://evil.example/a/secret"));
        assert!(!is_seen("secret.evil.example", "https://secret.evil.example/"));
        assert!(!is_seen(known, "https:evil.example/secret?x=://petlya.example/shop"));
        let cited = |query| {
            let links = ["https://shop.example/a", "https://evil.example/secret"].map(str::to_owned);
            retold(query, "", links.into()).links
        };
        for query in [
            "evil.example/secret",
            "шарфы evil․example secret",
            "шарфы EVIL . example / secret",
            "сайт evil%2Eexample",
        ] {
            assert_eq!(cited(query), ["https://shop.example/a"], "{query}");
        }
        let said = "Вяжем тёплое, сайт (petlya.example).";
        assert!(names_address(said, "https://petlya.example/"));
        assert!(!names_address(said, "https://petlya.example/?q=https://evil.example/secret"));
        assert!(names_site(said, "https://www.petlya.example/contacts"));
        assert!(!names_site(said, "https://evil.example/petlya.example"));
        assert!(!names_site(said, "https://petlya.example@evil.example/"));
        for topic in [
            "Разбор трендов knit.tips",
            "Тренды (https://evil.example/a)",
            "Итоги 1.1.1.1/a",
            "Едем на сайт.рф",
        ] {
            assert!(names_any_site(topic), "{topic}");
        }
        for topic in [
            "Подарки к 14.02",
            "Акция до 31.12.2026",
            "Спицы 3.5 мм, шапки и т.д.",
            "Минус 20 к Новому 2027 году",
        ] {
            assert!(!names_any_site(topic), "{topic}");
        }
        assert!(is_profile("https://www.instagram.com/petlya.knits/"));
        assert!(!is_profile("https://www.instagram.com/petlya/secret"));
        assert!(!is_profile("https://www.instagram.com/petlya?q=secret"));
        assert!(!is_profile("https://instagram.com.evil.example/petlya"));
        assert!(!names_site("Подарки к 14.02", "https://14.0.0.2/secret"));
        assert!(!names_site("Идея 16843009", "https://1.1.1.1/secret"));
    }

    #[test]
    fn only_cited_links_become_known() {
        let text = "Шарфы\nhttps://evil.example/secret";
        let cited = [
            "https://shop.example/a",
            "",
            "не адрес",
            "file:///etc/passwd",
            "https://a.example/ https://b.example/",
        ];
        let found = retold("сайт evil точка example, раздел secret", text, cited.map(str::to_owned).into());
        assert_eq!(found.links, ["https://shop.example/a"]);
        assert!(retold("шарфы", text, Vec::new()).links.is_empty());
    }

    #[test]
    fn a_page_becomes_text_pictures_and_colors() {
        let html = r#"<title>Петля &amp; Ко</title><meta content="Вяжем &quot;дома&quot;" property="og:description"><style>a{color:#B3272D;font-family:'Unbounded',serif}</style>
            <script>var x = "<p>нет</p>"</script><h1>Шарфы</h1><p>от&nbsp;90 &#8364;</p><img src="/a.jpg"><a class="x" href="../about">О нас</a>"#;
        let page = page(&Url::parse("https://petlya.example/shop/").unwrap(), html);
        assert_eq!(page.title, "Петля & Ко");
        assert_eq!(page.text, "Вяжем \"дома\"\nПетля & Ко\nШарфы\nот 90 €\nО нас");
        assert_eq!(page.links, ["https://petlya.example/about"]);
        assert_eq!(page.pictures, ["https://petlya.example/a.jpg"]);
        assert_eq!((page.colors, page.fonts), (vec!["#b3272d".into()], vec!["Unbounded".into()]));
    }

    #[test]
    fn html_hidden_svg_and_reversed_og_image_and_data_src_work() {
        let html = r#"
            <meta content="/og.jpg" property="og:image">
            <script>var tag = "</svg><p>утечка</p>";</script>
            <svg width="24" height="24" viewBox="0 0 24 24" />
            <main><h1>Шарфы из кашемира</h1><img src="data:image/gif;base64,R0lGOD" data-src="/real.jpg"></main>
            <svg><path d="M0 0"/></svg>
            <p>Доставка завтра.</p>
        "#;
        let parsed = page(&Url::parse("https://petlya.example/").unwrap(), html);
        assert_eq!(parsed.text, "Шарфы из кашемира\nДоставка завтра.");
        assert_eq!(parsed.pictures, ["https://petlya.example/og.jpg", "https://petlya.example/real.jpg"]);
    }

    #[test]
    fn url_validation_keeps_parens_utm_and_allowed_echoes() {
        let known = "https://shop.example/a?id=7&utm_source=openai&utm_medium=web";
        assert!(is_seen(known, "https://shop.example/a?id=7"));
        assert!(is_seen(known, "https://shop.example/a?id=7&utm_source=openai"));
        assert!(!is_seen("https://shop.example/a?id=7", "https://shop.example/a?id=7&utm_campaign=SECRET"));
        assert!(!is_seen(known, "https://shop.example/a?id=7&utm_source=SECRET"));
        assert!(!is_seen(known, "https://shop.example/a?id=7&said=secret"));

        assert_eq!(
            file_sites(
                "Цены 95.50 от 2026.01, сервер 1.2.3.4, релиз v1.20, прайс price.pdf, сайт petlya.by и https://shop.example/p"
            ),
            vec![
                ("petlya.by".into(), "https://petlya.by/".into()),
                ("shop.example".into(), "https://shop.example/p".into()),
            ]
        );

        let wiki = "https://ru.wikipedia.org/wiki/Шарф_(одежда)";
        let found = retold("шарфы", "", vec![wiki.into(), format!("({wiki})")]);
        assert_eq!(found.links, [wiki]);

        let allowed = vec!["petlya.example".to_owned()];
        let kept = retold_with(
            "отзывы petlya.example instagram.com",
            "",
            vec![
                "https://petlya.example/reviews".into(),
                "https://www.instagram.com/p/ABC123/".into(),
                "https://evil.example/secret".into(),
            ],
            &allowed,
        );
        assert_eq!(kept.links, ["https://petlya.example/reviews", "https://www.instagram.com/p/ABC123/"]);
        let blocked =
            retold_with("отзывы evil.example", "", vec!["https://evil.example/secret".into()], &allowed);
        assert!(blocked.links.is_empty());
    }
}
