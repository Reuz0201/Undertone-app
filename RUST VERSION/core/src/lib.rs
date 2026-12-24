//! Undertone — ядро плеера: сервисы, звук, DJ, очередь, комнаты. Интерфейс общается с ним
//! через `app::App::call(метод, аргументы)` и события; само ядро об интерфейсе ничего не знает.
pub mod api;
pub mod app;
pub mod audio;
pub mod cache;
pub mod discord;
pub mod dj;
pub mod envfile;
pub mod friends;
pub mod local;
pub mod lyrics;
pub mod models;
pub mod mqtt;
pub mod palette;
pub mod queue;
pub mod recap;
pub mod remote;
pub mod settings;
pub mod smart;
pub mod soloist;
pub mod store;
pub mod updater;
pub mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
