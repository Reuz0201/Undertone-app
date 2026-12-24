//! Звук: декодер → деки → микшер (кроссфейд и DJ-сведение) → эффекты → эквалайзер → лимитер → устройство.
//! Всё — стерео f32. Считает отдельный поток с запасом ~0.2 с, поток устройства только забирает готовое.
pub mod analyzer;
pub mod deck;
pub mod engine;
pub mod filters;
pub mod fx;
pub mod mixer;
pub mod output;
pub mod resample;
pub mod source;
pub mod stretch;

/// Что получилось при чтении очередного куска.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    More,
    /// Данных из сети пока нет — ждём, позиция стоит.
    Starved,
    End,
}
