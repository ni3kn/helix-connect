//! Helix core model: nodes, the connection tree and shared types.

pub mod import;
mod node;
mod snippet;
mod tree;

pub use node::{
    AuthMethod, ForwardConfig, ForwardDirection, Node, NodeId, NodeKind, RdpConfig, SecretRef,
    ShellDialect, SshConfig,
};
pub use snippet::{
    ScriptDialect, Snippet, SnippetId, SnippetValidationError, normalize_snippet, validate_snippet,
};
pub use tree::{
    NodeValidationError, connection_chain, endpoint, executing_parent, forward_label, is_host_name,
    normalize_node, validate_node, would_create_cycle,
};
