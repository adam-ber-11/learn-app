//! The screens: the Study screen's session flow ([`session`]) and the
//! non-session screens (M6c items 2–3) — dashboard + progress tracker
//! ([`dashboard`]), course browser ([`courses`]), lesson reading
//! ([`read`]), session history ([`history`]) and settings ([`settings`]).
//!
//! Each module follows the same shape: a plain-data `load` step (queries
//! the DB once, owned results) + a render step that only draws — screen
//! mutations happen back in `app.rs` via [`ScreenAction`](super::app::ScreenAction).
//! The session flow is the exception: its screens *return* the next
//! [`Phase`](super::app::Phase) instead (see its module docs).

pub mod courses;
pub mod dashboard;
pub mod history;
pub mod read;
pub mod session;
pub mod settings;
