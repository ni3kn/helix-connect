//! Environment logic (Docker, WSL, Kubernetes) on top of a `CommandHost`; no UI, no
//! transport.

pub mod docker;
pub mod k8s;
pub mod wsl;
