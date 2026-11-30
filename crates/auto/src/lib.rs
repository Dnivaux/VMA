//! The sound director (Phase 7C, ADR 0020 § 7): an automate, a program apart from VMA that
//! uses only its native API (`/automate`), and the reference for writing others.
//!
//! - [`director`]: the decisions, a pure function (levels → shot), tested on its own (G10);
//! - [`config`]: the settings file (microphones, cameras, wide shot, transition);
//! - [`client`]: the connection to VMA (hello, levels, state, commands), resumed when VMA
//!   restarts.

pub mod client;
pub mod config;
pub mod director;
