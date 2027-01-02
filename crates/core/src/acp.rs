//! Перенесено из video-editor, `crates/agent`.

use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthAccount, AuthState, AuthStatusRequest, AuthenticateRequest, ClientCapabilities, ContentBlock,
    CreateElicitationRequest, CreateElicitationResponse, ElicitationAcceptAction, ElicitationCapabilities,
    ElicitationMode, ElicitationUrlCapabilities, EnvVariable, ErrorCode, ImageContent, InitializeRequest,
    McpServer, McpServerStdio, NewSessionRequest, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOption, SessionConfigSelectOptions, SessionConfigValueId, SessionNotification,
    SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason, TextContent,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent as AcpRole, Client, Error};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock as ToolContent, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, ServiceExt};
use rmcp::{ErrorData, RoleServer};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::{mpsc as events, oneshot};
use tokio::task::JoinHandle;

use crate::llm::Call;
use crate::settings::{AcpKind, AcpModel, address};

mod browser;
mod sandbox;

/// С этим первым аргументом агент запускает приложение, чтобы дотянуться до инструментов.
pub const TOOLS_ARGUMENT: &str = "agent-tools";
pub const SANDBOX_ARGUMENT: &str = "isolated-agent";
pub const BROWSER_PROGRAM: &str = "xdg-open";
const SERVER_NAME: &str = "lasysmm";
const ADDRESS_VARIABLE: &str = "LASYSMM_TOOLS_ADDRESS";
const TOKEN_VARIABLE: &str = "LASYSMM_TOOLS_TOKEN";
const CLAUDE_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp@0.119.2";
/// В этом режиме Claude Code спрашивает, а не решает сам.
const CLAUDE_MODE: &str = "default";
/// Другие режимы Codex дают ему писать или отвечать за человека.
const CODEX_MODE: &str = "read-only";
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const CONFIG_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const TOOL_TIMEOUT: u64 = 1800;
/// Первый запуск Claude Code скачивает его через npx.
const LIST_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_MODELS: usize = 30;
const MAX_NAME: usize = 60;
const MAX_ID: usize = 200;
/// Столько ждём, пока человек входит в браузере.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
const NOT_ASKING: &str = "the agent is not in its asking mode";
const BAD_CONFIG: &str = "cannot check Codex configuration";
const NO_SANDBOX: &str = "agent isolation unavailable";
const NO_BROWSER: &str = "agent sign-in browser did not open";
const REFUSED: &str = "the agent gave up after a refusal";
const NO_MODEL: &str = "the agent did not take the chosen model";

