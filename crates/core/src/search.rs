use std::collections::{HashMap, HashSet};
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

fn retold(query: &str, text: &str, cited: Vec<String>) -> Found {
    let mut links: Vec<String> = Vec::new();
    for link in cited {
        if addresses(&link).eq([link.as_str()]) && !is_echo(query, &link) && !links.contains(&link) {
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
fn is_echo(query: &str, address: &str) -> bool {
    let plain = |text: &str| -> String {
        text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let Some((host, ..)) = target(address) else { return false };
    let written = address.split_once("://").map_or(address, |(_, rest)| rest);
    let written = written.split(['/', '?', '#']).next().unwrap_or_default().trim_start_matches("www.");
    let query_plain = plain(query);
    targets(query).any(|named| named.0 == host)
        || [host.as_str(), written].iter().any(|site| query_plain.contains(&plain(site)))
}

pub async fn find(settings: &Settings, query: &str, meter: &Meter) -> Result<Found> {
    let Some(key) = key(settings.search) else {
        if !settings.has_usual_search() {
            bail!("поиск не подключён");
        }
        let (text, cited) = Llm::of(settings.agent.as_ref(), meter)?.search(query).await?;
        return Ok(retold(query, &text, cited));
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

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "<>\"'()[]".contains(c))
        .map(|word| word.trim_matches(['.', ',', ';', ':', '!', '?', '«', '»', '*', '`']))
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

/// Встречался ли в прочитанном именно этот адрес, без добавок. Сайт без «https://» назвать может только человек.
pub fn is_seen(known: &str, address: &str) -> bool {
    target(address).is_some_and(|asked| addresses(known).filter_map(target).any(|seen| seen == asked))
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
        host == "instagram.com"
            && port.is_none()
            && query.is_none()
            && (1..=30).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
    })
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
    let failed = |_| anyhow!("страница не открылась");
    let mut response = http.get(url).send().await.map_err(failed)?;
    let next = response
        .status()
        .is_redirection()
        .then(|| response.headers().get(LOCATION)?.to_str().ok())
        .flatten()
        .and_then(|to| response.url().join(to).ok())
        .filter(|to| is_instagram(to) && is_allowed(to));
    if let Some(next) = next {
        response = http.get(next).header(USER_AGENT, OWN_NAME).send().await.map_err(failed)?;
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
    hidden: Regex,
    breaks: Regex,
    tag: Regex,
    title: Regex,
    meta: Regex,
    is_description: Regex,
    content: Regex,
    picture: Regex,
    link: Regex,
    color: Regex,
    font: Regex,
}

static HTML: LazyLock<Html> = LazyLock::new(|| {
    let regex = |text: &str| Regex::new(text).expect("выражение проверено тестом");
    Html {
        hidden: regex(
            r"(?is)<(script|style|noscript|svg|template)\b.*?</(script|style|noscript|svg|template)>|<!--.*?-->",
        ),
        breaks: regex(r"(?i)</?(p|div|br|li|h[1-6]|tr|section|article|header|footer|ul|ol|table)\b[^>]*>"),
        tag: regex(r"(?s)<[^>]*>"),
        title: regex(r"(?is)<title[^>]*>(.*?)</title>"),
        meta: regex(r#"(?i)<meta\b(?:"[^"]*"|'[^']*'|[^>"'])*>"#),
        is_description: regex(r#"(?i)\s(?:name|property)=["'](?:og:)?description["']"#),
        content: regex(r#"(?i)\scontent=(?:"([^"]*)"|'([^']*)')"#),
        picture: regex(r#"(?i)(?:<meta[^>]+og:image["'][^>]+content=|<img[^>]+?src=)["']([^"']+)["']"#),
        link: regex(r#"(?i)<a\b[^>]*?\shref=["']([^"'#]+)"#),
        color: regex(r"#[0-9a-fA-F]{6}\b"),
        font: regex(r#"(?i)font-family\s*:\s*["']?([^;"',}<]{2,40})"#),
    }
});

fn page(url: &Url, html: &str) -> Page {
    let regex = &*HTML;
    let title = regex.title.captures(html).map(|found| plain(&found[1])).unwrap_or_default();
    let body = regex.hidden.replace_all(html, " ");
    let body = regex.breaks.replace_all(&body, "\n");
    let description = regex
        .meta
        .find_iter(html)
        .filter(|tag| regex.is_description.is_match(tag.as_str()))
        .find_map(|tag| {
            let found = regex.content.captures(tag.as_str())?;
            found.get(1).or(found.get(2)).map(|content| plain(content.as_str()))
        })
        .unwrap_or_default();
    let text = format!("{description}\n{}", plain(&body));
    let text: String = text.trim().chars().take(MAX_PAGE_CHARS).collect();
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
        pictures: addresses(&regex.picture, 20),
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
}
