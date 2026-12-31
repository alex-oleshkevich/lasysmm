pub mod about;
pub mod acp;
pub mod agent;
pub mod cut;
pub mod dates;
pub mod diff;
pub mod documents;
pub mod hand;
pub mod keys;
pub mod library;
pub mod llm;
pub mod login;
pub mod media;
pub mod memory;
pub mod model;
pub mod planner;
pub mod prompt;
pub mod reel;
pub mod release;
pub mod render;
pub mod search;
pub mod settings;
pub mod skills;
pub mod spend;
pub mod store;
pub mod texts;
pub mod voice;

use std::sync::LazyLock;

pub static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio runtime")
});