#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error(
        "Нет программы {0}. Для Claude Code нужен Node.js, для Codex — «npm install -g @agentclientprotocol/codex-acp»"
    )]
    NoProgram(&'static str),
    #[error("Войдите в {0}: настройки, раздел «Подключения»")]
    SignIn(&'static str),
    #[error("{0} не перешёл в режим, где он спрашивает. Приложение ему ничего не послало")]
    NotAsking(&'static str),
    #[error("Не получилось проверить настройки Codex")]
    Config,
    #[error("Не удалось запустить {0} в изолированном профиле")]
    Isolation(&'static str),
    #[error("{0} попросил то, что ему нельзя, и остановил ход")]
    Refused(&'static str),
    #[error("{0} остановился с ошибкой")]
    Stopped(&'static str),
    #[error("{0} не включил модель {1}. Выберите другую под полем чата")]
    NoModel(&'static str, String),
    #[error("{0} не ответил за три минуты")]
    Slow(&'static str),
    #[error("Войти в {0} не получилось")]
    Login(&'static str),
    #[error("Не удалось открыть браузер для входа в {0}")]
    Browser(&'static str),
    #[error("Вход в {0} не завершён за десять минут")]
    LoginTimeout(&'static str),
}

impl AcpError {
    pub fn needs_settings(&self) -> bool {
        matches!(self, Self::NoProgram(_) | Self::SignIn(_) | Self::NotAsking(_) | Self::Isolation(_))
    }
}

pub(crate) enum Event {
    /// Программа агента запустилась и ответила.
    Started,
    Text(String),
    /// Ответ: вышло ли и что прочитать, в виде частей сообщения.
    Call(Call, oneshot::Sender<(bool, Vec<Value>)>),
}

/// Один ход: новый процесс, вся переписка одним запросом. Брошенное будущее убивает процесс.
pub(crate) async fn turn(
    kind: AcpKind,
    folder: &Path,
    model: Option<&AcpModel>,
    tools: &[Value],
    prompt: Vec<Value>,
    events: events::UnboundedSender<Event>,
) -> Result<(), AcpError> {
    std::fs::create_dir_all(folder).map_err(|_| AcpError::Stopped(kind.name()))?;
    let done = session(kind, folder, model, tools, Some(prompt), events).await;
    let done = done.map(drop).map_err(|error| explain(kind, model, error));
    match done {
        Ok(()) => set_refused(kind, false),
        Err(AcpError::SignIn(_)) => set_refused(kind, true),
        Err(_) => {}
    }
    done
}

/// Кому ход отказал во входе: новый процесс агента об этом не знает и отвечает, что вход есть.
static SIGNED_OUT: Mutex<Vec<AcpKind>> = Mutex::new(Vec::new());

fn set_refused(kind: AcpKind, is_refused: bool) {
    let mut refused = SIGNED_OUT.lock().unwrap_or_else(PoisonError::into_inner);
    refused.retain(|other| *other != kind);
    if is_refused {
        refused.push(kind);
    }
}

/// Что с агентом на этом компьютере.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentState {
    NotInstalled,
    SignedOut,
    Ready { account: Option<String>, models: Vec<AcpModel> },
}

/// Узнаёт про агента, ничего ему не написав.
pub async fn probe(kind: AcpKind, folder: &Path) -> Result<AgentState, AcpError> {
    let program = address("LASYSMM_ACP_PROGRAM", kind.program());
    if !tokio::task::spawn_blocking(move || is_installed(&program)).await.unwrap_or(false) {
        return Ok(AgentState::NotInstalled);
    }
    if SIGNED_OUT.lock().unwrap_or_else(PoisonError::into_inner).contains(&kind) {
        return Ok(AgentState::SignedOut);
    }
    std::fs::create_dir_all(folder).map_err(|_| AcpError::Stopped(kind.name()))?;
    let (events, _received) = events::unbounded_channel();
    let listed = session(kind, folder, None, &[], None, events);
    let listed = tokio::time::timeout(LIST_TIMEOUT, listed).await;
    match listed.map_err(|_| AcpError::Slow(kind.name()))? {
        Ok((account, models)) => Ok(AgentState::Ready { account, models }),
        Err(error) if error.code == ErrorCode::AuthRequired => Ok(AgentState::SignedOut),
        Err(error) => Err(explain(kind, None, error)),
    }
}

/// Открывает вход в браузере и ждёт, пока человек войдёт.
pub async fn sign_in(kind: AcpKind, folder: &Path) -> Result<(), AcpError> {
    std::fs::create_dir_all(folder).map_err(|_| AcpError::Login(kind.name()))?;
    let done = tokio::time::timeout(LOGIN_TIMEOUT, log_in(kind, folder)).await;
    let done = done.map_err(|_| AcpError::LoginTimeout(kind.name()))?;
    done.map_err(|error| match explain(kind, None, error) {
        unavailable @ (AcpError::NoProgram(_) | AcpError::Isolation(_) | AcpError::Browser(_)) => unavailable,
        _ => AcpError::Login(kind.name()),
    })?;
    set_refused(kind, false);
    Ok(())
}

async fn log_in(kind: AcpKind, folder: &Path) -> Result<(), Error> {
    let path = tokio::task::spawn_blocking(login_path).await.ok().flatten();
    let mut launch = AcpAgentConfig::new(address("LASYSMM_ACP_PROGRAM", kind.program()));
    if let Some(path) = path {
        launch = launch.env("PATH", path);
    }
    match kind {
        // Адаптер запускает вход самого Claude Code, по ACP это сделать нельзя.
        AcpKind::Claude => {
            let mut command = tokio::process::Command::new(launch.command());
            command
                .args(["-y", CLAUDE_PACKAGE, "--cli", "auth", "login", "--claudeai"])
                .envs(launch.environment())
                // Открытый ввод: закрытый программа принимает за отказ от входа.
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .kill_on_drop(true);
            let mut child =
                command.spawn().map_err(|error| Error::internal_error().data(error.to_string()))?;
            // Объявлен после `child`: при отмене сработает раньше него.
            let _login = child.id().map(Login::new);
            // `wait` закрыл бы ввод сам: держим его у себя.
            let _input = child.stdin.take();
            let status = child.wait().await;
            status.ok().filter(|status| status.success()).map(drop).ok_or_else(Error::internal_error)
        }
        // Вход пишется в обычную папку Codex, откуда приложение берёт только его.
        AcpKind::Codex | AcpKind::Antigravity | AcpKind::Grok | AcpKind::Muse => {
            let method = match kind {
                AcpKind::Codex => "chat-gpt",
                AcpKind::Antigravity => "oauth-personal",
                AcpKind::Grok => "grok.com",
                AcpKind::Muse => "muse-login",
                AcpKind::Claude => unreachable!(),
            };
            let browser = if kind != AcpKind::Codex {
                launch = isolated_config(kind, folder, path)?;
                let browser = browser::Browser::start(&profile(kind, folder))
                    .await
                    .map_err(|_| Error::internal_error())?;
                launch =
                    launch.env(browser::ADDRESS, browser.environment().map_err(|_| Error::internal_error())?);
                Some(browser)
            } else {
                None
            };
            let mut answer = None;
            let browser_failure = Arc::new(tokio::sync::Notify::new());
            let failed_to_open = browser_failure.clone();
            let ended = Client
                .v1()
                .on_receive_request(
                    async move |request: CreateElicitationRequest, responder, _connection| {
                        let ElicitationMode::Url(url) = request.mode else {
                            return Err(Error::invalid_params());
                        };
                        if browser::open(kind, &url.url).await.is_err() {
                            failed_to_open.notify_one();
                            return Err(Error::internal_error().data(NO_BROWSER));
                        }
                        responder.respond(CreateElicitationResponse::new(ElicitationAcceptAction::new()))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_close(async |_connection| Err(Error::internal_error()))
                .connect_with(AcpAgent::new(launch), async |connection: ConnectionTo<AcpRole>| {
                    let mut hello = InitializeRequest::new(ProtocolVersion::V1);
                    if kind == AcpKind::Muse {
                        hello = hello.client_capabilities(ClientCapabilities::new().elicitation(
                            ElicitationCapabilities::new().url(ElicitationUrlCapabilities::new()),
                        ));
                    }
                    connection.send_request(hello).block_task().await?;
                    connection.send_request(AuthenticateRequest::new(method)).block_task().await?;
                    answer = Some(());
                    Ok(())
                });
            let ended = if let Some(browser) = browser {
                tokio::pin!(ended);
                tokio::select! {
                    biased;
                    _ = browser_failure.notified() => Err(Error::internal_error().data(NO_BROWSER)),
                    result = &mut ended => result,
                    result = browser.serve(kind) => {
                        result.map_err(|_| Error::internal_error().data(NO_BROWSER))?;
                        ended.await
                    }
                }
            } else {
                ended.await
            };
            answered(answer, ended)
        }
    }
}

/// Группы идущих входов: при выходе из приложения их некому бросить.
static LOGINS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

struct Login(u32);

impl Login {
    fn new(group: u32) -> Self {
        LOGINS.lock().unwrap_or_else(PoisonError::into_inner).push(group);
        Self(group)
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        LOGINS.lock().unwrap_or_else(PoisonError::into_inner).retain(|group| *group != self.0);
        stop_login(self.0);
    }
}

/// `npx` потомков не завершает, а в его группе и браузер: гасим только процессы с `auth login`.
fn stop_login(group: u32) {
    let group = group.to_string();
    if let Err(error) = Command::new("pkill").args(["-KILL", "-g", &group, "-f", "auth login"]).status() {
        tracing::warn!(error = error.to_string(), "вход не остановился");
    }
}

pub fn stop_sign_ins() {
    for group in LOGINS.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        stop_login(*group);
    }
}

fn is_installed(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    let path = login_path().map(Into::into).or_else(|| std::env::var_os("PATH"));
    path.is_some_and(|path| std::env::split_paths(&path).any(|folder| folder.join(program).is_file()))
}

fn explain(kind: AcpKind, model: Option<&AcpModel>, error: Error) -> AcpError {
    // В тексте ошибки бывает вывод агента: в журнал он не идёт.
    let data = error.data.as_ref().map(Value::to_string).unwrap_or_default();
    if data.contains(NOT_ASKING) {
        AcpError::NotAsking(kind.name())
    } else if data.contains(REFUSED) {
        AcpError::Refused(kind.name())
    } else if data.contains(BAD_CONFIG) {
        AcpError::Config
    } else if data.contains(NO_SANDBOX) {
        AcpError::Isolation(kind.name())
    } else if data.contains(NO_BROWSER) {
        AcpError::Browser(kind.name())
    } else if let Some(model) = model.filter(|_| data.contains(NO_MODEL)) {
        AcpError::NoModel(kind.name(), model.name.clone())
    } else if error.code == ErrorCode::AuthRequired {
        AcpError::SignIn(kind.name())
    } else if data.contains("os error 2)") || data.contains("program not found") {
        AcpError::NoProgram(kind.program())
    } else {
        AcpError::Stopped(kind.name())
    }
}

async fn session(
    kind: AcpKind,
    folder: &Path,
    model: Option<&AcpModel>,
    tools: &[Value],
    prompt: Option<Vec<Value>>,
    events: events::UnboundedSender<Event>,
) -> Result<(Option<String>, Vec<AcpModel>), Error> {
    let process = AcpAgent::new(program_config(kind, folder).await?);
    let internal = |error: io::Error| Error::internal_error().data(error.to_string());
    let server = ToolServer::start(tools, events.clone()).await.map_err(internal)?;
    let program = std::env::current_exe().map_err(internal)?;
    let bridge = McpServerStdio::new(SERVER_NAME, program).args(vec![TOOLS_ARGUMENT.to_owned()]).env(vec![
        EnvVariable::new(ADDRESS_VARIABLE, server.address.clone()),
        EnvVariable::new(TOKEN_VARIABLE, server.token.clone()),
    ]);
    let folder = folder.to_owned();
    let started = events.clone();
    let mut answer = None;
    let ended = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _connection| {
                if let SessionUpdate::AgentMessageChunk(chunk) = notification.update
                    && let ContentBlock::Text(content) = chunk.content
                {
                    let _ = events.send(Event::Text(content.text));
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            // Свои инструменты разрешены заранее, всё остальное агенту нельзя.
            async move |request: RequestPermissionRequest, responder, _connection| {
                responder.respond(RequestPermissionResponse::new(refusal(request)))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_close(async |_connection| Err(Error::internal_error()))
        .connect_with(process, async |connection: ConnectionTo<AcpRole>| {
            let talk = async {
                let initialized =
                    connection.send_request(InitializeRequest::new(ProtocolVersion::V1)).block_task().await?;
                let takes_images = initialized.agent_capabilities.prompt_capabilities.image;
                server.takes_images.store(takes_images, Ordering::Relaxed);
                let _ = started.send(Event::Started);
                let mut account = None;
                if prompt.is_none() {
                    // Не все отвечают на этот вопрос: тогда про вход скажет сама сессия.
                    if let Ok(status) = connection.send_request(AuthStatusRequest::new()).block_task().await {
                        if status.state == AuthState::Unauthenticated {
                            return Err(Error::auth_required());
                        }
                        account = status.accounts.first().and_then(account_name);
                    }
                }
                let cwd = match kind {
                    AcpKind::Claude | AcpKind::Codex => folder,
                    _ => profile(kind, &folder).join("work"),
                };
                let request = NewSessionRequest::new(cwd)
                    .mcp_servers(vec![McpServer::Stdio(bridge)])
                    .meta(session_options(kind));
                let session = connection.send_request(request).block_task().await?;
                let options = session.config_options.as_deref().unwrap_or_default();
                let offered = model_option(options);
                let Some(prompt) = prompt else {
                    return Ok((account, offered.map(|(_, models)| models).unwrap_or_default()));
                };
                let not_asking = || Error::internal_error().data(NOT_ASKING);
                match kind {
                    // Claude Code может начать в режиме из настроек человека, где он решает сам.
                    AcpKind::Claude => {
                        let ask = SetSessionModeRequest::new(session.session_id.clone(), CLAUDE_MODE);
                        connection.send_request(ask).block_task().await?;
                    }
                    AcpKind::Codex => {
                        let current = session.modes.as_ref().map(|modes| modes.current_mode_id.0.to_string());
                        let chosen = mode_option(options);
                        let mut reported =
                            current.into_iter().chain(chosen.map(|(_, value)| value)).peekable();
                        if reported.peek().is_none() {
                            let id = mode_id(options).ok_or_else(not_asking)?;
                            let value = SessionConfigValueId::new(CODEX_MODE);
                            let ask =
                                SetSessionConfigOptionRequest::new(session.session_id.clone(), id, value);
                            let answer = connection.send_request(ask).block_task().await?;
                            if mode_option(&answer.config_options).is_none_or(|(_, mode)| mode != CODEX_MODE)
                            {
                                return Err(not_asking());
                            }
                        } else if reported.any(|mode| mode != CODEX_MODE) {
                            return Err(not_asking());
                        }
                    }
                    AcpKind::Antigravity | AcpKind::Grok | AcpKind::Muse => {}
                }
                if let Some(model) = model {
                    let (id, _) = offered
                        .filter(|(_, models)| models.iter().any(|offered| offered.id == model.id))
                        .ok_or_else(|| Error::internal_error().data(NO_MODEL))?;
                    let value = SessionConfigValueId::new(model.id.clone());
                    let ask = SetSessionConfigOptionRequest::new(session.session_id.clone(), id, value);
                    // Claude Code отказывает и в модели из своего списка.
                    connection.send_request(ask).block_task().await.map_err(|error| {
                        let is_signed_out = error.code == ErrorCode::AuthRequired;
                        if is_signed_out { error } else { Error::internal_error().data(NO_MODEL) }
                    })?;
                }
                let blocks = prompt.iter().filter_map(|part| block(part, takes_images)).collect::<Vec<_>>();
                let request = PromptRequest::new(session.session_id, blocks);
                let response = connection.send_request(request).block_task().await?;
                match response.stop_reason {
                    StopReason::EndTurn => Ok((None, Vec::new())),
                    StopReason::Cancelled => Err(Error::internal_error().data(REFUSED)),
                    _ => Err(Error::internal_error()),
                }
            };
            answer = Some(talk.await?);
            Ok(())
        })
        .await;
    answered(answer, ended)
}

/// Ответ получен — дальше не важно, чем кончил агент: дописывая уведомление в уже закрытый канал, он
/// выходит с ошибкой.
fn answered<T>(answer: Option<T>, ended: Result<(), Error>) -> Result<T, Error> {
    answer.ok_or_else(|| ended.err().unwrap_or_else(Error::internal_error))
}

// «Отменено» Codex понимает как «прервать ход», поэтому сначала обычный отказ. На правку файла он и отказом прерывает.
fn refusal(request: RequestPermissionRequest) -> RequestPermissionOutcome {
    let once = request.options.into_iter().find(|option| option.kind == PermissionOptionKind::RejectOnce);
    once.map_or(RequestPermissionOutcome::Cancelled, |option| {
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option.option_id))
    })
}

fn mode_id(options: &[SessionConfigOption]) -> Option<SessionConfigId> {
    options
        .iter()
        .find(|option| option.category == Some(SessionConfigOptionCategory::Mode))
        .map(|option| option.id.clone())
}

fn mode_option(options: &[SessionConfigOption]) -> Option<(SessionConfigSelectOptions, String)> {
    let option = options.iter().find(|option| option.category == Some(SessionConfigOptionCategory::Mode))?;
    let SessionConfigKind::Select(select) = &option.kind else { return None };
    Some((select.options.clone(), select.current_value.0.to_string()))
}

// Почта, а у ключа без почты — его название.
fn account_name(account: &AuthAccount) -> Option<String> {
    let name = account.email.as_deref().unwrap_or(&account.label);
    let name: String = name.chars().filter(|c| is_printable(*c)).take(MAX_NAME).collect();
    (!name.is_empty()).then_some(name)
}

// Список приходит от чужой программы: длину и число ограничиваем. «default» — это «как решит агент».
fn model_option(options: &[SessionConfigOption]) -> Option<(SessionConfigId, Vec<AcpModel>)> {
    let option = options.iter().find(|option| option.category == Some(SessionConfigOptionCategory::Model))?;
    let SessionConfigKind::Select(select) = &option.kind else { return None };
    let listed: Vec<&SessionConfigSelectOption> = match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.iter().flat_map(|group| &group.options).collect()
        }
        _ => Vec::new(),
    };
    let models = listed
        .into_iter()
        .map(|option| {
            let name = option.name.chars().filter(|c| is_printable(*c)).take(MAX_NAME).collect();
            AcpModel { id: option.value.0.to_string(), name }
        })
        .filter(|model| model.id != "default" && model.id.len() <= MAX_ID && !model.name.is_empty())
        .take(MAX_MODELS)
        .collect();
    Some((option.id.clone(), models))
}

// Знаки направления текста переворачивают название на глазах.
fn is_printable(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

const NO_IMAGE: &str = "[картинка не передана: выбранная модель не принимает изображения]";

/// Часть сообщения в виде OpenAI, как её собирает приложение.
fn block(part: &Value, takes_images: bool) -> Option<ContentBlock> {
    if let Some(text) = part["text"].as_str() {
        return Some(ContentBlock::Text(TextContent::new(text)));
    }
    let (mime, data) = data_url(part["image_url"]["url"].as_str()?)?;
    if takes_images {
        Some(ContentBlock::Image(ImageContent::new(data, mime)))
    } else {
        Some(ContentBlock::Text(TextContent::new(NO_IMAGE)))
    }
}

fn data_url(url: &str) -> Option<(&str, &str)> {
    url.strip_prefix("data:")?.split_once(";base64,")
}

// Инструменты Claude Code, настройки человека, хуки, CLAUDE.md и его MCP-серверы остаются снаружи, а переписку
// клиента агент у себя не хранит. Без ephemeral Codex придумывает ходу заголовок разговором без наших запретов,
// без title Claude пишет свой заголовок из переписки в ~/.claude/sessions.
fn session_options(kind: AcpKind) -> Map<String, Value> {
    let meta = match kind {
        AcpKind::Codex => json!({ "codex": { "ephemeral": true } }),
        AcpKind::Claude => json!({
            "claudeCode": {
                "options": {
                    "tools": [],
                    "allowedTools": [format!("mcp__{SERVER_NAME}")],
                    "settingSources": [],
                    "strictMcpConfig": true,
                    "allowDangerouslySkipPermissions": false,
                    "settings": { "disableAllHooks": true, "autoMemoryEnabled": false },
                    "persistSession": false,
                    "title": SERVER_NAME,
                }
            }
        }),
        AcpKind::Antigravity | AcpKind::Grok | AcpKind::Muse => return Map::new(),
    };
    meta.as_object().cloned().unwrap_or_default()
}

#[derive(Deserialize)]
struct CodexServer {
    name: String,
}

async fn program_config(kind: AcpKind, folder: &Path) -> Result<AcpAgentConfig, Error> {
    // Первый раз спрашивает оболочку: остановленный ход не должен этого ждать.
    let path = tokio::task::spawn_blocking(login_path).await.ok().flatten();
    // Другая программа нужна проверкам.
    let program = address("LASYSMM_ACP_PROGRAM", kind.program());
    let mut launch = AcpAgentConfig::new(&program);
    if let Some(path) = path {
        launch = launch.env("PATH", path);
    }
    if kind == AcpKind::Claude {
        return Ok(launch.args(vec!["-y".to_owned(), CLAUDE_PACKAGE.to_owned()]));
    }
    if kind != AcpKind::Codex {
        return isolated_config(kind, folder, path);
    }

    let failed = || Error::internal_error().data(BAD_CONFIG);
    let home = codex_home(folder).map_err(|_| failed())?;
    let launch = launch.env("INITIAL_AGENT_MODE", CODEX_MODE).env("CODEX_HOME", home);
    let mut servers = Map::new();
    let current = std::env::current_dir().map_err(|_| failed())?;
    for folder in [current.as_path(), folder] {
        let mut inventory = tokio::process::Command::new(launch.command());
        inventory
            .args(["cli", "-c", "features.plugins=false", "-c", "features.remote_plugin=false"])
            .args(["-c", "features.apps=false", "mcp", "list", "--json"])
            .current_dir(folder)
            .envs(launch.environment())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let mut child = inventory.spawn().map_err(|error| Error::internal_error().data(error.to_string()))?;
        let stdout = child.stdout.take().ok_or_else(failed)?;
        let configured = tokio::time::timeout(CONFIG_TIMEOUT, async {
            let mut output = Vec::new();
            stdout.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut output).await.map_err(|_| failed())?;
            if output.len() as u64 > MAX_CONFIG_BYTES || !child.wait().await.map_err(|_| failed())?.success()
            {
                return Err(failed());
            }
            serde_json::from_slice::<Vec<CodexServer>>(&output).map_err(|_| failed())
        })
        .await
        .map_err(|_| failed())??;
        servers.extend(configured.into_iter().map(|server| (server.name, json!({ "enabled": false }))));
    }
    if servers.contains_key(SERVER_NAME) {
        return Err(failed());
    }
    servers.insert(
        SERVER_NAME.into(),
        json!({ "default_tools_approval_mode": "approve", "tool_timeout_sec": TOOL_TIMEOUT }),
    );
    let config = json!({
        "agents": { "enabled": false },
        "approval_policy": "on-request",
        "web_search": "disabled",
        "hooks": {},
        "notify": [],
        "project_doc_max_bytes": 0,
        "mcp_servers": servers,
        "features": {
            "apps": false, "browser_use": false, "code_mode": false, "code_mode_only": false,
            "computer_use": false, "hooks": false, "host_skills_read": false,
            "image_generation": false, "in_app_browser": false,
            "memories": false, "multi_agent": false, "multi_agent_v2": false, "plugin_hooks": false,
            "plugins": false, "remote_plugin": false, "shell_snapshot": false, "shell_tool": false,
            "skip_host_skill_discovery": true, "unified_exec": false, "view_image": false
        }
    });
    Ok(launch.env("CODEX_CONFIG", config.to_string()))
}

fn profile(kind: AcpKind, folder: &Path) -> PathBuf {
    folder.join(kind.program())
}

fn isolated_config(kind: AcpKind, folder: &Path, path: Option<&str>) -> Result<AcpAgentConfig, Error> {
    let failed = || Error::internal_error().data(NO_SANDBOX);
    if !sandbox::available() {
        return Err(failed());
    }
    let program = address("LASYSMM_ACP_PROGRAM", kind.program());
    let path = path.map(Into::into).or_else(|| std::env::var_os("PATH")).unwrap_or_default();
    let program = if Path::new(&program).is_absolute() {
        PathBuf::from(program)
    } else {
        std::env::split_paths(&path)
            .map(|p| p.join(&program))
            .find(|p| p.is_file())
            .ok_or_else(|| Error::internal_error().data("program not found"))?
    };
    let mut program = program.canonicalize().map_err(|_| failed())?;
    if kind == AcpKind::Muse
        && let Some(parent) = program.parent()
        && let Ok(version) = std::fs::read_to_string(parent.join(".muse-version"))
    {
        let version = version.trim();
        if version.is_empty()
            || version.len() > 80
            || !version.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return Err(failed());
        }
        program = parent.join(format!("muse-bin-{version}")).canonicalize().map_err(|_| failed())?;
    }
    let own = profile(kind, folder);
    match std::fs::DirBuilder::new().mode(0o700).create(&own) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        result => result.map_err(|_| failed())?,
    }
    if std::fs::symlink_metadata(&own).map_err(|_| failed())?.file_type().is_symlink() {
        return Err(failed());
    }
    std::fs::create_dir_all(own.join("work")).map_err(|_| failed())?;
    let own = own.canonicalize().map_err(|_| failed())?;
    let app = std::env::current_exe().map_err(|_| failed())?;
    let argument = |p: &Path| p.to_str().map(str::to_owned).ok_or_else(failed);
    let mut args = vec![SANDBOX_ARGUMENT.to_owned(), argument(&own)?, argument(&program)?];
    let agent_args: &[&str] = match kind {
        AcpKind::Antigravity => &["acp", "--disable-telemetry", "--include-default-customizations=false"],
        AcpKind::Grok => &["agent", "--no-leader", "stdio"],
        AcpKind::Muse => &["acp", "--no-session-log", "--disable-shell", "--disable-write"],
        _ => unreachable!(),
    };
    args.extend(agent_args.iter().map(|arg| (*arg).to_owned()));
    Ok(AcpAgentConfig::new(argument(&app)?).args(args))
}

pub fn run_isolated_agent() -> io::Result<()> {
    use std::os::unix::process::CommandExt;

    let mut args = std::env::args_os().skip(2);
    let missing = || io::Error::from(io::ErrorKind::InvalidInput);
    let profile = PathBuf::from(args.next().ok_or_else(missing)?);
    let program = PathBuf::from(args.next().ok_or_else(missing)?);
    let app = std::env::current_exe()?;
    let workspace = profile.join("work");
    let temp = profile.join("tmp");
    std::fs::create_dir_all(&temp)?;
    let mut command = Command::new(&program);
    command
        .env_clear()
        .env("HOME", &profile)
        .env("TMPDIR", temp)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("GROK_DISABLE_AUTOUPDATER", "1")
        .current_dir(workspace)
        .args(args);
    if let Ok(browser) = std::env::var(browser::ADDRESS)
        && let Some(dir) = browser.splitn(3, ' ').nth(2)
    {
        let dir = Path::new(dir);
        let path = std::env::join_paths([dir, Path::new("/usr/bin"), Path::new("/bin")])
            .map_err(io::Error::other)?;
        command
            .env(browser::ADDRESS, &browser)
            .env("PATH", path)
            .env("BROWSER", BROWSER_PROGRAM)
            .env("DISPLAY", ":lasysmm");
    }
    sandbox::restrict(&profile, &program, &app)?;
    Err(command.exec())
}

pub fn forward_agent_browser() -> io::Result<()> {
    browser::forward()
}

// Своя папка Codex: личные настройки, AGENTS.md и notify человека в неё не попадают. Вход — ссылкой на его файл.
fn codex_home(folder: &Path) -> io::Result<String> {
    let own = folder.join("codex");
    std::fs::create_dir_all(&own)?;
    let theirs = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".codex")))
        .ok_or(io::ErrorKind::NotFound)?;
    let link = own.join("auth.json");
    let target = theirs.join("auth.json");
    // Верную ссылку не трогаем: два чата начинают ход одновременно.
    if std::fs::read_link(&link).is_ok_and(|current| current == target) {
        return own.into_os_string().into_string().map_err(|_| io::ErrorKind::InvalidData.into());
    }
    if link.is_symlink() {
        std::fs::remove_file(&link)?;
    }
    if !link.exists()
        && let Err(error) = std::os::unix::fs::symlink(target, &link)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    own.into_os_string().into_string().map_err(|_| io::ErrorKind::InvalidData.into())
}

/// PATH из оболочки входа: приложению, открытому из меню или Finder, достаётся короткий, без npm.
fn login_path() -> Option<&'static str> {
    static LOGIN_PATH: OnceLock<Option<String>> = OnceLock::new();
    LOGIN_PATH
        .get_or_init(|| {
            // Из терминала PATH уже верный, а интерактивная оболочка забрала бы терминал.
            if io::stdin().is_terminal() {
                return None;
            }
            ask_shell()
        })
        .as_deref()
}

fn ask_shell() -> Option<String> {
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", "echo; echo lasysmm-path; /usr/bin/printenv PATH"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let output = BufReader::new(child.stdout.take()?.take(MAX_CONFIG_BYTES));
    // Свой поток: оставленная профилем программа может держать вывод открытым.
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let path =
            output.split(b'\n').map_while(Result::ok).skip_while(|line| line != b"lasysmm-path").nth(1);
        let _ = sender.send(path);
    });
    let path = receiver.recv_timeout(SHELL_TIMEOUT).ok().flatten();
    let _ = child.kill();
    let _ = child.wait();
    String::from_utf8(path?).ok().filter(|path| !path.is_empty())
}

#[derive(Clone)]
struct Tools {
    tools: Arc<[Tool]>,
    events: events::UnboundedSender<Event>,
    takes_images: Arc<AtomicBool>,
}

impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.to_vec()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let call = Call {
            id: String::new(),
            name: request.name.to_string(),
            arguments: Value::Object(request.arguments.unwrap_or_default()).to_string(),
        };
        let (reply, answer) = oneshot::channel();
        let closed = || ErrorData::internal_error("the turn is over", None);
        self.events.send(Event::Call(call, reply)).map_err(|_| closed())?;
        let (is_done, parts) = answer.await.map_err(|_| closed())?;
        let takes_images = self.takes_images.load(Ordering::Relaxed);
        let content = parts
            .iter()
            .filter_map(|part| match part["text"].as_str() {
                Some(text) => Some(ToolContent::text(text)),
                None => data_url(part["image_url"]["url"].as_str()?).map(|(mime, data)| {
                    if takes_images {
                        ToolContent::image(data.to_owned(), mime.to_owned())
                    } else {
                        ToolContent::text(NO_IMAGE)
                    }
                }),
            })
            .collect();
        let result = if is_done { CallToolResult::success(content) } else { CallToolResult::error(content) };
        Ok(result.into())
    }
}

