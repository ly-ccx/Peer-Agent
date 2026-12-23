//! Bot Settings Drawer & real-time interactive `CatAvatarWorkshop` module.

#![forbid(unsafe_code)]

pub mod cat_workshop;
pub mod drawer;
pub(crate) mod subagent_roster;

pub use cat_workshop::{cat_avatar_workshop_view, encode_base64};
pub use drawer::{BotDrawerCallbacks, BotDrawerTab, bot_settings_drawer_overlay};
