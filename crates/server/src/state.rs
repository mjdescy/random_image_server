use std::sync::Arc;

use random_image_core::config::Config;
use random_image_core::db::Database;

/// Shared application state: parsed configuration and database handle.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Database,
}

impl AppState {
    /// Create new shared state.
    pub fn new(config: Config, db: Database) -> Self {
        Self {
            config: Arc::new(config),
            db,
        }
    }

    /// Names of all configured libraries in configuration order.
    pub fn library_names(&self) -> Vec<String> {
        self.config.library_names()
    }
}
