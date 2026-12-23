//! The RDP client of Helix: connects over any stream (TCP or an SSH tunnel), runs one
//! task per session and packs the picture into binary messages for the webview. No
//! Tauri in here, like helix-ssh.

pub mod cert;
mod clipboard;
mod connect;
mod error;
pub mod frame;
mod input;
mod session;
mod size;
mod user;

pub use clipboard::{ArboardClipboard, ClipboardError, LocalClipboard};
pub use connect::{CertCheck, Connected, RdpParams, Security, Stream, connect};
pub use error::{RdpError, connection_lost, ended_reason, from_connector};
pub use input::{InputEvent, LockKeys, coalesce};
pub use session::{RdpHandle, RdpSink};
pub use size::{DesktopSize, SCALES, clamp_scale, clamp_size};
pub use user::split_user;