fn tool(described: &Value) -> Option<Tool> {
    let function = &described["function"];
    Some(Tool::new(
        function["name"].as_str()?.to_owned(),
        function["description"].as_str().unwrap_or_default().to_owned(),
        Arc::new(function["parameters"].as_object()?.clone()),
    ))
}

/// Где слушают инструменты и секрет, который мост называет первым. Живёт один ход.
struct ToolServer {
    address: String,
    token: String,
    takes_images: Arc<AtomicBool>,
    listening: JoinHandle<()>,
}

impl ToolServer {
    async fn start(tools: &[Value], events: events::UnboundedSender<Event>) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?.to_string();
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        let token = STANDARD.encode(secret);
        let expected = format!("{token}\n");
        let takes_images = Arc::new(AtomicBool::new(true));
        let tools = Tools {
            tools: tools.iter().filter_map(tool).collect(),
            events,
            takes_images: takes_images.clone(),
        };
        let listening = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (expected, tools) = (expected.clone(), tools.clone());
                tokio::spawn(async move {
                    let mut hello = vec![0; expected.len()];
                    let read = tokio::time::timeout(HELLO_TIMEOUT, stream.read_exact(&mut hello)).await;
                    if !matches!(read, Ok(Ok(_))) || !is_same(&hello, expected.as_bytes()) {
                        tracing::warn!("чужое подключение к инструментам");
                        return;
                    }
                    if let Ok(service) = tools.serve(stream).await {
                        let _ = service.waiting().await;
                    }
                });
            }
        });
        Ok(Self { address, token, takes_images, listening })
    }
}

