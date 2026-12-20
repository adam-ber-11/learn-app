//! The non-session screens (M6c): dashboard + progress tracker
//! ([`dashboard`]), course browser ([`courses`]), lesson reading
//! ([`read`]), session history ([`history`]) and settings ([`settings`]).
//!
//! Each module follows the same shape: a plain-data `load` step (queries
//! the DB once, owned results) + a render step that only draws — screen
//! mutations happen back in `app.rs` via [`ScreenAction`](super::app::ScreenAction).

pub mod courses;
pub mod dashboard;
pub mod history;
pub mod read;
pub mod settings;
