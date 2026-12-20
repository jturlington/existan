//! Shared Axum application state.

use crate::db::Db;
use crate::plugins::SharedPluginEngine;
use crate::static_files::WebDistOverride;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Mutex<Db>>,
    /// `Some` = serve from disk; `None` = embedded `web/dist`.
    pub web_dist: WebDistOverride,
    pub auth_enabled: bool,
    pub cookie_secure: bool,
    pub plugins: SharedPluginEngine,
}
