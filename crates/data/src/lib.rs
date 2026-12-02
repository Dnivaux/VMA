//! Data sources of the titles (Phase 8A step 8, ADR 0021 § 6): formats ([`table`]), where
//! they are read from ([`fetch`]), and the `vma-data` thread ([`runner`]). No GPU; the only
//! network access of the titles.

pub mod fetch;
pub mod runner;
pub mod table;

pub use runner::{DataThread, Output, Runner, spawn};
pub use table::{Options, Table, parse};
