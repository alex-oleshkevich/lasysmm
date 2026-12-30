use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use chrono::Local;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::agent::{arguments, assistant};
use crate::llm::{Call, Llm};
use crate::model::{Kit, Status};
use crate::release::{Releases, Server, local};
use crate::settings::Settings;
use crate::spend::Meter;
use crate::store::Store;
use crate::{dates, prompt};

const REMEMBERED: usize = 12;

#[derive(Clone, Debug)]
pub enum Undo {
    Move { chat_id: i64, at: i64 },
    Restore { chat_id: i64, kit: Kit },
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub text: String,
    /// Что откатить, от первого действия к последнему.
    pub undo: Vec<Undo>,
}

/// Расписание словами: «перенеси Минус 20 на среду».
pub struct Planner {
    store: Arc<Store>,
    releases: Arc<Releases>,
    /// Разговор идёт об одном клиенте или обо всех сразу; сменился выбор — начинается заново.
    said: Mutex<(Option<i64>, Vec<Value>)>,
}

impl Planner {
    pub fn new(store: Arc<Store>, releases: Arc<Releases>) -> Arc<Self> {
        Arc::new(Self { store, releases, said: Mutex::default() })
    }

    pub async fn ask(&self, settings: &Settings, client: Option<i64>, words: &str) -> Result<Reply> {
        let llm = Llm::of(settings.agent.as_ref(), &Meter::client(&self.store, client))?;
        let mut talk = self.said.lock().await;
        if talk.0 != client {
            *talk = (client, Vec::new());
        }
        let said = &mut talk.1;
        let system = prompt::planner(&self.posts(client)?, &dates::now_line(Local::now()));
        let mut messages = vec![json!({ "role": "system", "content": system })];
        messages.extend(said.iter().cloned());
        let asked = json!({ "role": "user", "content": words });
        messages.push(asked.clone());
        let mut undo = Vec::new();
        for _ in 0..8 {
            let reply = match llm.chat(&messages, &prompt::planner_tools(), |_| {}).await {
                Err(error) if !undo.is_empty() => {
                    return Ok(Reply {
                        text: format!("Сделал, но договорить не вышло: {error}"), undo
                    });
                }
                reply => reply?,
            };
            if reply.calls.is_empty() {
                said.push(asked);
                said.push(json!({ "role": "assistant", "content": reply.text }));
                let extra = said.len().saturating_sub(REMEMBERED);
                said.drain(..extra);
                return Ok(Reply { text: reply.text, undo });
            }
            messages.push(assistant(&reply.text, &reply.calls));
            for call in &reply.calls {
                let content = match self.call(settings, client, call).await {
                    Ok(done) => {
                        undo.push(done);
                        "Готово.".to_owned()
                    }
                    Err(error) => format!("Не вышло: {error}"),
                };
                messages.push(json!({ "role": "tool", "tool_call_id": call.id, "content": content }));
            }
        }
        if undo.is_empty() {
            bail!("Не понял, что сделать");
        }
        Ok(Reply { text: "Сделал не всё, проверьте расписание.".into(), undo })
    }

    pub async fn undo(&self, settings: &Settings, undo: Vec<Undo>) -> Result<()> {
        let server = Server::of(settings.server.as_deref());
        for undo in undo.into_iter().rev() {
            match undo {
                Undo::Move { chat_id, at } => self.releases.reschedule(&server, chat_id, at).await?,
                Undo::Restore { chat_id, kit } => self.releases.restore(&server, chat_id, kit).await?,
            }
        }
        Ok(())
    }

    fn posts(&self, client: Option<i64>) -> Result<String> {
        let clients = self.store.clients()?;
        let mut lines: Vec<(i64, String)> = Vec::new();
        for chat in self.store.chats()? {
            let Some(kit) = &chat.kit else { continue };
            if client.is_some_and(|client| client != chat.client_id) {
                continue;
            }
            let name = clients.iter().find(|c| c.id == chat.client_id).map_or("", |c| c.name.as_str());
            let at = local(kit.at);
            let state = match chat.status {
                Status::Published => "вышел",
                Status::Failed => "не вышел",
                _ => "ждёт",
            };
            lines.push((
                kit.at,
                format!(
                    "Пост {}: «{}», {name}, {} {}, {state}",
                    chat.id,
                    chat.title,
                    dates::weekday(at.date_naive()),
                    at.format("%Y-%m-%d %H:%M"),
                ),
            ));
        }
        lines.sort();
        if lines.is_empty() {
            return Ok("В расписании пусто.".into());
        }
        Ok(lines.into_iter().map(|(_, line)| line).collect::<Vec<_>>().join("\n"))
    }

    async fn call(&self, settings: &Settings, client: Option<i64>, call: &Call) -> Result<Undo> {
        #[derive(Deserialize)]
        struct Move {
            post: i64,
            date: String,
            time: String,
        }
        #[derive(Deserialize)]
        struct Remove {
            post: i64,
        }

        let server = Server::of(settings.server.as_deref());
        match call.name.as_str() {
            "move_post" => {
                let asked: Move = arguments(call)?;
                let at = dates::moment(&asked.date, &asked.time).context("дату не разобрать")?;
                if at < Local::now().timestamp() {
                    bail!("это время уже прошло");
                }
                let old = self.waiting(client, asked.post)?;
                self.releases.reschedule(&server, asked.post, at).await?;
                Ok(Undo::Move { chat_id: asked.post, at: old.at })
            }
            "unschedule" => {
                let asked: Remove = arguments(call)?;
                let kit = self.waiting(client, asked.post)?;
                self.releases.unschedule(&server, asked.post).await?;
                Ok(Undo::Restore { chat_id: asked.post, kit })
            }
            name => Err(anyhow!("инструмента {name} нет")),
        }
    }

    fn waiting(&self, client: Option<i64>, chat_id: i64) -> Result<Kit> {
        let chat = self.store.chat(chat_id)?;
        if client.is_some_and(|client| client != chat.client_id) {
            bail!("это пост другого клиента, а выбран один");
        }
        if chat.status == Status::Published {
            bail!("пост уже вышел");
        }
        chat.kit.context("поста нет в расписании")
    }
}
