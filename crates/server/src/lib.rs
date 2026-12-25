//! Web server and scanning daemon for Random Image Server.

mod assets;
pub mod daemon;
mod error;
mod routes;
mod state;
mod templates;

pub use daemon::{run_daemon, sync_libraries};
pub use routes::build_router;
pub use state::AppState;