impl Drop for ToolServer {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

/// Время не зависит от того, где расхождение: по нему секрет не узнать.
fn is_same(left: &[u8], right: &[u8]) -> bool {
    let difference = left.iter().zip(right).fold(0, |difference, (left, right)| difference | (left ^ right));
    left.len() == right.len() && std::hint::black_box(difference) == 0
}

/// Носит байты между агентом и запущенным приложением.
pub fn run_tools_bridge() -> anyhow::Result<()> {
    let mut socket = TcpStream::connect(std::env::var(ADDRESS_VARIABLE)?)?;
    writeln!(socket, "{}", std::env::var(TOKEN_VARIABLE)?)?;
    let mut to_app = socket.try_clone()?;
    thread::spawn(move || {
        let _ = pump(io::stdin().lock(), &mut to_app);
        let _ = to_app.shutdown(Shutdown::Write);
    });
    pump(socket, io::stdout().lock())?;
    Ok(())
}

// Не `io::copy`: на Linux он склеивает, и короткое сообщение застревает в ядре.
fn pump(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut buffer = [0; 64 * 1024];
    loop {
        let length = from.read(&mut buffer)?;
        if length == 0 {
            return Ok(());
        }
        to.write_all(&buffer[..length])?;
        to.flush()?;
    }
}
