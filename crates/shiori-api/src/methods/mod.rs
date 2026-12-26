//! Method parameter and result DTOs for every Core API method.
//!
//! Types are grouped by API family; the crate root re-exports every type flat
//! (`shiori_api::X`), so callers do not depend on this file layout.

mod access;
mod admin;
mod analysis;
mod analysis_index;
mod approval;
mod assets;
mod candidates;
mod collab;
mod collections;
mod content;
mod export;
mod export_manifest;
mod frame_structure;
mod import;
mod jobs;
mod lifecycle;
mod maintenance;
mod media;
mod metadata;
mod policy;
mod preview;
mod retention;
mod rights;
mod save_as;
mod search;
mod session;
mod transfer;
mod upload;

pub use self::access::*;
pub use self::admin::*;
pub use self::analysis::*;
pub use self::analysis_index::*;
pub use self::approval::*;
pub use self::assets::*;
pub use self::candidates::*;
pub use self::collab::*;
pub use self::collections::*;
pub use self::content::*;
pub use self::export::*;
pub use self::export_manifest::*;
pub use self::frame_structure::*;
pub use self::import::*;
pub use self::jobs::*;
pub use self::lifecycle::*;
pub use self::maintenance::*;
pub use self::media::*;
pub use self::metadata::*;
pub use self::policy::*;
pub use self::preview::*;
pub use self::retention::*;
pub use self::rights::*;
pub use self::save_as::*;
pub use self::search::*;
pub use self::session::*;
pub use self::transfer::*;
pub use self::upload::*;
