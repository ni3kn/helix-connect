//! File systems for Helix: one trait for the local disk, SFTP and (later) shells, plus
//! the transfer engine that copies between any two of them. UI-free.

mod error;
mod local;
pub mod names;
pub mod ops;
mod path;
pub mod transfer;
mod types;

pub use error::{FsError, Result};
pub use local::LocalFs;
pub use path::FsPath;
pub use types::{Caps, Entry, FileSystem, Kind, Reader, Writer, check_name};

#[cfg(feature = "testing")]
pub mod testing;
